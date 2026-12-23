//! The deployed migration executable is tested against SQLite and PostgreSQL.
#[path = "support/database.rs"]
mod test_database;
use ostool_server::{
    BoardConfig, BootConfig, CustomPowerManagement, PowerManagementConfig, PxeProfile,
    ServerConfig, UbootProfile, persistence::Database,
};
use ostool_service::persistence::query::Statement;
use serde_json::Value;
use std::process::{Command, Output};
use test_database::PostgresFixture as _;
struct Fixture {
    root: tempfile::TempDir,
    database: Database,
    config: ServerConfig,
}
impl Fixture {
    async fn new(sqlite: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        let mut config = ServerConfig {
            runtime: ostool_service::RuntimeConfig {
                data_dir: root.path().join("data"),
                ..Default::default()
            },
            ..Default::default()
        };
        let database =
            test_database::prepare_backend(sqlite, &root.path().join("server.toml"), &mut config)
                .await
                .unwrap();
        std::fs::create_dir(root.path().join("boards")).unwrap();
        std::fs::create_dir(root.path().join("dtbs")).unwrap();
        std::fs::write(root.path().join("empty.env"), "").unwrap();
        Self {
            root,
            database,
            config,
        }
    }
    fn source(&self, board: &BoardConfig) {
        std::fs::write(
            self.root
                .path()
                .join("boards")
                .join(format!("{}.toml", board.id)),
            toml::to_string_pretty(board).unwrap(),
        )
        .unwrap();
    }
    async fn run(&self, dry: bool) -> Output {
        let path = self.root.path().to_owned();
        let url = self.config.database.url.clone().unwrap_or_else(|| {
            format!(
                "sqlite://{}",
                self.config.data_dir.join("ostool.sqlite3").display()
            )
        });
        let schema = self.config.database.schema.clone();
        tokio::task::spawn_blocking(move || {
            let mut command = Command::new(env!("CARGO_BIN_EXE_ostool-server-migrate-boards"));
            command
                .args([
                    "--board-dir",
                    path.join("boards").to_str().unwrap(),
                    "--dtb-dir",
                    path.join("dtbs").to_str().unwrap(),
                    "--env-file",
                    path.join("empty.env").to_str().unwrap(),
                ])
                .env("OSTOOL_DATABASE_URL", url)
                .env_remove("OSTOOL_DATABASE_SCHEMA")
                .env("OSTOOL_EDITION", "local");
            if let Some(schema) = schema {
                command.env("OSTOOL_DATABASE_SCHEMA", schema);
            }
            if dry {
                command.arg("--dry-run");
            }
            command.output().unwrap()
        })
        .await
        .unwrap()
    }
    async fn audit_count(&self) -> i64 {
        self.database
            .query(Statement::common(
                "SELECT count(*) FROM audit_events WHERE action='board.import'",
            ))
            .scalar_one()
            .await
            .unwrap()
    }
    async fn count(&self) -> i64 {
        self.database
            .query(Statement::common("SELECT count(*) FROM board_records"))
            .scalar_one()
            .await
            .unwrap()
    }
}
fn board(id: &str) -> BoardConfig {
    BoardConfig {
        allow_instant_use: false,
        reset_command: None,
        id: id.into(),
        board_type: "migration-test".into(),
        tags: vec!["source".into()],
        notes: Some("original inventory".into()),
        serial: None,
        disabled: false,
        network_identity: None,
        boot: BootConfig::Pxe(PxeProfile::default()),
        power_management: PowerManagementConfig::Custom(CustomPowerManagement {
            resource_id: None,
            power_on_cmd: "true".into(),
            power_off_cmd: "true".into(),
        }),
    }
}
fn success(output: &Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
#[tokio::test]
async fn sqlite_imports_boards_and_referenced_dtbs_once_without_changing_sources() {
    imports_boards_and_referenced_dtbs_once_without_changing_sources(true).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_imports_boards_and_referenced_dtbs_once_without_changing_sources() {
    imports_boards_and_referenced_dtbs_once_without_changing_sources(false).await;
}

async fn imports_boards_and_referenced_dtbs_once_without_changing_sources(sqlite: bool) {
    let f = Fixture::new(sqlite).await;
    let mut first = board("board-a");
    first.network_identity = Some(ostool_server::BoardNetworkIdentity {
        mac_address: "02:00:00:00:00:01".parse().unwrap(),
    });
    first.boot = BootConfig::Uboot(UbootProfile {
        use_tftp: false,
        dtb_name: Some("board.dtb".into()),
        kernel_load_addr: None,
        fit_load_addr: None,
        bootm_addr: None,
        network_mode: Default::default(),
        board_ip: None,
        server_ip: None,
        netmask: None,
        gatewayip: None,
    });
    f.source(&first);
    let mut second = board("board-b");
    second.network_identity = Some(ostool_server::BoardNetworkIdentity {
        mac_address: "02:00:00:00:00:02".parse().unwrap(),
    });
    second.boot = BootConfig::UefiHttp(ostool_server::UefiHttpProfile {
        serial_parameters: None,
    });
    f.source(&second);
    std::fs::write(
        f.root.path().join("dtbs/board.dtb"),
        b"original-dtb-content",
    )
    .unwrap();
    std::fs::write(f.root.path().join("dtbs/unreferenced.dtb"), b"not-imported").unwrap();
    let source = std::fs::read(f.root.path().join("boards/board-a.toml")).unwrap();
    let dry = f.run(true).await;
    success(&dry);
    assert_eq!(f.count().await, 0);
    assert_eq!(f.audit_count().await, 0);
    assert!(String::from_utf8_lossy(&dry.stdout).contains("Would import: 2 boards, 1 DTBs"));
    success(&f.run(false).await);
    assert_eq!(f.count().await, 2);
    let record: Value = f
        .database
        .query(Statement::common(
            "SELECT payload FROM board_records WHERE id='board-a'",
        ))
        .scalar_one()
        .await
        .unwrap();
    assert_eq!(record, serde_json::to_value(&first).unwrap());
    let content: Vec<u8> = f
        .database
        .query(Statement::common(
            "SELECT content FROM dtb_records WHERE name='board.dtb'",
        ))
        .scalar_one()
        .await
        .unwrap();
    assert_eq!(content, b"original-dtb-content");
    let dtb_count: i64 = f
        .database
        .query(Statement::common("SELECT count(*) FROM dtb_records"))
        .scalar_one()
        .await
        .unwrap();
    assert_eq!(dtb_count, 1);
    let repeat = f.run(false).await;
    success(&repeat);
    assert_eq!(f.count().await, 2);
    assert_eq!(f.audit_count().await, 1);
    assert!(
        String::from_utf8_lossy(&repeat.stdout)
            .contains("Identical records skipped: 2 boards, 1 DTBs")
    );
    assert_eq!(
        std::fs::read(f.root.path().join("boards/board-a.toml")).unwrap(),
        source
    );
    assert_eq!(
        std::fs::read(f.root.path().join("dtbs/board.dtb")).unwrap(),
        content
    );
    // Deleting the import sources cannot affect the running repository.
    std::fs::remove_dir_all(f.root.path().join("boards")).unwrap();
    assert_eq!(
        ostool_server::persistence::BoardStore::new(f.database.clone())
            .load_all()
            .await
            .unwrap()
            .len(),
        2
    );
}
#[tokio::test]
async fn sqlite_conflicts_and_invalid_input_never_partially_import() {
    conflicts_and_invalid_input_never_partially_import(true).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_conflicts_and_invalid_input_never_partially_import() {
    conflicts_and_invalid_input_never_partially_import(false).await;
}

async fn conflicts_and_invalid_input_never_partially_import(sqlite: bool) {
    let f = Fixture::new(sqlite).await;
    let initial = board("board-z");
    ostool_server::persistence::BoardStore::new(f.database.clone())
        .write_board(&initial)
        .await
        .unwrap();
    f.source(&board("board-a"));
    let mut changed = initial.clone();
    changed.notes = Some("do not overwrite".into());
    f.source(&changed);
    let result = f.run(false).await;
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("different contents"));
    assert_eq!(f.count().await, 1);
    std::fs::remove_file(f.root.path().join("boards/board-z.toml")).unwrap();
    std::fs::write(
        f.root.path().join("boards/bad.toml"),
        "id='broken'\nboard_type='invalid'",
    )
    .unwrap();
    assert!(!f.run(false).await.status.success());
    assert_eq!(f.count().await, 1);
}
#[tokio::test]
async fn sqlite_duplicate_macs_and_missing_referenced_dtb_are_rejected() {
    duplicate_macs_and_missing_referenced_dtb_are_rejected(true).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_duplicate_macs_and_missing_referenced_dtb_are_rejected() {
    duplicate_macs_and_missing_referenced_dtb_are_rejected(false).await;
}

async fn duplicate_macs_and_missing_referenced_dtb_are_rejected(sqlite: bool) {
    let f = Fixture::new(sqlite).await;
    let mut a = board("board-a");
    a.network_identity = Some(ostool_server::BoardNetworkIdentity {
        mac_address: "02:00:00:00:00:42".parse().unwrap(),
    });
    let mut b = a.clone();
    b.id = "board-b".into();
    f.source(&a);
    f.source(&b);
    let result = f.run(false).await;
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("duplicate source MAC"));
    assert_eq!(f.count().await, 0);
    std::fs::remove_file(f.root.path().join("boards/board-b.toml")).unwrap();
    ostool_server::persistence::BoardStore::new(f.database.clone())
        .write_board(&BoardConfig {
            allow_instant_use: false,
            reset_command: None,
            id: "existing".into(),
            ..a.clone()
        })
        .await
        .unwrap();
    let result = f.run(false).await;
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("already assigned"));
    assert_eq!(f.count().await, 1);
    a.network_identity = None;
    a.boot = BootConfig::Uboot(UbootProfile {
        use_tftp: false,
        dtb_name: Some("missing.dtb".into()),
        kernel_load_addr: None,
        fit_load_addr: None,
        bootm_addr: None,
        network_mode: Default::default(),
        board_ip: None,
        server_ip: None,
        netmask: None,
        gatewayip: None,
    });
    f.source(&a);
    assert!(!f.run(false).await.status.success());
    assert_eq!(f.count().await, 1);
}
#[tokio::test]
async fn sqlite_file_id_mismatch_and_dtb_conflict_preserve_database() {
    file_id_mismatch_and_dtb_conflict_preserve_database(true).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_file_id_mismatch_and_dtb_conflict_preserve_database() {
    file_id_mismatch_and_dtb_conflict_preserve_database(false).await;
}

async fn file_id_mismatch_and_dtb_conflict_preserve_database(sqlite: bool) {
    let f = Fixture::new(sqlite).await;
    std::fs::write(
        f.root.path().join("boards/wrong.toml"),
        toml::to_string(&board("different")).unwrap(),
    )
    .unwrap();
    assert!(!f.run(false).await.status.success());
    assert_eq!(f.count().await, 0);
    std::fs::remove_file(f.root.path().join("boards/wrong.toml")).unwrap();
    let mut a = board("board-a");
    a.boot = BootConfig::Uboot(UbootProfile {
        use_tftp: false,
        dtb_name: Some("board.dtb".into()),
        kernel_load_addr: None,
        fit_load_addr: None,
        bootm_addr: None,
        network_mode: Default::default(),
        board_ip: None,
        server_ip: None,
        netmask: None,
        gatewayip: None,
    });
    f.source(&a);
    std::fs::write(f.root.path().join("dtbs/board.dtb"), b"source").unwrap();
    ostool_server::DtbStore::new(f.database.clone())
        .write("board.dtb", b"database")
        .await
        .unwrap();
    assert!(!f.run(false).await.status.success());
    assert_eq!(f.count().await, 0);
    assert_eq!(
        ostool_server::DtbStore::new(f.database.clone())
            .read("board.dtb")
            .await
            .unwrap(),
        b"database"
    );
}

#[tokio::test]
#[ignore = "requires OSTOOL_TEST_DATABASE_URL and disposable PostgreSQL"]
async fn normal_import_initializes_empty_schema_without_starting_server() {
    let f = Fixture::new(false).await;
    f.source(&board("board-a"));
    let schema = f.config.database.schema.as_deref().unwrap();
    // A closed/empty target is initialized by the CLI itself, never by the runtime.
    sqlx::query(&format!("DROP SCHEMA \"{schema}\" CASCADE"))
        .execute(f.database.pool())
        .await
        .unwrap();
    let check = f.run(true).await;
    assert!(!check.status.success());
    assert!(String::from_utf8_lossy(&check.stderr).contains("requires the target schema"));
    success(&f.run(false).await);
    assert_eq!(f.count().await, 1);
    assert_eq!(
        ostool_server::persistence::BoardStore::new(f.database.clone())
            .load_all()
            .await
            .unwrap()["board-a"]
            .board_type,
        "migration-test"
    );
}

#[tokio::test]
async fn sqlite_database_write_failure_rolls_back_the_entire_import() {
    database_write_failure_rolls_back_the_entire_import(true).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_database_write_failure_rolls_back_the_entire_import() {
    database_write_failure_rolls_back_the_entire_import(false).await;
}

async fn database_write_failure_rolls_back_the_entire_import(sqlite: bool) {
    let f = Fixture::new(sqlite).await;
    f.source(&board("board-a"));
    f.source(&board("board-z"));
    let source = f.root.path().join("boards/board-z.toml");
    let original = std::fs::read(&source).unwrap();
    f.database
        .query(Statement::dialect(
            "ALTER TABLE board_records ADD CONSTRAINT reject_test_board CHECK(id <> 'board-z')",
            "CREATE TRIGGER reject_test_board BEFORE INSERT ON board_records WHEN NEW.id='board-z'
         BEGIN SELECT RAISE(ABORT, 'reject board'); END",
        ))
        .execute()
        .await
        .unwrap();
    let result = f.run(false).await;
    assert!(!result.status.success());
    assert_eq!(f.count().await, 0);
    assert_eq!(std::fs::read(source).unwrap(), original);
    assert_eq!(f.audit_count().await, 0);
}

#[tokio::test]
async fn sqlite_import_is_offline_repeatable_and_preserves_references() {
    use ostool_service::persistence::{Database, boards::BoardStore, dtbs::DtbStore};
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("ostool.sqlite3");
    let source = root.path().join("board-a.toml");
    let mut first = board("board-a");
    first.boot = BootConfig::Uboot(UbootProfile {
        dtb_name: Some("a.dtb".into()),
        ..Default::default()
    });
    let original = toml::to_string(&first).unwrap();
    std::fs::write(&source, &original).unwrap();
    let run = |dry| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ostool-server-migrate-boards"));
        command
            .arg("--sqlite")
            .arg(&path)
            .arg("--board-dir")
            .arg(root.path())
            .arg("--dtb-dir")
            .arg(root.path());
        if dry {
            command.arg("--dry-run");
        }
        command.output().unwrap()
    };
    assert!(!run(false).status.success());
    assert!(!path.exists());
    std::fs::write(root.path().join("a.dtb"), b"original").unwrap();
    std::fs::write(root.path().join("extra.dtb"), b"extra").unwrap();
    success(&run(true));
    assert!(!path.exists());
    success(&run(false));
    success(&run(true));
    success(&run(false));
    let lock = std::fs::File::open(root.path().join("service.lock")).unwrap();
    lock.try_lock().unwrap();
    assert!(!run(false).status.success());
    drop(lock);
    std::fs::write(
        root.path().join("board-b.toml"),
        toml::to_string(&board("board-b")).unwrap(),
    )
    .unwrap();
    std::fs::write(root.path().join("extra.dtb"), b"conflict").unwrap();
    assert!(!run(true).status.success());
    assert!(!run(false).status.success());
    assert_eq!(std::fs::read_to_string(&source).unwrap(), original);
    let db = Database::sqlite(&path).await.unwrap();
    let boards = BoardStore::new(db.clone());
    let dtbs = DtbStore::new(db);
    assert_eq!(boards.load_all().await.unwrap().len(), 1);
    assert_eq!(dtbs.read("extra.dtb").await.unwrap(), b"extra");
    assert!(dtbs.delete("a.dtb").await.is_err());
    assert!(
        dtbs.rename_with_content("a.dtb", "extra.dtb", Some(b"rollback"))
            .await
            .is_err()
    );
    assert_eq!(dtbs.read("a.dtb").await.unwrap(), b"original");
    dtbs.rename_with_content("a.dtb", "b.dtb", Some(b"updated"))
        .await
        .unwrap()
        .unwrap();
    dtbs.set_disabled("b.dtb", true).await.unwrap();
    drop((boards, dtbs));
    let db = Database::sqlite(&path).await.unwrap();
    let records = BoardStore::new(db.clone()).load_all().await.unwrap();
    let BootConfig::Uboot(boot) = &records["board-a"].boot else {
        panic!()
    };
    assert_eq!(boot.dtb_name.as_deref(), Some("b.dtb"));
    let dtbs = DtbStore::new(db);
    assert!(dtbs.read("b.dtb").await.is_err());
    dtbs.set_disabled("b.dtb", false).await.unwrap();
    assert_eq!(dtbs.read("b.dtb").await.unwrap(), b"updated");
}

#[test]
fn sqlite_import_accepts_standalone_dtbs_and_dry_run_never_initializes_an_existing_file() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("ostool.sqlite3");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ostool-server-migrate-boards"));
    command
        .arg("--sqlite")
        .arg(&path)
        .arg("--board-dir")
        .arg(root.path())
        .arg("--dtb-dir")
        .arg(root.path());
    assert!(!command.output().unwrap().status.success());
    std::fs::write(root.path().join("orphan.dtb"), b"unused").unwrap();
    std::fs::write(&path, []).unwrap();
    let mut dry_run = Command::new(command.get_program());
    dry_run.args(command.get_args()).arg("--dry-run");
    assert!(!dry_run.output().unwrap().status.success());
    assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
    success(&command.output().unwrap());
    success(&dry_run.output().unwrap());
    std::fs::write(root.path().join("orphan.dtb"), b"changed").unwrap();
    assert!(!dry_run.output().unwrap().status.success());
}

fn obsolete_httpboot_config(id: &str, kind: &str) -> String {
    format!(
        r#"id = "{id}"
board_type = "uefi"

[power_management]
kind = "custom"
power_on_cmd = "true"
power_off_cmd = "true"

[boot]
kind = "{kind}"
boot_arch = "riscv64"

[boot.serial_parameters]
baud_rate = 115200
data_bits = 8
parity = "none"
stop_bits = "one"
flow_control = "none"

[network_identity]
mac_address = "02:00:00:00:00:42"
"#
    )
}

#[test]
fn obsolete_httpboot_fields_and_invalid_toml_leave_sources_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.toml");
    let db = dir.path().join("inventory.sqlite3");
    for original in [
        obsolete_httpboot_config("legacy", "httpboot"),
        obsolete_httpboot_config("legacy", "uefi_http"),
        "invalid = [".into(),
    ] {
        std::fs::write(&path, &original).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_ostool-server-migrate-boards"))
            .arg("--board-dir")
            .arg(dir.path())
            .arg("--sqlite")
            .arg(&db)
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        assert!(!db.exists());
    }
}

#[tokio::test]
async fn sqlite_import_recognizes_initialized_lab_schema() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("ostool.sqlite3");
    let config = ostool_server::DatabaseConfig::default();
    let lab = Database::open(&config, root.path()).await.unwrap();
    lab.close().await;
    std::fs::write(
        root.path().join("board-a.toml"),
        toml::to_string(&board("board-a")).unwrap(),
    )
    .unwrap();
    for dry in [true, false, false] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ostool-server-migrate-boards"));
        cmd.arg("--sqlite")
            .arg(&path)
            .arg("--board-dir")
            .arg(root.path());
        if dry {
            cmd.arg("--dry-run");
        }
        success(&cmd.output().unwrap());
    }
    let lab = Database::open(&config, root.path()).await.unwrap();
    let imports: i64 = lab
        .query(ostool_service::persistence::query::Statement::common(
            "SELECT count(*) FROM audit_events WHERE action='board.import'",
        ))
        .scalar_one()
        .await
        .unwrap();
    assert_eq!(imports, 1);
    let records = ostool_service::persistence::boards::BoardStore::new(lab)
        .load_all()
        .await
        .unwrap();
    assert_eq!(records.len(), 1);
    assert!(records.contains_key("board-a"));
}
