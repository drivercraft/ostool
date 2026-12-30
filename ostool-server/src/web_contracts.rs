//! Explicit allowlist of wire types. No storage records or internal secrets.
use crate::{api, audit, device_security, persistence, security};
use ostool_service::{
    admin_events, admin_power,
    api::models::*,
    ota,
    persistence::{documents, leases},
};
use schemars::{SchemaGenerator, generate::SchemaSettings};

macro_rules! include_types {
    ($schemas:ident, $($ty:ty),+ $(,)?) => {
        $($schemas.subschema_for::<$ty>();)+
    };
}

fn responses() -> SchemaGenerator {
    let mut out = SchemaSettings::draft07().for_serialize().into_generator();
    include_types!(
        out,
        security::VerificationResult,
        security::sessions::RevokedSession,
        security::mfa::RecoveryCodes,
        audit::CleanupResult,
        api::site::SavedSite,
        security::mail::MailTestResult,
        crate::dashboard::DashboardInfo,
        ostool_serial::ManagerSnapshot,
        ErrorResponse,
        PublicDevice,
        AdminBoardSummary,
        ostool_service::api::router::BoardConfigResponse,
        LoaderDeviceSummary,
        VirtualDevicesResponse,
        DtbFileResponse,
        NetworkInterfaceSummary,
        SerialPortSummary,
        BoardRuntimeStatusResponse,
        AdminTftpConfigResponse,
        AdminTftpStatusResponse,
        AdminServerConfigResponse,
        SessionDetailResponse,
        AdminSession,
        ostool_core::job::Snapshot,
        ota::Job,
        admin_power::PowerResult,
        admin_events::Update,
        admin_events::LoaderOtaResources,
        audit::AuditPage,
        api::account::AccountOverview,
        api::account::Availability,
        documents::DocumentView,
        documents::DocumentSummary,
        api::documents::DeviceDocumentView,
        leases::LeasePage,
        device_security::ConnectionView,
        audit::Event,
        security::permissions::Capability,
        security::captcha::Challenge,
        security::config::AccountSettings,
        api::auth::PersonalAccessTokenResponse,
        persistence::roles::Role,
        persistence::accounts::TokenSummary,
        persistence::rentals::RentalRequest,
        persistence::rentals::ApplicationResult,
        api::site::LegalVersion,
        api::site::LegalDocument,
        api::site::MailDelivery,
        api::users::DeploymentInfo,
        api::site::SiteView,
        api::site::AccountSettingsView,
        api::site::SavedAccountSettings,
        api::auth::AuthUser,
        api::auth::AuthConfig,
        security::web::LoginResult,
        security::mfa::SecurityStatus,
        security::mfa::MfaEnrollment,
        security::mail::EmailChallenge,
        persistence::sessions::SecuritySessions,
    );
    persistence::response_schemas(&mut out);
    out
}

fn requests() -> SchemaGenerator {
    let mut input = SchemaSettings::draft07().for_deserialize().into_generator();
    include_types!(
        input,
        audit::Cleanup,
        ostool_service::api::ota::QueueRequest,
        AdminBoardUpsertRequest,
        SetDisabledRequest,
        CreateVirtualDeviceRequest,
        admin_power::PowerRequest,
        AdminTftpConfigUpdateRequest,
        UpdateServerConfigRequest,
        leases::LeaseFilters,
        audit::Filters,
        api::listing::Filters,
        api::listing::EditorFilters,
        api::site::SiteUpdate,
        api::site::AccountSettingsInput,
        api::auth::RegisterRequest,
        api::auth::LoginRequest,
        api::auth::AuthorizeDeviceRequest,
        api::auth::CreatePersonalAccessTokenRequest,
        device_security::ConnectionInput,
        persistence::roles::UserInput,
        persistence::roles::RoleInput,
        persistence::rentals::RequestInput,
        persistence::rentals::RentalInput,
    );
    api::account::request_schemas(&mut input);
    api::documents::request_schemas(&mut input);
    security::mfa::request_schemas(&mut input);
    security::mail::request_schemas(&mut input);
    input
}

#[test]
#[ignore = "explicit Web contract export"]
fn export() -> anyhow::Result<()> {
    let root = std::path::PathBuf::from(std::env::var("OSTOOL_SCHEMA_DIR")?);
    for (name, mut generator) in [("requests", requests()), ("responses", responses())] {
        std::fs::write(
            root.join(format!("{name}.json")),
            serde_json::to_vec(&generator.take_definitions(true))?,
        )?;
    }
    Ok(())
}

#[test]
fn web_wire_samples() {
    use ostool_service::config::{BuiltinTftpConfig, SystemTftpdHpaConfig, TftpConfig};
    use serde_json::{json, to_value};
    let builtin = TftpConfig::Builtin(BuiltinTftpConfig::default_with_root("root".into()));
    let system = TftpConfig::SystemTftpdHpa(SystemTftpdHpaConfig::default());
    for (config, provider) in [(builtin, "builtin"), (system, "system_tftpd_hpa")] {
        let sample = to_value(&config).unwrap();
        assert_eq!(sample["provider"], provider);
        assert_eq!(
            serde_json::from_value::<TftpConfig>(sample).unwrap(),
            config
        );
    }
    let create: device_security::ConnectionInput = serde_json::from_value(json!({
        "expected_incarnation":"parent","endpoint":"http://test"
    }))
    .unwrap();
    assert_eq!(create.expected_revision, None);
    let empty = documents::DocumentView {
        board_id: "board".into(),
        incarnation: "parent".into(),
        revision: 0,
        document: None,
    };
    assert_eq!(to_value(empty).unwrap()["document"], json!(null));
    let public = PublicDevice {
        id: "board".into(),
        board_type: "demo".into(),
        tags: vec![],
        disabled: false,
    };
    assert_eq!(
        to_value(public).unwrap(),
        json!({"id":"board","board_type":"demo","tags":[],"disabled":false})
    );
    let error = ErrorResponse {
        code: "board_incarnation_conflict".into(),
        message: "replaced".into(),
        details: None,
    };
    assert_eq!(
        to_value(error).unwrap()["code"],
        "board_incarnation_conflict"
    );
    let schemas = responses().take_definitions(true);
    assert!(
        !schemas["DeviceConnection"]["properties"]
            .as_object()
            .unwrap()
            .contains_key("token")
    );
    assert_eq!(
        schemas["Envelope"]["properties"]["kind"]["enum"],
        json!(["snapshot", "update"])
    );
}
