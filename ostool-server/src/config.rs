use std::{
    env::current_dir,
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
};

use anyhow::{Context, bail};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const DEFAULT_SYSTEM_TFTP_ROOT: &str = "/srv/tftp";
const SYSTEM_CONFIG_DIR: &str = "/etc/ostool-server";
const SYSTEM_DATA_DIR: &str = "/var/lib/ostool-server";
const LOADER_DISCOVERY_PORT: u16 = 2998;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ServerConfig {
    #[serde(default)]
    pub security: crate::security::config::SecurityConfig,
    #[serde(default)]
    pub audit: AuditConfig,
    #[serde(default)]
    pub edition: Edition,
    pub listen_addr: SocketAddr,
    #[serde(default)]
    pub database: DatabaseConfig,
    #[serde(default)]
    pub auth: AuthConfig,
    #[serde(default)]
    pub network_test: NetworkTestConfig,
    pub data_dir: PathBuf,
    pub tftp: TftpConfig,
    #[serde(default)]
    pub http_boot: HttpBootConfig,
    #[serde(default)]
    pub loader_network: LoaderNetworkConfig,
    #[serde(default)]
    pub virtual_qemu: VirtualQemuConfig,
    pub network: TftpNetworkConfig,
    #[serde(default)]
    pub upload_limits: UploadLimitsConfig,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self::default_for_path(Path::new(".env"))
    }
}

impl ServerConfig {
    pub fn default_for_path(path: &Path) -> Self {
        let use_system_layout = path.starts_with(SYSTEM_CONFIG_DIR);

        let data_dir = if use_system_layout {
            PathBuf::from(SYSTEM_DATA_DIR)
        } else {
            PathBuf::from(".ostool-server")
        };

        let http_boot = HttpBootConfig::default_with_root(data_dir.join("http-boot"));
        let virtual_qemu = VirtualQemuConfig::default_with_runtime_dir(data_dir.join("qemu"));

        #[cfg(target_os = "linux")]
        let tftp = TftpConfig::SystemTftpdHpa(SystemTftpdHpaConfig::default());

        #[cfg(not(target_os = "linux"))]
        let tftp = TftpConfig::Builtin(BuiltinTftpConfig::default_with_root(
            data_dir.join("tftp-root"),
        ));

        Self {
            security: crate::security::config::SecurityConfig::default(),
            audit: AuditConfig::default(),
            edition: Edition::Local,
            listen_addr: SocketAddr::from(([127, 0, 0, 1], 2999)),
            database: DatabaseConfig::default(),
            auth: AuthConfig::default(),
            network_test: NetworkTestConfig::default(),
            data_dir,
            tftp,
            http_boot,
            loader_network: LoaderNetworkConfig::default(),
            virtual_qemu,
            network: TftpNetworkConfig::default(),
            upload_limits: UploadLimitsConfig::default(),
        }
    }

