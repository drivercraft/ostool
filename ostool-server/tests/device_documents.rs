//! Public documentation is durable, revisioned and isolated from operational secrets.
#[path = "support/database.rs"]
mod test_database;
use axum::{
    body::{Body, BodyDataStream, to_bytes},
    http::{Request, StatusCode},
};
use futures_util::StreamExt;
use ostool_server::{config::Edition, tftp::service::build_tftp_manager, *};
use serde_json::{Value, json};
use tower::ServiceExt;

test_database::contracts! {
    authored_documents_are_public_revisioned_and_follow_board_lifecycle,
}

async fn assert_error(response: axum::response::Response, status: StatusCode, code: &str) {
    let actual = response.status();
    let error: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
    assert_eq!(actual, status, "{error}");
    assert_eq!(error["code"], code, "{error}");
}

// Flush the batched event publisher with a distinct marker, without sleeping.
async fn document_changes(state: &AppState, stream: &mut BodyDataStream) -> anyhow::Result<bool> {
    state.admin_events.invalidate(&["site"]);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut changed = false;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            let text = std::str::from_utf8(&chunk)?;
            changed |= text.contains("\"device_documents\"");
            if text.contains("\"site\"") {
                return Ok(changed);
            }
        }
        anyhow::bail!("site event stream ended");
    })
    .await?
}

