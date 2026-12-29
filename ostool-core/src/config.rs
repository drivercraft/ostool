use anyhow::{Context, bail};
use httpboot_protocol::MacAddress;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    net::Ipv4Addr,
    path::{Component, Path},
};

pub fn normalize_dtb_name(name: &str) -> anyhow::Result<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        bail!("DTB name must not be empty");
    }
    if Path::new(trimmed).extension() != Some(OsStr::new("dtb")) {
        bail!("DTB name must end with `.dtb`");
    }

    let path = Path::new(trimmed);
    let mut normal_count = 0usize;
    for component in path.components() {
        match component {
            Component::Normal(_) => normal_count += 1,
            _ => bail!("DTB name must be a plain filename"),
        }
    }
    if normal_count != 1 {
        bail!("DTB name must be a plain filename");
    }

    Ok(trimmed.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct BoardConfig {
    #[serde(default)]
    pub allow_instant_use: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_command: Option<String>,
    pub id: String,
    pub board_type: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub serial: Option<SerialConfig>,
    pub power_management: PowerManagementConfig,
    pub boot: BootConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_identity: Option<BoardNetworkIdentity>,
    pub notes: Option<String>,
    #[serde(default)]
    pub disabled: bool,
}

impl BoardConfig {
    pub fn serial_available(&self) -> bool {
        self.serial.is_some() || matches!(self.boot, BootConfig::UefiHttp(_))
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        if let PowerManagementConfig::ZhongshengRelay(relay) = &self.power_management {
            relay.control.validate().map_err(anyhow::Error::msg)?;
        }
        anyhow::ensure!(
            self.reset_command
                .as_ref()
                .is_none_or(|c| !c.trim().is_empty() && c.len() <= 8192),
            "设备恢复命令不能为空且不能超过 8192 字节"
        );
        if let BootConfig::Uboot(profile) = &self.boot {
            profile.validate()?;
        }
        if let Some(name) = self.boot.dtb_name() {
            normalize_dtb_name(name)?;
        }
        if matches!(self.boot, BootConfig::UefiHttp(_)) && self.network_identity.is_none() {
            anyhow::bail!("network_identity.mac_address is required for httpboot boards");
        }
        if let BootConfig::UefiHttp(profile) = &self.boot
            && let Some(parameters) = profile.serial_parameters
        {
            parameters.validate()?;
            if !matches!(self.power_management, PowerManagementConfig::Qemu { .. }) {
                ostool_serial::validate_host_parameters(parameters.into_protocol()).map_err(
                    |error| {
                        anyhow::anyhow!(
                            "boot.serial_parameters is unsupported by the host serial backend: {error}"
                        )
                    },
                )?;
            }
        }
        if let PowerManagementConfig::Qemu { virtual_device_id } = &self.power_management {
            if !matches!(self.boot, BootConfig::UefiHttp(_)) {
                anyhow::bail!("QEMU boards must use httpboot");
            }
            if virtual_device_id.trim().is_empty() {
                anyhow::bail!("QEMU virtual_device_id must not be empty");
            }
            if self.network_identity.is_none() {
                anyhow::bail!("QEMU boards must configure network_identity.mac_address");
            }
        } else if self
            .serial
            .as_ref()
            .is_some_and(|serial| serial.key.kind == SerialPortKeyKind::Qemu)
        {
            anyhow::bail!("QEMU serial keys require QEMU power management");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct BoardNetworkIdentity {
    #[schemars(with = "String")]
    pub mac_address: MacAddress,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct SerialConfig {
    pub key: SerialPortKey,
    pub baud_rate: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_device_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_usb_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialOrd, Ord, PartialEq, Eq)]
pub struct SerialPortKey {
    pub kind: SerialPortKeyKind,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialOrd, Ord, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SerialPortKeyKind {
    SerialNumber,
    UsbId,
    UsbPath,
    Qemu,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PowerManagementConfig {
    Manual,
    Custom(CustomPowerManagement),
    ZhongshengRelay(ZhongshengRelayPowerManagement),
    Qemu { virtual_device_id: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct CustomPowerManagement {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<String>,
    pub power_on_cmd: String,
    pub power_off_cmd: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ZhongshengRelayPowerManagement {
    pub key: SerialPortKey,
    #[serde(default)]
    pub control: RelayControl,
}

/// How the relay controls the board's power input.
#[derive(Debug, Clone, Default, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum RelayControl {
    #[default]
    Switch,
    PowerButton {
        #[serde(default = "default_relay_press_ms")]
        power_on_press_ms: u64,
        #[serde(default = "default_relay_press_ms")]
        power_off_press_ms: u64,
    },
}

// Serde's internally tagged unit variants otherwise ignore extra fields.
impl<'de> Deserialize<'de> for RelayControl {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
        enum WireControl {
            Switch {},
            PowerButton {
                #[serde(default = "default_relay_press_ms")]
                power_on_press_ms: u64,
                #[serde(default = "default_relay_press_ms")]
                power_off_press_ms: u64,
            },
        }
        Ok(match WireControl::deserialize(deserializer)? {
            WireControl::Switch {} => Self::Switch,
            WireControl::PowerButton {
                power_on_press_ms,
                power_off_press_ms,
            } => Self::PowerButton {
                power_on_press_ms,
                power_off_press_ms,
            },
        })
    }
}

fn default_relay_press_ms() -> u64 {
    200
}

impl RelayControl {
    pub fn validate(&self) -> Result<(), String> {
        if let Self::PowerButton {
            power_on_press_ms,
            power_off_press_ms,
        } = self
        {
            for (name, value) in [
                ("power_on_press_ms", power_on_press_ms),
                ("power_off_press_ms", power_off_press_ms),
            ] {
                if !(50..=1000).contains(value) {
                    return Err(format!("relay {name} must be between 50 and 1000 ms"));
                }
            }
        }
        Ok(())
    }

    pub fn is_power_button(&self) -> bool {
        matches!(self, Self::PowerButton { .. })
    }
}

impl PowerManagementConfig {
    pub fn is_power_button(&self) -> bool {
        matches!(self, Self::ZhongshengRelay(relay) if relay.control.is_power_button())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BootConfig {
    Uboot(UbootProfile),
    Pxe(PxeProfile),
    #[serde(rename = "httpboot")]
    UefiHttp(UefiHttpProfile),
}

impl BootConfig {
    pub fn dtb_name(&self) -> Option<&str> {
        match self {
            Self::Uboot(profile) => profile.dtb_name.as_deref(),
            Self::UefiHttp(profile) => profile.dtb_name.as_deref(),
            Self::Pxe(_) => None,
        }
    }

    pub fn dtb_name_mut(&mut self) -> Option<&mut Option<String>> {
        match self {
            Self::Uboot(profile) => Some(&mut profile.dtb_name),
            Self::UefiHttp(profile) => Some(&mut profile.dtb_name),
            Self::Pxe(_) => None,
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Uboot(_) => "uboot",
            Self::Pxe(_) => "pxe",
            Self::UefiHttp(_) => "httpboot",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UbootProfile {
    #[serde(default)]
    pub use_tftp: bool,
    pub dtb_name: Option<String>,
    #[serde(default)]
    pub kernel_load_addr: Option<String>,
    #[serde(default)]
    pub fit_load_addr: Option<String>,
    #[serde(default)]
    pub bootm_addr: Option<String>,
    #[serde(default)]
    pub network_mode: UbootNetworkMode,
    #[serde(default)]
    pub board_ip: Option<String>,
    #[serde(default)]
    pub server_ip: Option<String>,
    #[serde(default)]
    pub netmask: Option<String>,
    #[serde(default)]
    pub gatewayip: Option<String>,
}

impl UbootProfile {
    pub fn validate(&self) -> anyhow::Result<()> {
        for (field, value) in [
            ("board_ip", self.board_ip.as_deref()),
            ("server_ip", self.server_ip.as_deref()),
            ("netmask", self.netmask.as_deref()),
            ("gatewayip", self.gatewayip.as_deref()),
        ] {
            if let Some(value) = value {
                ensure_ipv4(field, value)?;
            }
        }

        if self.network_mode == UbootNetworkMode::StaticIp && self.board_ip.is_none() {
            bail!("boot.board_ip must be configured when boot.network_mode is static_ip");
        }

        Ok(())
    }
}

fn ensure_ipv4(field: &str, value: &str) -> anyhow::Result<Ipv4Addr> {
    value
        .parse::<Ipv4Addr>()
        .with_context(|| format!("boot.{field} must be a valid IPv4 address"))
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UbootNetworkMode {
    #[default]
    Dhcp,
    StaticIp,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Default, PartialEq, Eq)]
pub struct PxeProfile {
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UefiHttpProfile {
    /// Optional board-owned device tree sent before the kernel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dtb_name: Option<String>,
    /// Optional host-side UART settings for axloader serial discovery.
    ///
    /// When omitted, the server uses the parameters reported by axloader (or
    /// its protocol fallback). This setting is intentionally separate from
    /// [`BoardConfig::serial`], which is retained for U-Boot/PXE consoles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_parameters: Option<AxloaderSerialParameters>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct AxloaderSerialParameters {
    pub baud_rate: u64,
    pub data_bits: u8,
    pub parity: AxloaderSerialParity,
    pub stop_bits: AxloaderSerialStopBits,
    pub flow_control: AxloaderSerialFlowControl,
}

impl AxloaderSerialParameters {
    pub fn validate(self) -> anyhow::Result<()> {
        if self.baud_rate == 0 {
            anyhow::bail!("boot.serial_parameters.baud_rate must be greater than 0");
        }
        if !matches!(self.data_bits, 7 | 8) {
            anyhow::bail!("boot.serial_parameters.data_bits must be 7 or 8");
        }
        Ok(())
    }

    pub fn into_protocol(self) -> httpboot_protocol::SerialParameters {
        httpboot_protocol::SerialParameters {
            baud_rate: self.baud_rate,
            data_bits: self.data_bits,
            parity: self.parity.into(),
            stop_bits: self.stop_bits.into(),
            flow_control: self.flow_control.into(),
        }
    }
}

impl From<AxloaderSerialParameters> for httpboot_protocol::SerialParameters {
    fn from(value: AxloaderSerialParameters) -> Self {
        value.into_protocol()
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AxloaderSerialParity {
    None,
    Odd,
    Even,
    Mark,
    Space,
}

impl From<AxloaderSerialParity> for httpboot_protocol::SerialParity {
    fn from(value: AxloaderSerialParity) -> Self {
        match value {
            AxloaderSerialParity::None => Self::None,
            AxloaderSerialParity::Odd => Self::Odd,
            AxloaderSerialParity::Even => Self::Even,
            AxloaderSerialParity::Mark => Self::Mark,
            AxloaderSerialParity::Space => Self::Space,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AxloaderSerialStopBits {
    One,
    OnePointFive,
    Two,
}

impl From<AxloaderSerialStopBits> for httpboot_protocol::SerialStopBits {
    fn from(value: AxloaderSerialStopBits) -> Self {
        match value {
            AxloaderSerialStopBits::One => Self::One,
            AxloaderSerialStopBits::OnePointFive => Self::OnePointFive,
            AxloaderSerialStopBits::Two => Self::Two,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AxloaderSerialFlowControl {
    None,
    RtsCts,
}

impl From<AxloaderSerialFlowControl> for httpboot_protocol::SerialFlowControl {
    fn from(value: AxloaderSerialFlowControl) -> Self {
        match value {
            AxloaderSerialFlowControl::None => Self::None,
            AxloaderSerialFlowControl::RtsCts => Self::RtsCts,
        }
    }
}