    pub fn normalize_paths(&mut self, config_path: &Path) -> anyhow::Result<()> {
        let config_dir = config_path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .map(PathBuf::from)
            .unwrap_or(current_dir()?);

        self.data_dir = absolutize_path(&config_dir, &self.data_dir);
        self.http_boot.root_dir = absolutize_path(&config_dir, &self.http_boot.root_dir);
        self.virtual_qemu.runtime_dir =
            absolutize_path(&config_dir, &self.virtual_qemu.runtime_dir);
        self.virtual_qemu.qemu_binary =
            absolutize_path(&config_dir, &self.virtual_qemu.qemu_binary);
        self.virtual_qemu.ovmf_code = absolutize_path(&config_dir, &self.virtual_qemu.ovmf_code);
        self.virtual_qemu.ovmf_vars = absolutize_path(&config_dir, &self.virtual_qemu.ovmf_vars);
        self.virtual_qemu.axloader_efi =
            absolutize_path(&config_dir, &self.virtual_qemu.axloader_efi);

        match &mut self.tftp {
            TftpConfig::Builtin(cfg) => {
                cfg.root_dir = absolutize_path(&config_dir, &cfg.root_dir);
            }
            TftpConfig::SystemTftpdHpa(cfg) => {
                cfg.root_dir = absolutize_path(&config_dir, &cfg.root_dir);
                cfg.config_path = absolutize_path(&config_dir, &cfg.config_path);
            }
        }

        Ok(())
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.edition.is_public() || self.auth.enabled,
            "public authentication cannot be disabled"
        );
        anyhow::ensure!(
            !self.edition.is_public() || self.listen_addr.ip().is_loopback(),
            "public user API must use a loopback listener behind the HTTPS gateway"
        );
        anyhow::ensure!(
            !self.security.dev_registration_codes || self.listen_addr.ip().is_loopback(),
            "development registration codes require a loopback API listener"
        );
        if self.edition.is_public() {
            self.auth.bootstrap_credentials()?;
        }
        self.tftp.validate_for_edition(self.edition)?;
        if let Some(addr) = self.http_boot.listen_addr {
            anyhow::ensure!(
                crate::device_network::is_lan_address(addr.ip())
                    && addr.port() != 0
                    && addr != self.listen_addr,
                "device HTTP listener must bind a separate explicit LAN address"
            );
            let base = crate::device_network::http_origin(
                self.http_boot.public_base_url.as_deref().ok_or_else(|| {
                    anyhow::anyhow!("device HTTP listener requires OSTOOL_HTTP_BOOT_BASE_URL")
                })?,
            )?;
            anyhow::ensure!(
                base.host_str()
                    .unwrap()
                    .trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()?
                    == addr.ip()
                    && base.port_or_known_default() == Some(addr.port()),
                "device HTTP origin must match the device listener address and port"
            );
        }
        if self
            .audit
            .retention_days
            .is_some_and(|days| days == 0 || days > 3650)
        {
            bail!("audit.retention_days must be 1..3650, or omitted to retain all logs");
        }
        if !(60..=86400).contains(&self.auth.access_token_ttl_secs)
            || !(300..=31536000).contains(&self.auth.refresh_token_ttl_secs)
            || !(60..=1800).contains(&self.auth.device_code_ttl_secs)
        {
            bail!(
                "auth token lifetimes must be access: 60..86400, refresh: 300..31536000, device: 60..1800 seconds"
            );
        }
        if !(1..=100).contains(&self.auth.max_active_sessions) {
            bail!("auth.max_active_sessions must be 1..100");
        }
        if self.database.max_connections == 0 {
            bail!("database.max_connections must be greater than 0");
        }
        for base in self
            .auth
            .public_base_url
            .iter()
            .chain(&self.auth.allowed_origins)
        {
            let url = url::Url::parse(base).context("auth origins must be absolute URLs")?;
            if !matches!(url.scheme(), "http" | "https")
                || url.host_str().is_none()
                || url.path() != "/"
                || url.query().is_some()
                || url.fragment().is_some()
                || !url.username().is_empty()
                || url.password().is_some()
            {
                bail!(
                    "auth origins must be HTTP(S) origins without credentials, path, query or fragment"
                );
            }
            let loopback = url.host().is_some_and(|host| match host {
                url::Host::Domain(host) => host == "localhost",
                url::Host::Ipv4(ip) => ip.is_loopback(),
                url::Host::Ipv6(ip) => ip.is_loopback(),
            });
            anyhow::ensure!(
                !self.edition.is_public() || url.scheme() == "https" || loopback,
                "authentication origins require HTTPS, except on loopback"
            );
            anyhow::ensure!(
                self.auth.public_base_url.as_ref().is_none_or(|primary| {
                    url::Url::parse(primary).is_ok_and(|primary| primary.scheme() == url.scheme())
                }),
                "authentication origins must use the same scheme as public_base_url"
            );
        }
        self.network_test.validate(self.listen_addr)?;
        if self.network.interface.trim().is_empty() {
            bail!(
                "network.interface must be configured or auto-detected from a non-loopback interface"
            );
        }
        self.upload_limits.validate(self.edition)?;
        if self.loader_network.bind_addr.port() != LOADER_DISCOVERY_PORT {
            bail!(
                "loader_network.bind_addr must use UDP port {}",
                LOADER_DISCOVERY_PORT
            );
        }
        self.virtual_qemu.validate()?;
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct AuditConfig {
    pub retention_days: Option<u32>,
    #[schemars(with = "Vec<String>")]
    pub trusted_proxies: Vec<std::net::IpAddr>,
}

/// Local deployments use anonymous HTTP; public deployments require authenticated HTTPS.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Edition {
    #[default]
    Local,
    Public,
}
impl Edition {
    pub fn is_public(self) -> bool {
        self == Self::Public
    }
}
impl std::str::FromStr for Edition {
    type Err = anyhow::Error;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "local" => Ok(Self::Local),
            "public" => Ok(Self::Public),
            _ => bail!("edition must be local or public"),
        }
    }
}

/// PostgreSQL connection settings shared by local and public editions.
/// A database URL must be supplied before starting the service.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct DatabaseConfig {
    #[serde(skip_serializing)]
    pub url: Option<String>,
    pub schema: Option<String>,
    pub max_connections: u32,
    pub migrate: bool,
}

impl std::fmt::Debug for DatabaseConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatabaseConfig")
            .field("schema", &self.schema)
            .field("max_connections", &self.max_connections)
            .field("migrate", &self.migrate)
            .finish_non_exhaustive()
    }
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            url: None,
            schema: None,
            max_connections: 10,
            migrate: true,
        }
    }
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct AuthConfig {
    /// Require browser cookies or CLI Bearer credentials in public edition.
    pub enabled: bool,
    pub access_token_ttl_secs: u64,
    pub refresh_token_ttl_secs: u64,
    pub device_code_ttl_secs: u64,
    pub allow_registration: bool,
    pub max_active_sessions: u32,
    pub public_base_url: Option<String>,
    /// Additional browser origins explicitly trusted for CSRF checks.
    pub allowed_origins: Vec<String>,
    pub bootstrap_admin_username: Option<String>,
    pub bootstrap_admin_email: Option<String>,
    #[serde(skip_serializing)]
    pub bootstrap_admin_password: Option<String>,
}

impl std::fmt::Debug for AuthConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthConfig")
            .field("enabled", &self.enabled)
            .field("allow_registration", &self.allow_registration)
            .field("public_base_url", &self.public_base_url)
            .finish_non_exhaustive()
    }
}

impl AuthConfig {
    pub(crate) fn bootstrap_credentials(&self) -> anyhow::Result<Option<(&str, &str)>> {
        let password = self.bootstrap_admin_password.as_deref();
        anyhow::ensure!(
            password.is_none_or(|value| !value.trim_start().starts_with("REPLACE_WITH_")),
            "OSTOOL_ADMIN_PASSWORD must not be a deployment placeholder"
        );
        Ok(self.bootstrap_admin_email.as_deref().zip(password))
    }

