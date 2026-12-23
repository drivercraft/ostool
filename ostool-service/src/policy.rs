//! Deployment choices. The hardware layer never selects a deployment.
use chrono::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerPolicy {
    Preserve,
    PowerOff,
}

#[derive(Debug, Clone, Copy)]
pub enum Deployment {
    Local,
    Lab,
}

#[cfg(any(feature = "server", feature = "client"))]
impl Deployment {
    /// Feature availability is independent of the caller's grants.
    pub fn capabilities(self) -> serde_json::Value {
        let local = matches!(self, Self::Local);
        serde_json::json!({
            "mode":if local {"local"} else {"lab"},
            "trusted_permissions": if local { &[
                "console.access", "dashboard.read", "devices.read", "devices.manage", "devices.power",
                "dtbs.read", "dtbs.manage", "sessions.read", "sessions.manage", "ota.read", "ota.manage",
                "server.read", "server.manage",
            ][..] } else { &[] },
            "http_boot_requires_connection":false,
            "rentals":false,
            "jobs":true,
            "host_qemu":local,
            "site": !local,
            "device_connections": !local,
            "device_documents": !local,
            "force_delete": !local,
            "force_end": !local,
            "board_recovery": !local,
            "power_off_on_release": !local,
        })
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
