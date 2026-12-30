use std::{
    env::current_dir,
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
};

use anyhow::{Context, bail};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::fs;

const DEFAULT_SYSTEM_TFTP_ROOT: &str = "/srv/tftp";
const SYSTEM_CONFIG_DIR: &str = "/etc/ostool-server";
const SYSTEM_DATA_DIR: &str = "/var/lib/ostool-server";
const LOADER_DISCOVERY_PORT: u16 = 2998;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RuntimeConfig {
    pub listen_addr: SocketAddr,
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

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self::default_for_path(Path::new(".ostool-server.toml"))
    }
}

impl RuntimeConfig {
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
            listen_addr: SocketAddr::from(([127, 0, 0, 1], 2999)),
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

    pub async fn load_or_create(path: &Path) -> anyhow::Result<Self> {
        match fs::read_to_string(path).await {
            Ok(content) => {
                let mut config: Self = toml::from_str(&content)
                    .with_context(|| format!("failed to parse {}", path.display()))?;
                config.normalize_paths(path)?;
                config.sync_system_tftpd_hpa_config()?;
                config.sync_network_defaults();
                config.validate()?;
                Ok(config)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let mut config = Self::default_for_path(path);
                config.normalize_paths(path)?;
                config.sync_system_tftpd_hpa_config()?;
                config.sync_network_defaults();
                config.validate()?;
                config.write_to_path(path).await?;
                Ok(config)
            }
            Err(err) => Err(err.into()),
        }
    }

    pub async fn write_to_path(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .await
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        fs::write(path, toml::to_string_pretty(self)?)
            .await
            .with_context(|| format!("failed to write {}", path.display()))?;
        Ok(())
    }

    fn sync_system_tftpd_hpa_config(&mut self) -> anyhow::Result<()> {
        let TftpConfig::SystemTftpdHpa(cfg) = &mut self.tftp else {
            return Ok(());
        };

        match parse_tftpd_hpa_file(&cfg.config_path) {
            Ok(Some(existing)) => {
                let existing_dir = if existing.directory.is_absolute() {
                    existing.directory
                } else {
                    PathBuf::from(DEFAULT_SYSTEM_TFTP_ROOT)
                };
                cfg.root_dir = existing_dir;
                if let Some(username) = existing.username {
                    cfg.username = Some(username);
                }
                if let Some(address) = existing.address {
                    cfg.address = address;
                }
                if let Some(options) = existing.options {
                    cfg.options = options;
                }
            }
            Ok(None) => {
                cfg.root_dir = PathBuf::from(DEFAULT_SYSTEM_TFTP_ROOT);
            }
            Err(err) => return Err(err),
        }

        Ok(())
    }

