//! Deployment choices. The hardware layer never selects a deployment.
use chrono::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerPolicy {
    Preserve,
    PowerOff,
}

#[derive(Debug, Clone, Copy, serde::Serialize)]
#[cfg_attr(
    any(feature = "server", feature = "client"),
    derive(schemars::JsonSchema)
)]
#[serde(rename_all = "lowercase")]
pub enum Deployment {
    Local,
    Lab,
}

#[cfg(any(feature = "server", feature = "client"))]
#[derive(serde::Serialize, schemars::JsonSchema)]
pub struct Capabilities {
    pub mode: Deployment,
    pub trusted_permissions: Vec<&'static str>,
    pub http_boot_requires_connection: bool,
    pub rentals: bool,
    pub jobs: bool,
    pub session_history: bool,
    pub runtime_settings: bool,
    pub tftp_management: bool,
    pub host_qemu: bool,
    pub site: bool,
    pub device_connections: bool,
    pub device_documents: bool,
    pub force_delete: bool,
    pub force_end: bool,
    pub board_recovery: bool,
    pub power_off_on_release: bool,
}

#[cfg(any(feature = "server", feature = "client"))]
impl From<Deployment> for Capabilities {
    fn from(mode: Deployment) -> Self {
        let local = matches!(mode, Deployment::Local);
        Self {
            mode,
            trusted_permissions: if local {
                vec![
                    "console.access",
                    "devices.read",
                    "devices.manage",
                    "devices.power",
                    "dtbs.read",
                    "dtbs.manage",
                    "sessions.read",
                    "sessions.manage",
                    "runtime.read",
                    "runtime.manage",
                ]
            } else {
                Vec::new()
            },
            http_boot_requires_connection: false,
            rentals: false,
            jobs: true,
            session_history: true,
            runtime_settings: true,
            tftp_management: !local,
            host_qemu: local,
            site: !local,
            device_connections: !local,
            device_documents: !local,
            force_delete: !local,
            force_end: !local,
            board_recovery: !local,
            power_off_on_release: !local,
        }
    }
}

#[cfg(any(feature = "server", feature = "client"))]
impl Deployment {
    pub fn capabilities(self) -> serde_json::Value {
        serde_json::json!(Capabilities::from(self))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SessionPolicy {
    pub deployment: Deployment,
    pub heartbeat_ttl: Duration,
    pub startup: PowerPolicy,
    pub release: PowerPolicy,
}

impl SessionPolicy {
    pub fn is_local(self) -> bool {
        matches!(self.deployment, Deployment::Local)
    }

    pub const LAB: Self = Self {
        deployment: Deployment::Lab,
        heartbeat_ttl: Duration::seconds(10),
        startup: PowerPolicy::PowerOff,
        release: PowerPolicy::PowerOff,
    };

    pub const fn local(heartbeat_ttl: Duration) -> Self {
        Self {
            deployment: Deployment::Local,
            heartbeat_ttl,
            startup: PowerPolicy::Preserve,
            release: PowerPolicy::Preserve,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(any(feature = "server", feature = "client"))]
    #[test]
    fn studio_grants_cover_local_routes_only() {
        let caps = Deployment::Local.capabilities();
        let grants = caps["trusted_permissions"].as_array().unwrap();
        assert!(grants.iter().any(|code| code == "devices.manage"));
        assert!(grants.iter().any(|code| code == "runtime.manage"));
        assert_eq!(caps["tftp_management"], false);
        for code in [
            "server.manage",
            "server.read",
            "security.read",
            "system.admin",
            "ota.manage",
            "site.manage",
            "rentals.manage",
            "audits.read",
        ] {
            assert!(!grants.iter().any(|grant| grant == code));
        }
    }

    #[test]
    fn local_preserves_power_and_uses_the_supplied_lease() {
        let policy = SessionPolicy::local(Duration::minutes(2));
        assert_eq!(policy.heartbeat_ttl, Duration::minutes(2));
        assert_eq!(policy.startup, PowerPolicy::Preserve);
        assert_eq!(policy.release, PowerPolicy::Preserve);
        assert_eq!(SessionPolicy::LAB.release, PowerPolicy::PowerOff);
        assert_eq!(SessionPolicy::LAB.startup, PowerPolicy::PowerOff);
    }
}