    /// Canonical user origin; device LAN transports use separate settings.
    pub fn public_url(&self) -> anyhow::Result<url::Url> {
        let url = url::Url::parse(
            self.public_base_url
                .as_deref()
                .context("service origin is unavailable")?,
        )?;
        let loopback = url.host().is_some_and(|host| match host {
            url::Host::Domain(host) => host == "localhost",
            url::Host::Ipv4(ip) => ip.is_loopback(),
            url::Host::Ipv6(ip) => ip.is_loopback(),
        });
        anyhow::ensure!(
            url.scheme() == "https" || (url.scheme() == "http" && loopback),
            "service origin requires HTTPS, except on loopback"
        );
        Ok(url)
    }
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            access_token_ttl_secs: 900,
            refresh_token_ttl_secs: 30 * 24 * 60 * 60,
            device_code_ttl_secs: 600,
            allow_registration: true,
            max_active_sessions: 10,
            public_base_url: None,
            allowed_origins: Vec::new(),
            bootstrap_admin_username: None,
            bootstrap_admin_email: None,
            bootstrap_admin_password: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct NetworkTestConfig {
    pub enabled: bool,
    pub listen_addr: SocketAddr,
    pub max_active_tests: usize,
    pub max_duration_secs: u64,
}

impl Default for NetworkTestConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            listen_addr: SocketAddr::from(([127, 0, 0, 1], 3000)),
            max_active_tests: 64,
            max_duration_secs: 3600,
        }
    }
}