    pub fn sync_network_defaults(&mut self) {
        if self.network.interface.trim().is_empty() {
            self.network.interface = crate::serial::network::default_non_loopback_interface_name()
                .unwrap_or_else(|| "lo".into());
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

        self.tftp.normalize_paths(config_path)?;
        Ok(())
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        self.network_test.validate(self.listen_addr)?;
        self.network.validate(
            self.tftp.enabled()
                || self.loader_network.enabled
                || (self.http_boot.enabled && self.http_boot.public_base_url.is_none()),
        )?;
        self.upload_limits.validate(false)?;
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
    #[serde(default)]
    pub listen_addr: Option<SocketAddr>,
    pub enabled: bool,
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

    pub fn validate(&self) -> anyhow::Result<()> {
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
            root_dir,
            listen_addr: None,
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
    pub fn validate(&self, public: bool) -> anyhow::Result<()> {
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
            !public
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "provider", rename_all = "snake_case")]
pub enum TftpConfig {
    Builtin(BuiltinTftpConfig),
    SystemTftpdHpa(SystemTftpdHpaConfig),
}

impl TftpConfig {
    pub fn normalize_paths(&mut self, config_path: &Path) -> anyhow::Result<()> {
        let base = std::path::absolute(config_path)?;
        let base = base.parent().context("missing config directory")?;
        anyhow::ensure!(
            !self.root_dir().as_os_str().is_empty(),
            "TFTP root_dir is required"
        );
        match self {
            Self::Builtin(cfg) => cfg.root_dir = absolutize_path(base, &cfg.root_dir),
            Self::SystemTftpdHpa(cfg) => {
                anyhow::ensure!(
                    !cfg.config_path.as_os_str().is_empty(),
                    "TFTP config_path is required"
                );
                cfg.root_dir = absolutize_path(base, &cfg.root_dir);
                cfg.config_path = absolutize_path(base, &cfg.config_path);
                cfg.address = cfg.address.trim().to_owned();
                cfg.service_name = cfg.service_name.trim().to_owned();
                cfg.options = cfg.options.trim().to_owned();
            }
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

impl TftpNetworkConfig {
    pub(crate) fn validate(&self, require_ipv4: bool) -> anyhow::Result<()> {
        let name = &self.interface;
        anyhow::ensure!(
            !name.trim().is_empty(),
            "network.interface must not be empty"
        );
        if require_ipv4 && name != "lo" {
            anyhow::ensure!(
                crate::tftp::status::resolve_interface_ipv4(name)?.is_some(),
                "network.interface `{name}` has no local IPv4 address"
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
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

#[derive(Debug)]
struct ParsedTftpdHpaConfig {
    username: Option<String>,
    directory: PathBuf,
    address: Option<String>,
    options: Option<String>,
}

fn parse_tftpd_hpa_file(path: &Path) -> anyhow::Result<Option<ParsedTftpdHpaConfig>> {
    if !path.exists() {
        return Ok(None);
    }

    let content = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    let mut username = None;
    let mut directory = None;
    let mut address = None;
    let mut options = None;

    for line in content.lines() {
        let Some((key, value)) = parse_key_value(line) else {
            continue;
        };
        match key {
            "TFTP_USERNAME" => username = Some(value),
            "TFTP_DIRECTORY" => directory = Some(PathBuf::from(value)),
            "TFTP_ADDRESS" => address = Some(value),
            "TFTP_OPTIONS" => options = Some(value),
            _ => {}
        }
    }

    let directory = directory.unwrap_or_else(|| PathBuf::from(DEFAULT_SYSTEM_TFTP_ROOT));
    Ok(Some(ParsedTftpdHpaConfig {
        username,
        directory,
        address,
        options,
    }))
}

fn parse_key_value(line: &str) -> Option<(&str, String)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let (key, value) = trimmed.split_once('=')?;
    Some((key.trim(), unquote(value.trim())))
}

fn unquote(value: &str) -> String {
    let mut chars = value.chars();
    match (chars.next(), value.chars().last()) {
        (Some('"'), Some('"')) | (Some('\''), Some('\'')) if value.len() >= 2 => {
            value[1..value.len() - 1].to_string()
        }
        _ => value.to_string(),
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
    use std::{
        net::SocketAddr,
        path::{Path, PathBuf},
    };

    use serde_json::json;
    use tempfile::tempdir;

    use super::{
        AxloaderSerialFlowControl, AxloaderSerialParameters, AxloaderSerialParity,
        AxloaderSerialStopBits, BoardConfig, BoardNetworkIdentity, BootConfig,
        CustomPowerManagement, LoaderNetworkConfig, PowerManagementConfig, RuntimeConfig,
        SerialPortKey, SerialPortKeyKind, UbootNetworkMode, UbootProfile, UefiHttpProfile,
        ZhongshengRelayPowerManagement,
    };

    #[test]
    fn server_config_round_trip_includes_network() {
        let config = RuntimeConfig::default();
        let encoded = toml::to_string_pretty(&config).unwrap();
        let decoded: RuntimeConfig = toml::from_str(&encoded).unwrap();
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
        let decoded: RuntimeConfig = toml::from_str(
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
        let config = RuntimeConfig::default();
        let encoded = toml::to_string_pretty(&config).unwrap();
        let mut value: toml::Value = toml::from_str(&encoded).unwrap();
        let mut network_test = toml::map::Map::new();
        network_test.insert("max_active_tests".into(), toml::Value::Integer(8));
        value
            .as_table_mut()
            .unwrap()
            .insert("network_test".into(), toml::Value::Table(network_test));
        let partial = toml::to_string(&value).unwrap();
        let mut decoded: RuntimeConfig = toml::from_str(&partial).unwrap();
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
        let decoded: RuntimeConfig = toml::from_str(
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
    fn device_network_requires_an_available_interface() {
        let mut config = RuntimeConfig::default();
        config.network.interface = "missing-interface-for-ostool-tests".into();
        config.http_boot.enabled = false;
        config.validate().unwrap();
        config.loader_network.enabled = true;
        assert!(
            config
                .validate()
                .unwrap_err()
                .to_string()
                .contains("network.interface")
        );
    }

    #[test]
    fn system_config_defaults_use_fhs_layout() {
        let config = RuntimeConfig::default_for_path(Path::new("/etc/ostool-server/config.toml"));
        assert_eq!(config.data_dir, PathBuf::from("/var/lib/ostool-server"));
        assert_eq!(
            config.http_boot.root_dir,
            PathBuf::from("/var/lib/ostool-server/http-boot")
        );
    }

    #[tokio::test]
    async fn write_to_path_persists_default_port_2999() {
        let temp = tempdir().unwrap();
        let path = temp.path().join("config.toml");
        let mut config =
            RuntimeConfig::default_for_path(Path::new("/etc/ostool-server/config.toml"));
        config.network.interface = "eth0".into();

        config.write_to_path(&path).await.unwrap();

        let content = std::fs::read_to_string(path).unwrap();
        assert!(content.contains("listen_addr = \"127.0.0.1:2999\""));
        assert!(content.contains("session_file_max_mib = 64"));
        assert!(content.contains("[http_boot]"));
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
    fn board_config_defaults_legacy_uboot_network_mode_to_dhcp() {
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
        assert_eq!(profile.dtb_name, None);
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
        assert!(properties.contains_key("dtb_name"));
        assert!(properties.contains_key("serial_parameters"));
        assert!(!properties.contains_key("boot_arch"));
        assert_eq!(schema["additionalProperties"], false);
    }

    #[test]
    fn httpboot_profile_supports_optional_dtb_name_and_validates_it() {
        let mut board = BoardConfig {
            id: "uefi-http-dtb".into(),
            allow_instant_use: false,
            reset_command: None,
            board_type: "aarch64-uefi-http".into(),
            tags: vec![],
            serial: None,
            power_management: PowerManagementConfig::Custom(CustomPowerManagement {
                resource_id: None,
                power_on_cmd: "true".into(),
                power_off_cmd: "true".into(),
            }),
            boot: BootConfig::UefiHttp(UefiHttpProfile {
                dtb_name: Some("board.dtb".into()),
                serial_parameters: None,
            }),
            network_identity: Some(BoardNetworkIdentity {
                mac_address: "02:00:00:00:00:01".parse().unwrap(),
            }),
            notes: None,
            disabled: false,
        };
        board.validate().unwrap();
        let encoded = toml::to_string(&board).unwrap();
        assert!(encoded.contains("dtb_name = \"board.dtb\""));
        let decoded: BoardConfig = toml::from_str(&encoded).unwrap();
        assert_eq!(decoded.boot.dtb_name(), Some("board.dtb"));

        *board.boot.dtb_name_mut().unwrap() = Some("../escape.dtb".into());
        assert!(board.validate().is_err());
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