async fn authored_documents_are_public_revisioned_and_follow_board_lifecycle(
    sqlite: bool,
) -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let mut config = ServerConfig {
        runtime: ostool_service::RuntimeConfig {
            data_dir: root.path().join("data"),
            ..Default::default()
        },
        edition: Edition::Public,
        ..Default::default()
    };
    config.tftp = TftpConfig::Builtin(BuiltinTftpConfig::default_with_root(
        root.path().join("cache"),
    ));
    let db = test_database::prepare_backend(sqlite, &root.path().join("server.env"), &mut config)
        .await?;
    let admin = db
        .create_user(
            "doc_admin",
            "doc-admin@test.local",
            "document-password-123",
            None,
            true,
        )
        .await?;
    let member = db
        .create_user(
            "doc_member",
            "doc-member@test.local",
            "document-password-123",
            None,
            false,
        )
        .await?;
    let admin = db
        .issue_grant(admin, "admin-web", "board:operate", &config.auth)
        .await?;
    let member = db
        .issue_grant(member, "ostool-cli", "board:operate", &config.auth)
        .await?;
    let state = build_app_state(
        root.path().join("server.env"),
        config.clone(),
        build_tftp_manager,
    )
    .await?;
    let app = build_router(state.clone());
    let call = |method: &str, path: &str, token: Option<&str>, body: Value| {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json");
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        app.clone()
            .oneshot(request.body(Body::from(body.to_string())).unwrap())
    };
    let mut board = json!({
        "id": "doc-board", "board_type": "arm64", "tags": ["lab"],
        "notes": "PRIVATE OPERATIONS", "disabled": true,
        "boot": {"kind":"httpboot"},
        "network_identity": {"mac_address": "02:00:00:00:11:27"},
        "power_management": {"kind":"custom", "power_on_cmd":"true # PRIVATE POWER", "power_off_cmd":"true"}
    });
    assert_eq!(
        call(
            "POST",
            "/api/v1/admin/boards",
            Some(&admin.access_token),
            board.clone()
        )
        .await?
        .status(),
        StatusCode::CREATED
    );
    let mut replacement = board.clone();
    let path = "/api/v1/admin/device-documents/doc-board";
    assert_eq!(
        call("PUT", path, None, json!({})).await?.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call("PUT", path, Some(&member.access_token), json!({}))
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    let token = Some(admin.access_token.as_str());
    let connection = "/api/v1/admin/boards/doc-board/device-connection";
    let incarnation = state
        .board_store
        .version("doc-board")
        .await?
        .unwrap()
        .incarnation;
    for query in [
        "expected_incarnation=old-board",
        "expected_revision=1",
        "expected_revision=1&expected_incarnation=%20",
    ] {
        assert_eq!(
            call(
                "DELETE",
                &format!("{connection}?{query}"),
                token,
                Value::Null
            )
            .await?
            .status(),
            StatusCode::BAD_REQUEST
        );
    }
    for (url, mut input) in [
        (path, json!({"revision":0,"document":{}})),
        (
            connection,
            json!({"endpoint":"https://fixture.example.com"}),
        ),
    ] {
        assert_eq!(
            call("PUT", url, token, input.clone()).await?.status(),
            StatusCode::BAD_REQUEST
        );
        input["expected_incarnation"] = json!(" ");
        assert_eq!(
            call("PUT", url, token, input.clone()).await?.status(),
            StatusCode::BAD_REQUEST
        );
        input["expected_incarnation"] = json!("old-board");
        assert_error(
            call("PUT", url, token, input).await?,
            StatusCode::CONFLICT,
            "board_incarnation_conflict",
        )
        .await;
        let detail = call("GET", url, token, Value::Null).await?;
        let detail: Value = serde_json::from_slice(&to_bytes(detail.into_body(), 65536).await?)?;
        assert_eq!(detail["incarnation"], incarnation);
        assert_eq!(detail["board_id"], "doc-board");
        assert_eq!(detail["revision"], 0);
    }
    let document = json!({"title":"Public detail","summary":"A development board","description":"Public description\n<script>not executable</script>","image_url":"/assets/board.png","highlights":["UART development"],"specifications":[{"name":"Memory","value":"8 GiB"}]});
    let body = json!({"expected_incarnation":incarnation,"revision":0,"document":document});
    assert_eq!(
        call("PUT", path, Some(&admin.access_token), body.clone())
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        call("PUT", path, Some(&admin.access_token), body)
            .await?
            .status(),
        StatusCode::CONFLICT
    );
    let summaries = call("GET", "/api/v1/site/device-documents", None, Value::Null).await?;
    assert_eq!(summaries.status(), StatusCode::OK);
    let summaries: Value = serde_json::from_slice(&to_bytes(summaries.into_body(), 65536).await?)?;
    assert_eq!(summaries["doc-board"]["title"], "Public detail");
    chrono::DateTime::parse_from_rfc3339(summaries["doc-board"]["updated_at"].as_str().unwrap())?;
    assert!(summaries["doc-board"].get("description").is_none());
    assert!(!summaries.to_string().contains("PRIVATE"));
    let response = call(
        "GET",
        "/api/v1/site/device-documents/doc-board",
        None,
        Value::Null,
    )
    .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), 65536).await?;
    let view: Value = serde_json::from_slice(&bytes)?;
    assert!(view.get("incarnation").is_none());
    assert_eq!(view["document"], document);
    assert_eq!(view["revision"], 1);
    assert!(!String::from_utf8_lossy(&bytes).contains("PRIVATE"));
    let mut invalid = document.clone();
    invalid["image_url"] = json!("javascript:alert(1)");
    assert_eq!(
        call(
            "PUT",
            path,
            Some(&admin.access_token),
            json!({"expected_incarnation":incarnation,"revision":1,"document":invalid})
        )
        .await?
        .status(),
        StatusCode::BAD_REQUEST
    );
    let mut invalid = document.clone();
    invalid["description"] = json!("x".repeat(16001));
    assert_eq!(
        call(
            "PUT",
            path,
            Some(&admin.access_token),
            json!({"expected_incarnation":incarnation,"revision":1,"document":invalid})
        )
        .await?
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        call(
            "GET",
            "/api/v1/site/events?device_document_id=doc-board",
            None,
            Value::Null
        )
        .await?
        .status(),
        StatusCode::BAD_REQUEST
    );
    let response = call("GET", "/api/v1/site/events", None, Value::Null).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.into_body().into_data_stream();
    let chunk = tokio::time::timeout(std::time::Duration::from_secs(5), stream.next())
        .await?
        .unwrap()?;
    let text = std::str::from_utf8(&chunk)?;
    assert!(text.contains("device_documents"));
    assert!(!text.contains("Public detail"));
    assert!(!text.contains("PRIVATE"));
    assert!(!text.contains("power_management"));
    let reconnected = persistence::Database::open(&config.database, &config.data_dir).await?;
    let original = reconnected.device_document("doc-board").await?;
    assert_eq!(original.document.as_ref().unwrap().title, "Public detail");
    assert_eq!(
        call(
            "PUT",
            "/api/v1/admin/boards/doc-board/device-connection",
            Some(&admin.access_token),
            json!({"expected_incarnation":incarnation,"endpoint":"https://fixture.example.com"})
        )
        .await?
        .status(),
        StatusCode::OK
    );
    // Old requests must not target a newly provisioned connection.
    let read_connection = || async {
        let response = call("GET", connection, token, Value::Null).await.unwrap();
        serde_json::from_slice::<Value>(&to_bytes(response.into_body(), 65536).await.unwrap())
            .unwrap()
    };
    let old = read_connection().await;
    let stale = format!(
        "{connection}?expected_revision={}&expected_incarnation={incarnation}",
        old["revision"]
    );
    assert_eq!(
        call("DELETE", &stale, token, Value::Null).await?.status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        call(
            "PUT",
            connection,
            token,
            json!({"expected_incarnation":incarnation,"endpoint":"https://new.example.com"})
        )
        .await?
        .status(),
        StatusCode::OK
    );
    for response in [
        call("DELETE", &stale, token, Value::Null).await?,
        call(
            "PUT",
            connection,
            token,
            json!({"expected_incarnation":incarnation,"endpoint":old["endpoint"],"expected_revision":old["revision"]}),
        )
        .await?,
    ] {
        assert_error(response, StatusCode::CONFLICT, "device_connection_revision_conflict").await;
    }
    assert_eq!(
        read_connection().await["endpoint"],
        "https://new.example.com"
    );
    // An occupied target ID must roll back the connection deletion as well.
    let mut conflict = state.boards.read().await["doc-board"].clone();
    conflict.id = "occupied".into();
    conflict.network_identity.as_mut().unwrap().mac_address = "02:00:00:00:11:28".parse()?;
    let (_, occupied) = state.board_store.insert_board(&conflict).await?;
    assert!(
        state
            .board_store
            .replace_board_if_revision(
                "doc-board",
                &conflict,
                &state.board_store.version("doc-board").await?.unwrap()
            )
            .await
            .is_err()
    );
    assert_eq!(read_connection().await["configured"], true);
    assert_eq!(
        db.device_document("doc-board").await?.revision,
        original.revision
    );
    state
        .board_store
        .delete_board("occupied", &occupied)
        .await?;
    let detail = call(
        "GET",
        "/api/v1/admin/boards/doc-board",
        Some(&admin.access_token),
        Value::Null,
    )
    .await?;
    let detail: Value = serde_json::from_slice(&to_bytes(detail.into_body(), 65536).await?)?;
    board["expected_revision"] = detail["revision"].clone();
    board["expected_incarnation"] = detail["incarnation"].clone();
    board["id"] = json!("renamed-doc-board");
    assert_eq!(
        call(
            "PUT",
            "/api/v1/admin/boards/doc-board",
            Some(&admin.access_token),
            board
        )
        .await?
        .status(),
        StatusCode::OK
    );
    let stored = state.board_store.load_all().await?;
    assert!(!stored.contains_key("doc-board"));
    let renamed = &stored["renamed-doc-board"];
    let identity = renamed.network_identity.as_ref().unwrap();
    assert_eq!(identity.mac_address.to_string(), "02:00:00:00:11:27");
    for response in [
        call("DELETE", &stale, token, Value::Null).await?,
        call(
            "PUT",
            connection,
            token,
            json!({"expected_incarnation":incarnation, "endpoint":"https://old.test"}),
        )
        .await?,
        call(
            "PUT",
            path,
            token,
            json!({"revision":1,"expected_incarnation":incarnation,"document":document}),
        )
        .await?,
    ] {
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    let renamed_connection = call(
        "GET",
        "/api/v1/admin/boards/renamed-doc-board/device-connection",
        token,
        Value::Null,
    )
    .await?;
    let renamed_connection: Value =
        serde_json::from_slice(&to_bytes(renamed_connection.into_body(), 65536).await?)?;
    assert_eq!(renamed_connection["configured"], false);
    assert_eq!(renamed_connection["incarnation"], incarnation);
    let document = db.device_document("renamed-doc-board").await?;
    assert_eq!(document.revision, original.revision + 1);
    assert_eq!(
        document.document.as_ref().unwrap().title,
        original.document.as_ref().unwrap().title
    );
    assert_eq!(
        call(
            "GET",
            "/api/v1/site/device-documents/doc-board",
            None,
            Value::Null
        )
        .await?
        .status(),
        StatusCode::NOT_FOUND
    );
    for url in [path, connection] {
        assert_eq!(
            call("GET", url, token, Value::Null).await?.status(),
            StatusCode::NOT_FOUND
        );
    }
    // Reuse the old ID after a rename, then delete and recreate it with
    // the same child revision. Neither old form may touch the new entity.
    replacement["network_identity"]["mac_address"] = json!("02:00:00:00:11:29");
    let create = || call("POST", "/api/v1/admin/boards", token, replacement.clone());
    let mut previous = incarnation;
    enum Scenario {
        InUse,
        Enabled,
        Pxe,
    }
    for case in [Scenario::InUse, Scenario::Enabled, Scenario::Pxe] {
        let result = create().await?;
        assert_eq!(result.status(), StatusCode::CREATED);
        let current: Value = serde_json::from_slice(&to_bytes(result.into_body(), 65536).await?)?;
        let parent = current["incarnation"].as_str().unwrap();
        assert_ne!(parent, previous);
        let doc = |parent: &str, revision: i64| json!({"expected_incarnation":parent,"revision":revision,"document":{"title":"new"}});
        let auth =
            |parent: &str| json!({"expected_incarnation":parent,"endpoint":"https://new.test"});
        for (url, body) in [(path, doc(&previous, 0)), (connection, auth(&previous))] {
            assert_error(
                call("PUT", url, token, body).await?,
                StatusCode::CONFLICT,
                "board_incarnation_conflict",
            )
            .await;
        }
        assert!(
            !db.device_document_summaries()
                .await?
                .contains_key("doc-board")
        );
        assert_eq!(read_connection().await["revision"], 0);
        for (url, body) in [(path, doc(parent, 0)), (connection, auth(parent))] {
            let (one, two) = tokio::try_join!(
                call("PUT", url, token, body.clone()),
                call("PUT", url, token, body)
            )?;
            let mut statuses = [one.status(), two.status()];
            statuses.sort();
            assert_eq!(statuses, [StatusCode::OK, StatusCode::CONFLICT]);
        }
        let saved = read_connection().await;
        let revision = &saved["revision"];
        let mut edited = replacement.clone();
        edited["expected_incarnation"] = json!(parent);
        edited["expected_revision"] = current["revision"].clone();
        match case {
            Scenario::InUse => edited["notes"] = json!("unrelated change"),
            Scenario::Enabled => edited["disabled"] = json!(false),
            Scenario::Pxe => {
                edited["boot"] = json!({"kind":"pxe"});
                edited["network_identity"] = Value::Null;
            }
        }
        let response = call("PUT", "/api/v1/admin/boards/doc-board", token, edited).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let updated: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await?)?;
        // A different parent revision with the same incarnation is still valid.
        assert_eq!(
            call("PUT", path, token, doc(parent, 1)).await?.status(),
            StatusCode::OK
        );
        let held = if matches!(case, Scenario::InUse) {
            let key = ostool_core::resource::ResourceId::Board("doc-board".into());
            Some(
                state
                    .scheduler
                    .acquire("test".into(), vec![[key].into()], None)
                    .await?,
            )
        } else {
            None
        };
        assert!(document_changes(&state, &mut stream).await?);

        let update = |identity: &str| json!({"expected_incarnation": identity, "endpoint":"https://changed.test", "expected_revision": revision});
        let remove = |identity: &str| {
            format!("{connection}?expected_revision={revision}&expected_incarnation={identity}")
        };
        let invalid = |identity: &str| json!({"expected_incarnation": identity,"revision":2,"document":{"image_url":"javascript:invalid"}});
        for response in [
            call("PUT", connection, token, auth(&previous)).await?,
            call("PUT", connection, token, update(&previous)).await?,
            call("DELETE", &remove(&previous), token, Value::Null).await?,
            call("PUT", path, token, doc(&previous, 2)).await?,
            call("PUT", path, token, invalid(&previous)).await?,
        ] {
            assert_error(response, StatusCode::CONFLICT, "board_incarnation_conflict").await;
        }
        let (status, code, delete_code) = match case {
            Scenario::InUse => (StatusCode::CONFLICT, "board_in_use", Some("board_in_use")),
            Scenario::Enabled => (
                StatusCode::CONFLICT,
                "device_connection_revision_conflict",
                Some("conflict"),
            ),
            Scenario::Pxe => (StatusCode::BAD_REQUEST, "bad_request", None),
        };
        assert_error(
            call("PUT", connection, token, auth(parent)).await?,
            status,
            code,
        )
        .await;
        if let Some(code) = delete_code {
            assert_error(
                call("DELETE", &remove(parent), token, Value::Null).await?,
                StatusCode::CONFLICT,
                code,
            )
            .await;
        }
        assert_error(
            call("PUT", path, token, invalid(parent)).await?,
            StatusCode::BAD_REQUEST,
            "bad_request",
        )
        .await;
        assert_error(
            call("PUT", path, token, doc(parent, 1)).await?,
            StatusCode::CONFLICT,
            "device_document_revision_conflict",
        )
        .await;
        assert_eq!(read_connection().await, saved);
        let stored = db.device_document("doc-board").await?;
        assert_eq!(stored.revision, 2);
        assert_eq!(stored.document.unwrap().title, "new");
        assert!(!document_changes(&state, &mut stream).await?);
        drop(held);
        let delete = format!(
            "/api/v1/admin/boards/doc-board?expected_revision={}&expected_incarnation={parent}",
            updated["revision"]
        );
        assert_eq!(
            call("DELETE", &delete, token, Value::Null).await?.status(),
            StatusCode::NO_CONTENT
        );
        previous = parent.to_owned();
    }
    let version = state
        .board_store
        .version("renamed-doc-board")
        .await?
        .expect("renamed board version");
    assert_eq!(
        call(
            "DELETE",
            &format!(
                "/api/v1/admin/boards/renamed-doc-board?expected_revision={}&expected_incarnation={}",
                version.revision, version.incarnation
            ),
            Some(&admin.access_token),
            Value::Null
        )
        .await?
        .status(),
        StatusCode::NO_CONTENT
    );
    assert!(db.device_document_summaries().await?.is_empty());
    Ok(())
}