impl NetworkTestConfig {
    fn validate(&self, management_addr: SocketAddr) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.enabled || self.listen_addr.ip().is_loopback(),
            "network test API must use a loopback listener behind the HTTPS gateway"
        );
        if self.listen_addr.port() == management_addr.port() {
            bail!("network_test.listen_addr must use a different port from listen_addr");
        }
        if self.max_active_tests == 0 {
            bail!("network_test.max_active_tests must be greater than 0");
        }
        if self.max_duration_secs == 0 {
            bail!("network_test.max_duration_secs must be greater than 0");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct HttpBootConfig {
    pub enabled: bool,
    #[serde(default)]
    pub listen_addr: Option<SocketAddr>,
    pub root_dir: PathBuf,
    pub public_base_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LoaderNetworkConfig {
    pub enabled: bool,
    pub bind_addr: SocketAddr,
}

impl Default for LoaderNetworkConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bind_addr: SocketAddr::from(([0, 0, 0, 0], LOADER_DISCOVERY_PORT)),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct VirtualQemuConfig {
    #[serde(default)]
    pub enabled: bool,
    pub qemu_binary: PathBuf,
    pub ovmf_code: PathBuf,
    pub ovmf_vars: PathBuf,
    pub axloader_efi: PathBuf,
    pub runtime_dir: PathBuf,
    pub network_namespace: String,
    pub bridge: String,
    #[serde(default)]
    pub tap_pool: Vec<String>,
    pub memory_mib: u32,
    pub cpus: u16,
}

impl Default for VirtualQemuConfig {
    fn default() -> Self {
        Self::default_with_runtime_dir(PathBuf::from(".ostool-server/qemu"))
    }
}

impl VirtualQemuConfig {
    pub fn default_with_runtime_dir(runtime_dir: PathBuf) -> Self {
        Self {
            enabled: false,
            qemu_binary: PathBuf::from("/usr/local/bin/qemu-system-x86_64"),
            ovmf_code: PathBuf::from("/usr/share/OVMF/OVMF_CODE_4M.fd"),
            ovmf_vars: PathBuf::from("/usr/share/OVMF/OVMF_VARS_4M.fd"),
            axloader_efi: PathBuf::from("axloader.efi"),
            runtime_dir,
            network_namespace: "ostool-qemu".into(),
            bridge: "ostool-br0".into(),
            tap_pool: vec!["ostool-tap0".into()],
            memory_mib: 512,
            cpus: 2,
        }
    }

    fn validate(&self) -> anyhow::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        if self.network_namespace.trim().is_empty() || self.bridge.trim().is_empty() {
            bail!("virtual_qemu.network_namespace and bridge must not be empty");
        }
        if self.tap_pool.is_empty() || self.tap_pool.iter().any(|name| name.trim().is_empty()) {
            bail!("virtual_qemu.tap_pool must contain at least one non-empty TAP name");
        }
        let unique_taps = self
            .tap_pool
            .iter()
            .collect::<std::collections::BTreeSet<_>>();
        if unique_taps.len() != self.tap_pool.len() {
            bail!("virtual_qemu.tap_pool must not contain duplicate TAP names");
        }
        if self.memory_mib == 0 || self.cpus == 0 {
            bail!("virtual_qemu memory_mib and cpus must be greater than 0");
        }
        Ok(())
    }
}

impl HttpBootConfig {
    pub fn default_with_root(root_dir: PathBuf) -> Self {
        Self {
            enabled: true,
            listen_addr: None,
            root_dir,
            public_base_url: None,
        }
    }
}

impl Default for HttpBootConfig {
    fn default() -> Self {
        Self::default_with_root(PathBuf::from(".ostool-server/http-boot"))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct UploadLimitsConfig {
    pub session_file_max_mib: u32,
    pub session_total_max_mib: u32,
    pub session_max_files: u32,
    pub storage_max_mib: u32,
    pub max_concurrent_uploads: u32,
    pub user_max_concurrent_uploads: u32,
    pub user_total_max_mib: u32,
    pub upload_timeout_secs: u32,
}

impl Default for UploadLimitsConfig {
    fn default() -> Self {
        Self {
            session_file_max_mib: 64,
            session_total_max_mib: 512,
            session_max_files: 128,
            storage_max_mib: 4096,
            max_concurrent_uploads: 4,
            user_max_concurrent_uploads: 2,
            user_total_max_mib: 1024,
            upload_timeout_secs: 300,
        }
    }
}
impl UploadLimitsConfig {
    pub fn validate(&self, edition: Edition) -> anyhow::Result<()> {
        anyhow::ensure!(
            (1..=1024).contains(&self.session_file_max_mib),
            "单文件上限须为 1–1024 MiB"
        );
        anyhow::ensure!(
            self.session_total_max_mib >= self.session_file_max_mib
                && self.storage_max_mib >= self.session_total_max_mib,
            "存储总量必须不小于会话容量，会话容量必须不小于单文件上限"
        );
        anyhow::ensure!(
            (1..=10000).contains(&self.session_max_files),
            "会话文件数须为 1–10000"
        );
        anyhow::ensure!(
            (1..=32).contains(&self.max_concurrent_uploads),
            "上传并发须为 1–32"
        );
        anyhow::ensure!(
            !edition.is_public()
                || ((1..=32).contains(&self.user_max_concurrent_uploads)
                    && self.user_total_max_mib >= self.session_file_max_mib),
            "账号上传并发须为 1–32，账号容量须不小于单文件上限"
        );
        anyhow::ensure!(
            (15..=3600).contains(&self.upload_timeout_secs),
            "上传总时限须为 15–3600 秒"
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "provider", rename_all = "snake_case")]
pub enum TftpConfig {
    Builtin(BuiltinTftpConfig),
    SystemTftpdHpa(SystemTftpdHpaConfig),
}

impl TftpConfig {
    pub fn validate_for_edition(&self, edition: Edition) -> anyhow::Result<()> {
        if edition.is_public() && self.enabled() {
            let addr = match self {
                Self::Builtin(config) => config.bind_addr,
                Self::SystemTftpdHpa(config) => config
                    .address
                    .parse::<SocketAddr>()
                    .context("public TFTP requires an explicit LAN bind address")?,
            };
            anyhow::ensure!(
                crate::device_network::is_lan_address(addr.ip()),
                "TFTP must bind an explicit device LAN address, not a public or wildcard address"
            );
        }
        Ok(())
    }

    pub fn enabled(&self) -> bool {
        match self {
            Self::Builtin(cfg) => cfg.enabled,
            Self::SystemTftpdHpa(cfg) => cfg.enabled,
        }
    }

    pub fn root_dir(&self) -> &Path {
        match self {
            Self::Builtin(cfg) => &cfg.root_dir,
            Self::SystemTftpdHpa(cfg) => &cfg.root_dir,
        }
    }

    pub fn provider_name(&self) -> &'static str {
        match self {
            Self::Builtin(_) => "builtin",
            Self::SystemTftpdHpa(_) => "system_tftpd_hpa",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Default)]
pub struct TftpNetworkConfig {
    pub interface: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct BuiltinTftpConfig {
    pub enabled: bool,
    pub root_dir: PathBuf,
    pub bind_addr: SocketAddr,
}

impl BuiltinTftpConfig {
    pub fn default_with_root(root_dir: PathBuf) -> Self {
        Self {
            enabled: false,
            root_dir,
            bind_addr: SocketAddr::from((Ipv4Addr::UNSPECIFIED, 69)),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SystemTftpdHpaConfig {
    pub enabled: bool,
    pub root_dir: PathBuf,
    pub config_path: PathBuf,
    pub service_name: String,
    pub username: Option<String>,
    pub address: String,
    pub options: String,
    pub manage_config: bool,
    pub reconcile_on_start: bool,
}

impl Default for SystemTftpdHpaConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            root_dir: PathBuf::from(DEFAULT_SYSTEM_TFTP_ROOT),
            config_path: PathBuf::from("/etc/default/tftpd-hpa"),
            service_name: "tftpd-hpa".to_string(),
            username: Some("tftp".to_string()),
            address: ":69".to_string(),
            options: "-l -s --map-file /etc/ostool-server-tftp.rules".to_string(),
            manage_config: false,
            reconcile_on_start: true,
        }
    }
}

fn absolutize_path(base_dir: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base_dir.join(path)
    }
}

pub use ostool_core::config::*;

#[cfg(test)]
mod tests {
    #[test]
    fn relay_control_validation_and_round_trip() {
        for (on, off, valid) in [
            (50, 1000, true),
            (1000, 50, true),
            (49, 200, false),
            (200, 1001, false),
        ] {
            let value = serde_json::json!({"mode":"power_button","power_on_press_ms":on,"power_off_press_ms":off});
            let control: super::RelayControl = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(control.validate().is_ok(), valid);
            assert_eq!(serde_json::to_value(control).unwrap(), value);
        }
        for value in [
            serde_json::json!({"mode":"power_button","power_on_press_ms":-1}),
            serde_json::json!({"mode":"power_button","power_off_press_ms":50.5}),
            serde_json::json!({"mode":"unknown"}),
            serde_json::json!({"mode":"switch","power_on_press_ms":200}),
            serde_json::json!({"mode":"power_button","typo":200}),
        ] {
            assert!(serde_json::from_value::<super::RelayControl>(value).is_err());
        }
    }

    #[test]
    fn relay_control_configuration_contract() {
        let key = serde_json::json!({"kind": "usb_path", "value": "/dev/test"});
        let old: super::ZhongshengRelayPowerManagement =
            serde_json::from_value(serde_json::json!({"key": key})).unwrap();
        assert_eq!(
            serde_json::to_value(old).unwrap()["control"],
            serde_json::json!({"mode": "switch"})
        );
        let button: super::ZhongshengRelayPowerManagement = serde_json::from_value(
            serde_json::json!({"key":key,"control":{"mode":"power_button"}}),
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(button).unwrap()["control"],
            serde_json::json!({"mode":"power_button","power_on_press_ms":200,"power_off_press_ms":200})
        );
    }

    use std::{
        net::SocketAddr,
        path::{Path, PathBuf},
    };

    use serde_json::json;

    use super::{
        AxloaderSerialFlowControl, AxloaderSerialParameters, AxloaderSerialParity,
        AxloaderSerialStopBits, BoardConfig, BoardNetworkIdentity, BootConfig,
        CustomPowerManagement, LoaderNetworkConfig, PowerManagementConfig, SerialPortKey,
        SerialPortKeyKind, ServerConfig, UbootNetworkMode, UbootProfile, UefiHttpProfile,
        ZhongshengRelayPowerManagement,
    };

    #[test]
    fn local_upload_settings_ignore_inactive_account_quotas() {
        let mut limits = super::UploadLimitsConfig {
            session_file_max_mib: 128,
            user_total_max_mib: 64,
            ..Default::default()
        };
        assert!(limits.validate(super::Edition::Local).is_ok());
        assert!(limits.validate(super::Edition::Public).is_err());
        limits.user_total_max_mib = 256;
        assert!(limits.validate(super::Edition::Public).is_ok());
        limits.session_total_max_mib = 64;
        assert!(limits.validate(super::Edition::Local).is_err());
        assert!(limits.validate(super::Edition::Public).is_err());
    }

    #[test]
    fn local_network_services_are_allowed_but_public_services_require_authentication() {
        let mut config = ServerConfig::default();
        config.network.interface = "lo".into();
        config.tftp = super::TftpConfig::Builtin(super::BuiltinTftpConfig {
            enabled: true,
            ..super::BuiltinTftpConfig::default_with_root("/tmp/local-tftp".into())
        });
        config.loader_network.enabled = true;
        config.validate().unwrap();
        config.edition = super::Edition::Public;
        config.auth.enabled = true;
        assert!(config.validate().unwrap_err().to_string().contains("TFTP"));
        if let super::TftpConfig::Builtin(tftp) = &mut config.tftp {
            tftp.bind_addr = "192.168.10.2:69".parse().unwrap();
        }
        config.validate().unwrap();
        config.listen_addr = "0.0.0.0:2999".parse().unwrap();
        assert!(
            config
                .validate()
                .unwrap_err()
                .to_string()
                .contains("public user API")
        );
    }

    #[test]
    fn server_config_round_trip_includes_network() {
        let config = ServerConfig::default();
        let encoded = toml::to_string_pretty(&config).unwrap();
        let decoded: ServerConfig = toml::from_str(&encoded).unwrap();
        assert_eq!(
            decoded.listen_addr,
            SocketAddr::from(([127, 0, 0, 1], 2999))
        );
        assert_eq!(
            decoded.network_test.listen_addr,
            SocketAddr::from(([127, 0, 0, 1], 3000))
        );
        assert!(decoded.network_test.enabled);
        assert_eq!(decoded.network_test.max_active_tests, 64);
        assert_eq!(decoded.network_test.max_duration_secs, 3600);
        assert_eq!(decoded.network.interface, "");
        assert_eq!(decoded.upload_limits.session_file_max_mib, 64);
        assert!(decoded.http_boot.root_dir.ends_with("http-boot"));
    }

    #[test]
    fn server_config_defaults_upload_limits_when_missing() {
        let decoded: ServerConfig = toml::from_str(
            r#"
listen_addr = "0.0.0.0:2999"
data_dir = ".ostool-server"

[tftp]
provider = "builtin"
enabled = true
root_dir = ".ostool-server/tftp-root"
bind_addr = "0.0.0.0:69"

[network]
interface = "eth0"
"#,
        )
        .unwrap();

        assert_eq!(decoded.upload_limits.session_file_max_mib, 64);
        assert!(decoded.network_test.enabled);
        assert_eq!(decoded.network_test.listen_addr.port(), 3000);
    }

    #[test]
    fn network_test_config_accepts_partial_table_and_rejects_invalid_values() {
        let config = ServerConfig::default();
        let encoded = toml::to_string_pretty(&config).unwrap();
        let mut value: toml::Value = toml::from_str(&encoded).unwrap();
        let mut network_test = toml::map::Map::new();
        network_test.insert("max_active_tests".into(), toml::Value::Integer(8));
        value
            .as_table_mut()
            .unwrap()
            .insert("network_test".into(), toml::Value::Table(network_test));
        let partial = toml::to_string(&value).unwrap();
        let mut decoded: ServerConfig = toml::from_str(&partial).unwrap();
        assert_eq!(decoded.network_test.max_active_tests, 8);

        decoded.network_test.max_active_tests = 0;
        assert!(
            decoded
                .validate()
                .unwrap_err()
                .to_string()
                .contains("max_active_tests")
        );
        decoded.network_test.max_active_tests = 64;
        decoded.network_test.max_duration_secs = 0;
        assert!(
            decoded
                .validate()
                .unwrap_err()
                .to_string()
                .contains("max_duration_secs")
        );
        decoded.network_test.max_duration_secs = 3600;
        decoded.network_test.listen_addr = "127.0.0.1:2999".parse().unwrap();
        assert!(
            decoded
                .validate()
                .unwrap_err()
                .to_string()
                .contains("different port")
        );
    }

    #[test]
    fn server_config_defaults_http_boot_when_missing_optional_fields() {
        let decoded: ServerConfig = toml::from_str(
            r#"
listen_addr = "0.0.0.0:2999"
data_dir = ".ostool-server"

[http_boot]
enabled = true
root_dir = ".ostool-server/http-boot"

[tftp]
provider = "builtin"
enabled = true
root_dir = ".ostool-server/tftp-root"
bind_addr = "0.0.0.0:69"

[network]
interface = "eth0"
"#,
        )
        .unwrap();

        assert!(decoded.http_boot.enabled);
        assert_eq!(
            decoded.http_boot.root_dir,
            PathBuf::from(".ostool-server/http-boot")
        );
        assert_eq!(decoded.http_boot.public_base_url, None);
    }

    #[test]
    fn system_config_defaults_use_fhs_layout() {
        let config = ServerConfig::default_for_path(Path::new("/etc/ostool-server/config.toml"));
        assert_eq!(config.data_dir, PathBuf::from("/var/lib/ostool-server"));
        assert_eq!(
            config.http_boot.root_dir,
            PathBuf::from("/var/lib/ostool-server/http-boot")
        );
    }

    #[test]
    fn board_config_rejects_legacy_uboot_net_fields() {
        let config = r#"
id = "demo"
board_type = "demo"
tags = []
disabled = false

[boot]
kind = "uboot"
use_tftp = true

[boot.net]
interface = "eth0"
"#;

        let err = toml::from_str::<BoardConfig>(config).unwrap_err();
        let message = err.to_string();
        assert!(
            message.contains("unknown field") || message.contains("net"),
            "unexpected error: {message}"
        );
    }

    #[test]
    fn board_config_rejects_legacy_power_command_fields() {
        let config = r#"
id = "demo"
board_type = "demo"
tags = []
disabled = false

[boot]
kind = "uboot"
use_tftp = false
board_reset_cmd = "reboot"
board_power_off_cmd = "shutdown"
"#;

        let err = toml::from_str::<BoardConfig>(config).unwrap_err();
        let message = err.to_string();
        assert!(
            message.contains("unknown field") || message.contains("board_reset_cmd"),
            "unexpected error: {message}"
        );
    }

    #[test]
    fn board_config_defaults_uboot_network_mode_to_dhcp() {
        let config = r#"
id = "demo"
board_type = "demo"
tags = []
disabled = false

[power_management]
kind = "custom"
power_on_cmd = "echo on"
power_off_cmd = "echo off"

[boot]
kind = "uboot"
use_tftp = true
"#;

        let decoded: BoardConfig = toml::from_str(config).unwrap();
        let BootConfig::Uboot(profile) = decoded.boot else {
            panic!("expected uboot profile");
        };
        assert_eq!(profile.network_mode, UbootNetworkMode::Dhcp);
    }

    #[test]
    fn board_config_rejects_static_uboot_network_without_board_ip() {
        let config = r#"
id = "demo"
board_type = "demo"
tags = []
disabled = false

[power_management]
kind = "custom"
power_on_cmd = "echo on"
power_off_cmd = "echo off"

[boot]
kind = "uboot"
use_tftp = true
network_mode = "static_ip"
"#;

        let decoded: BoardConfig = toml::from_str(config).unwrap();
        let err = decoded.validate().unwrap_err();
        assert!(err.to_string().contains("board_ip"));
    }

    #[test]
    fn board_config_rejects_invalid_uboot_network_ipv4_fields() {
        for field in ["board_ip", "server_ip", "netmask", "gatewayip"] {
            let extra = if field == "board_ip" {
                r#"board_ip = "not-an-ip""#.to_string()
            } else {
                format!("board_ip = \"192.168.10.20\"\n{field} = \"not-an-ip\"")
            };
            let config = format!(
                r#"
id = "demo"
board_type = "demo"
tags = []
disabled = false

[power_management]
kind = "custom"
power_on_cmd = "echo on"
power_off_cmd = "echo off"

[boot]
kind = "uboot"
use_tftp = true
network_mode = "static_ip"
{extra}
"#
            );

            let decoded: BoardConfig = toml::from_str(&config).unwrap();
            let err = decoded.validate().unwrap_err();
            assert!(
                err.to_string().contains(field),
                "expected {field} in error, got {err:#}"
            );
        }
    }

    #[test]
    fn board_config_serialization_omits_removed_fields() {
        let board = BoardConfig {
            allow_instant_use: false,
            reset_command: None,
            id: "demo-1".into(),
            board_type: "demo".into(),
            tags: vec!["lab".into()],
            serial: None,
            power_management: PowerManagementConfig::Custom(CustomPowerManagement {
                resource_id: None,
                power_on_cmd: "echo on".into(),
                power_off_cmd: "echo off".into(),
            }),
            boot: BootConfig::Uboot(UbootProfile {
                use_tftp: true,
                dtb_name: Some("board.dtb".into()),
                ..Default::default()
            }),
            network_identity: None,
            notes: None,
            disabled: false,
        };

        let value = serde_json::to_value(&board).unwrap();
        assert_eq!(value["id"], json!("demo-1"));
        assert!(value.get("name").is_none());
        assert!(value["boot"].get("success_regex").is_none());
        assert!(value["boot"].get("fail_regex").is_none());
        assert!(value["boot"].get("uboot_cmd").is_none());
        assert!(value["boot"].get("shell_prefix").is_none());
        assert!(value["boot"].get("shell_init_cmd").is_none());
        assert_eq!(value["boot"]["dtb_name"], json!("board.dtb"));
    }

    #[test]
    fn board_config_uboot_profile_supports_load_addresses() {
        let config = r#"
id = "demo-1"
board_type = "demo"

[power_management]
kind = "custom"
power_on_cmd = "echo on"
power_off_cmd = "echo off"

[boot]
kind = "uboot"
kernel_load_addr = "0x80200000"
fit_load_addr = "0x82200000"
bootm_addr = "0x82200000"
"#;

        let decoded: BoardConfig = toml::from_str(config).unwrap();
        let BootConfig::Uboot(profile) = decoded.boot else {
            panic!("expected uboot profile");
        };
        assert_eq!(profile.kernel_load_addr.as_deref(), Some("0x80200000"));
        assert_eq!(profile.fit_load_addr.as_deref(), Some("0x82200000"));
        assert_eq!(profile.bootm_addr.as_deref(), Some("0x82200000"));
    }

    #[test]
    fn board_config_round_trip_supports_httpboot_boot() {
        let board = BoardConfig {
            allow_instant_use: false,
            reset_command: None,
            id: "uefi-http-01".into(),
            board_type: "x86_64-uefi-http".into(),
            tags: vec!["uefi-http".into()],
            serial: None,
            power_management: PowerManagementConfig::Custom(CustomPowerManagement {
                resource_id: None,
                power_on_cmd: "true".into(),
                power_off_cmd: "true".into(),
            }),
            boot: BootConfig::UefiHttp(UefiHttpProfile {
                dtb_name: None,
                serial_parameters: None,
            }),
            network_identity: Some(BoardNetworkIdentity {
                mac_address: "02:00:00:00:00:01".parse().unwrap(),
            }),
            notes: None,
            disabled: false,
        };

        let encoded = toml::to_string_pretty(&board).unwrap();
        assert!(encoded.contains("kind = \"httpboot\""));
        assert!(!encoded.contains("boot_arch"));
        assert!(encoded.contains("mac_address = \"02:00:00:00:00:01\""));

        let decoded: BoardConfig = toml::from_str(&encoded).unwrap();
        let BootConfig::UefiHttp(profile) = decoded.boot else {
            panic!("expected httpboot");
        };
        assert_eq!(profile.serial_parameters, None);
        assert_eq!(
            decoded.network_identity.unwrap().mac_address.to_string(),
            "02:00:00:00:00:01"
        );
    }

    #[test]
    fn legacy_httpboot_arch_is_rejected_without_migration() {
        let error = toml::from_str::<UefiHttpProfile>("boot_arch = \"riscv64\"\n").unwrap_err();
        assert!(error.to_string().contains("unknown field `boot_arch`"));

        let error = serde_json::from_value::<UefiHttpProfile>(json!({ "boot_arch": "riscv64" }))
            .unwrap_err();
        assert!(error.to_string().contains("unknown field `boot_arch`"));
    }

    #[test]
    fn legacy_httpboot_alias_is_rejected() {
        let error = toml::from_str::<BootConfig>("kind = \"uefi_http\"\n").unwrap_err();
        assert!(error.to_string().contains("unknown variant `uefi_http`"));
    }

    #[test]
    fn removed_loader_network_public_base_url_is_rejected() {
        let error = toml::from_str::<LoaderNetworkConfig>(
            "enabled = true\nbind_addr = \"0.0.0.0:2998\"\npublic_base_url = \"http://host\"\n",
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("unknown field `public_base_url`")
        );
    }

    #[test]
    fn httpboot_schema_only_exposes_current_settings() {
        let schema = serde_json::to_value(schemars::schema_for!(UefiHttpProfile)).unwrap();
        let properties = schema["properties"].as_object().unwrap();
        assert!(properties.contains_key("serial_parameters"));
        assert!(!properties.contains_key("boot_arch"));
        assert_eq!(schema["additionalProperties"], false);
    }

    #[test]
    fn httpboot_profile_rejects_unknown_settings() {
        let error = serde_json::from_value::<UefiHttpProfile>(json!({
            "serial_paramters": {}
        }))
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("unknown field `serial_paramters`")
        );
    }

    #[test]
    fn httpboot_serial_parameters_are_optional_and_round_trip() {
        let parameters = AxloaderSerialParameters {
            baud_rate: 921_600,
            data_bits: 8,
            parity: AxloaderSerialParity::Even,
            stop_bits: AxloaderSerialStopBits::Two,
            flow_control: AxloaderSerialFlowControl::RtsCts,
        };
        let board = BoardConfig {
            allow_instant_use: false,
            reset_command: None,
            id: "uefi-http-serial".into(),
            board_type: "x86_64-uefi-http".into(),
            tags: vec![],
            serial: None,
            power_management: PowerManagementConfig::Custom(CustomPowerManagement {
                resource_id: None,
                power_on_cmd: "true".into(),
                power_off_cmd: "true".into(),
            }),
            boot: BootConfig::UefiHttp(UefiHttpProfile {
                dtb_name: None,
                serial_parameters: Some(parameters),
            }),
            network_identity: Some(BoardNetworkIdentity {
                mac_address: "02:00:00:00:00:01".parse().unwrap(),
            }),
            notes: None,
            disabled: false,
        };

        let encoded = toml::to_string(&board).unwrap();
        assert!(encoded.contains("serial_parameters"));
        let decoded: BoardConfig = toml::from_str(&encoded).unwrap();
        let BootConfig::UefiHttp(profile) = decoded.boot else {
            panic!("expected httpboot");
        };
        assert_eq!(profile.serial_parameters, Some(parameters));
        assert_eq!(parameters.into_protocol().baud_rate, 921_600);
    }

    #[test]
    fn physical_httpboot_rejects_host_unsupported_serial_modes() {
        let mut board = BoardConfig {
            allow_instant_use: false,
            reset_command: None,
            id: "uefi-http-serial-invalid".into(),
            board_type: "x86_64-uefi-http".into(),
            tags: vec![],
            serial: None,
            power_management: PowerManagementConfig::Custom(CustomPowerManagement {
                resource_id: None,
                power_on_cmd: "true".into(),
                power_off_cmd: "true".into(),
            }),
            boot: BootConfig::UefiHttp(UefiHttpProfile {
                dtb_name: None,
                serial_parameters: Some(AxloaderSerialParameters {
                    baud_rate: 115_200,
                    data_bits: 8,
                    parity: AxloaderSerialParity::Mark,
                    stop_bits: AxloaderSerialStopBits::One,
                    flow_control: AxloaderSerialFlowControl::None,
                }),
            }),
            network_identity: Some(BoardNetworkIdentity {
                mac_address: "02:00:00:00:00:01".parse().unwrap(),
            }),
            notes: None,
            disabled: false,
        };
        let error = board.validate().unwrap_err().to_string();
        assert!(error.contains("unsupported by the host serial backend"));

        if let BootConfig::UefiHttp(profile) = &mut board.boot {
            profile.serial_parameters.as_mut().unwrap().parity = AxloaderSerialParity::None;
            profile.serial_parameters.as_mut().unwrap().stop_bits =
                AxloaderSerialStopBits::OnePointFive;
        }
        let error = board.validate().unwrap_err().to_string();
        assert!(error.contains("unsupported by the host serial backend"));
    }

    #[test]
    fn httpboot_board_requires_persistent_network_identity() {
        let mut board = BoardConfig {
            allow_instant_use: false,
            reset_command: None,
            id: "uefi-http-01".into(),
            board_type: "x86_64-uefi-http".into(),
            tags: vec![],
            serial: None,
            power_management: PowerManagementConfig::Custom(CustomPowerManagement {
                resource_id: None,
                power_on_cmd: "true".into(),
                power_off_cmd: "true".into(),
            }),
            boot: BootConfig::UefiHttp(UefiHttpProfile {
                dtb_name: None,
                serial_parameters: None,
            }),
            network_identity: None,
            notes: None,
            disabled: false,
        };

        assert!(
            board
                .validate()
                .unwrap_err()
                .to_string()
                .contains("network_identity.mac_address is required for httpboot boards")
        );
        board.network_identity = Some(BoardNetworkIdentity {
            mac_address: "02:00:00:00:00:01".parse().unwrap(),
        });
        board.validate().unwrap();
    }

    #[test]
    fn qemu_board_requires_httpboot_and_derives_virtual_serial() {
        let mut board = BoardConfig {
            allow_instant_use: false,
            reset_command: None,
            id: "qemu-01".into(),
            board_type: "qemu-x86_64".into(),
            tags: vec![],
            serial: Some(super::SerialConfig {
                key: SerialPortKey {
                    kind: SerialPortKeyKind::Qemu,
                    value: "virtual-1".into(),
                },
                baud_rate: 115_200,
                resolved_device_path: None,
                resolved_usb_path: None,
            }),
            power_management: PowerManagementConfig::Qemu {
                virtual_device_id: "virtual-1".into(),
            },
            boot: BootConfig::Pxe(Default::default()),
            network_identity: Some(BoardNetworkIdentity {
                mac_address: "02:00:00:00:00:01".parse().unwrap(),
            }),
            notes: None,
            disabled: false,
        };

        assert_eq!(
            board.validate().unwrap_err().to_string(),
            "QEMU boards must use httpboot"
        );
        board.boot = BootConfig::UefiHttp(UefiHttpProfile {
            dtb_name: None,
            serial_parameters: None,
        });
        board.validate().unwrap();
        board.serial = None;
        board.validate().unwrap();
        assert!(board.serial_available());
    }

    #[test]
    fn board_config_rejects_legacy_httpboot_strategy() {
        let error = toml::from_str::<BoardConfig>(
            r#"
id = "uefi-http-01"
board_type = "x86_64-uefi-http"
tags = []
disabled = false

[power_management]
kind = "custom"
power_on_cmd = "true"
power_off_cmd = "true"

[boot]
kind = "httpboot"
boot_arch = "x86_64"
strategy = "loader_discovery"
mac = "1c:69:7a:dc:f3:47"
"#,
        )
        .unwrap_err();

        assert!(error.to_string().contains("unknown field"));
    }

    #[test]
    fn board_config_round_trip_supports_relay_power_management_key() {
        let board = BoardConfig {
            allow_instant_use: false,
            reset_command: None,
            id: "demo-relay".into(),
            board_type: "demo".into(),
            tags: vec![],
            serial: None,
            power_management: PowerManagementConfig::ZhongshengRelay(
                ZhongshengRelayPowerManagement {
                    control: Default::default(),
                    key: SerialPortKey {
                        kind: SerialPortKeyKind::SerialNumber,
                        value: "relay-key".into(),
                    },
                },
            ),
            boot: BootConfig::Pxe(Default::default()),
            network_identity: None,
            notes: None,
            disabled: false,
        };

        let encoded = toml::to_string_pretty(&board).unwrap();
        assert!(encoded.contains("kind = \"zhongsheng_relay\""));
        assert!(encoded.contains("[power_management.key]"));
        assert!(encoded.contains("value = \"relay-key\""));

        let decoded: BoardConfig = toml::from_str(&encoded).unwrap();
        let PowerManagementConfig::ZhongshengRelay(relay) = decoded.power_management else {
            panic!("expected relay power management");
        };
        assert_eq!(relay.key.kind, SerialPortKeyKind::SerialNumber);
        assert_eq!(relay.key.value, "relay-key");
    }

    #[test]
    fn board_config_rejects_legacy_relay_serial_port_field() {
        let config = r#"
id = "demo"
board_type = "demo"
tags = []
disabled = false

[power_management]
kind = "zhongsheng_relay"
serial_port = "/dev/ttyUSB0"

[boot]
kind = "pxe"
"#;

        let err = toml::from_str::<BoardConfig>(config).unwrap_err();
        let message = err.to_string();
        assert!(
            message.contains("unknown field") || message.contains("serial_port"),
            "unexpected error: {message}"
        );
    }
}

#[cfg(test)]
#[test]
fn authentication_origins_require_explicit_secure_configuration() {
    let mut config = ServerConfig {
        edition: Edition::Public,
        ..Default::default()
    };
    config.network.interface = "lo".into();
    config.auth.public_base_url = Some("https://192.168.20.10:3443".into());
    config.auth.allowed_origins = vec![
        "https://127.0.0.1:3443".into(),
        "https://boards.example.com".into(),
    ];
    config.validate().unwrap();
    for invalid in [
        "http://192.168.20.10",
        "https://example.com/path",
        "https://user@example.com",
        "https://example.com?x=1",
        "https://example.com#x",
        "file:///tmp",
        "http://localhost:3443",
    ] {
        config.auth.allowed_origins = vec![invalid.into()];
        assert!(config.validate().is_err(), "{invalid}");
    }
    config.auth.public_base_url = Some("http://127.0.0.1:2999".into());
    config.auth.allowed_origins = vec!["http://localhost:2999".into()];
    config.validate().unwrap();
    config.auth.public_base_url = Some("http://192.168.20.10:2999".into());
    assert!(config.validate().is_err());
}
