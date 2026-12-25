//! Shared U-Boot commands. The caller owns the image, session and fallback policy.
use std::{net::Ipv4Addr, time::Duration};

use anyhow::Context;
use uboot_shell::{NetworkProtocol, UbootShell};

use super::{Plan, bootm_command, quote_uboot_bootargs};
use crate::UbootNetworkMode;

/// Device-side TFTP settings resolved by the local or managed service.
pub struct NetworkBoot<'a> {
    pub mode: UbootNetworkMode,
    pub server: Ipv4Addr,
    pub board_ip: Option<&'a str>,
    pub netmask: Option<&'a str>,
    pub gateway_ip: Option<&'a str>,
}

impl<'a> NetworkBoot<'a> {
    pub(super) fn from_plan(plan: &'a Plan) -> anyhow::Result<Option<Self>> {
        let Some(server) = plan.server_ip.as_deref() else {
            return Ok(None);
        };
        Ok(Some(Self {
            mode: if plan.static_ip {
                UbootNetworkMode::StaticIp
            } else {
                UbootNetworkMode::Dhcp
            },
            server: server.parse().context("invalid TFTP server IPv4 address")?,
            board_ip: plan.board_ip.as_deref().filter(|_| plan.static_ip),
            netmask: plan.netmask.as_deref(),
            gateway_ip: plan.gateway_ip.as_deref(),
        }))
    }

    /// False means the shell is synchronized and a serial fallback is possible.
    pub async fn download(
        &self,
        shell: &mut UbootShell,
        file: &str,
        size: u64,
        timeout: Duration,
        observe: impl FnMut(&str) -> std::io::Result<()>,
    ) -> anyhow::Result<bool> {
        let protocol = match self.mode {
            UbootNetworkMode::StaticIp => {
                let ip = self.board_ip.context("missing static board IP")?;
                shell.set_env("ipaddr", ip).await?;
                NetworkProtocol::Tftp
            }
            UbootNetworkMode::Dhcp => {
                shell.set_env("autoload", "yes").await?;
                NetworkProtocol::Dhcp {
                    server: self.server,
                }
            }
        };
        for (key, value) in [("netmask", self.netmask), ("gatewayip", self.gateway_ip)] {
            if let Some(value) = value {
                shell.set_env(key, value).await?;
            }
        }
        shell.set_env("serverip", self.server.to_string()).await?;
        shell.set_env("bootfile", file).await?;
        Ok(shell
            .download(protocol, file, size, timeout, observe)
            .await?)
    }
}

/// Issue the final boot command only after the caller has verified the FIT.
pub async fn boot_fit(
    shell: &mut UbootShell,
    address: Option<u64>,
    cmdline: Option<&str>,
) -> anyhow::Result<()> {
    if let Some(args) = cmdline {
        shell
            .set_env("bootargs", quote_uboot_bootargs(args)?)
            .await?;
    }
    shell.cmd_without_reply(&bootm_command(address)).await?;
    Ok(())
}
