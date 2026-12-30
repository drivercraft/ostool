use std::{
    io::ErrorKind,
    path::Path,
    process::Command,
    sync::{Arc, Mutex},
};

use anyhow::{Context, bail};
use async_trait::async_trait;
use tftpd::{Config, Server};

use crate::{
    config::{BuiltinTftpConfig, SystemTftpdHpaConfig, TftpConfig},
    tftp::{
        files::{
            TftpFileRef, get_session_file, list_session_files, put_session_file,
            remove_session_dir, remove_session_file,
        },
        status::{
            TftpStatus, clear_last_error, current_last_error, run_capture, set_last_error,
            system_service_state, udp_port_69_is_listening,
        },
    },
};

pub async fn check_storage_writable(root_dir: &Path) -> anyhow::Result<()> {
    let ostool_dir = root_dir.join("ostool");
    tokio::task::spawn_blocking(move || {
        // Existing directories can be read-only inside the systemd sandbox.
        // Probe both upload staging and session publication as the service user.
        for dir in [ostool_dir.join(".incoming"), ostool_dir.join("sessions")] {
            std::fs::create_dir_all(&dir)
                .with_context(|| format!("failed to create {}", dir.display()))?;
            tempfile::NamedTempFile::new_in(&dir)
                .and_then(|probe| probe.close())
                .with_context(|| {
                    format!("failed to create or remove a file in {}", dir.display())
                })?;
        }
        Ok(())
    })
    .await?
}

#[async_trait]
pub trait TftpManager: Send + Sync {
    async fn start_if_needed(&self) -> anyhow::Result<()>;
    async fn reconcile(&self) -> anyhow::Result<()>;
    async fn status(&self) -> anyhow::Result<TftpStatus>;
    async fn put_session_file(
        &self,
        session_id: &str,
        relative_path: &str,
        bytes: &[u8],
    ) -> anyhow::Result<TftpFileRef>;
    async fn get_session_file(
        &self,
        session_id: &str,
        relative_path: &str,
    ) -> anyhow::Result<Option<TftpFileRef>>;
    async fn list_session_files(&self, session_id: &str) -> anyhow::Result<Vec<TftpFileRef>>;
    async fn remove_session_file(
        &self,
        session_id: &str,
        relative_path: &str,
    ) -> anyhow::Result<()>;
    async fn remove_session_dir(&self, session_id: &str) -> anyhow::Result<()>;
    fn root_dir(&self) -> &Path;
    fn uses_external_tftpd(&self) -> bool {
        false
    }
}

pub fn build_tftp_manager(config: &TftpConfig) -> Arc<dyn TftpManager> {
    match config {
        TftpConfig::Builtin(cfg) => Arc::new(BuiltinTftpManager::new(cfg.clone())),
        TftpConfig::SystemTftpdHpa(cfg) => Arc::new(SystemTftpdHpaManager::new(cfg.clone())),
    }
}

pub struct BuiltinTftpManager {
    config: BuiltinTftpConfig,
    start_result: Mutex<Option<Result<(), String>>>,
}

impl BuiltinTftpManager {
    pub fn new(config: BuiltinTftpConfig) -> Self {
        Self {
            config,
            start_result: Mutex::new(None),
        }
    }
}

#[async_trait]
impl TftpManager for BuiltinTftpManager {
    async fn start_if_needed(&self) -> anyhow::Result<()> {
        if !self.config.enabled {
            return Ok(());
        }
        let mut start_result = self.start_result.lock().unwrap();
        if matches!(*start_result, Some(Ok(()))) {
            return Ok(());
        }

        let result = (|| -> anyhow::Result<()> {
            std::fs::create_dir_all(&self.config.root_dir)
                .with_context(|| format!("failed to create {}", self.config.root_dir.display()))?;

            let mut config = Config::default();
            config.directory = self.config.root_dir.clone();
            config.send_directory = config.directory.clone();
            config.receive_directory = config.directory.clone();
            config.read_only = true;
            config.port = self.config.bind_addr.port();
            config.ip_address = self.config.bind_addr.ip();

            let mut server = Server::new(&config).map_err(|error| {
                anyhow::anyhow!(
                    "failed to bind builtin TFTP at {}: {error}",
                    self.config.bind_addr
                )
            })?;
            // `Server::listen` has no stop API. An independent thread lets the
            // process exit without Tokio waiting for the blocking listener.
            std::thread::Builder::new()
                .name("builtin-tftp".to_string())
                .spawn(move || server.listen())
                .context("failed to spawn builtin TFTP server thread")?;
            Ok(())
        })();
        *start_result = Some(
            result
                .as_ref()
                .copied()
                .map_err(|error| format!("{error:#}")),
        );
        result
    }

    async fn reconcile(&self) -> anyhow::Result<()> {
        std::fs::create_dir_all(&self.config.root_dir)
            .with_context(|| format!("failed to create {}", self.config.root_dir.display()))?;
        self.start_if_needed().await
    }

    async fn status(&self) -> anyhow::Result<TftpStatus> {
        let storage_error = check_storage_writable(&self.config.root_dir).await.err();
        let start_result = self.start_result.lock().unwrap();
        Ok(TftpStatus {
            provider: "builtin".to_string(),
            enabled: self.config.enabled,
            healthy: matches!(*start_result, Some(Ok(()))),
            writable: storage_error.is_none(),
            resolved_server_ip: None,
            resolved_netmask: None,
            root_dir: self.config.root_dir.clone(),
            bind_addr_or_address: Some(self.config.bind_addr.to_string()),
            service_state: None,
            last_error: start_result
                .as_ref()
                .and_then(|result| result.as_ref().err())
                .cloned()
                .or_else(|| storage_error.map(|err| format!("{err:#}"))),
        })
    }

    async fn put_session_file(
        &self,
        session_id: &str,
        relative_path: &str,
        bytes: &[u8],
    ) -> anyhow::Result<TftpFileRef> {
        put_session_file(&self.config.root_dir, session_id, relative_path, bytes)
    }

    async fn get_session_file(
        &self,
        session_id: &str,
        relative_path: &str,
    ) -> anyhow::Result<Option<TftpFileRef>> {
        get_session_file(&self.config.root_dir, session_id, relative_path)
    }

    async fn list_session_files(&self, session_id: &str) -> anyhow::Result<Vec<TftpFileRef>> {
        list_session_files(&self.config.root_dir, session_id)
    }

    async fn remove_session_file(
        &self,
        session_id: &str,
        relative_path: &str,
    ) -> anyhow::Result<()> {
        remove_session_file(&self.config.root_dir, session_id, relative_path)
    }

    async fn remove_session_dir(&self, session_id: &str) -> anyhow::Result<()> {
        remove_session_dir(&self.config.root_dir, session_id)
    }

    fn root_dir(&self) -> &Path {
        &self.config.root_dir
    }
}

#[derive(Debug, thiserror::Error)]
#[error(
    "cannot write {path}: {source}; set `tftp.manage_config = false` and manage tftpd-hpa manually"
)]
pub struct TftpConfigWriteDenied {
    path: std::path::PathBuf,
    source: std::io::Error,
}

pub struct SystemTftpdHpaManager {
    config: SystemTftpdHpaConfig,
    last_error: Mutex<Option<String>>,
}

impl SystemTftpdHpaManager {
    pub fn new(config: SystemTftpdHpaConfig) -> Self {
        Self {
            config,
            last_error: Mutex::new(None),
        }
    }

    fn render_config(&self) -> String {
        let username = self.config.username.as_deref().unwrap_or("tftp");
        format!(
            "TFTP_USERNAME=\"{username}\"\nTFTP_DIRECTORY=\"{}\"\nTFTP_ADDRESS=\"{}\"\nTFTP_OPTIONS=\"{}\"\n",
            self.config.root_dir.display(),
            self.config.address,
            self.config.options
        )
    }

    fn write_config(&self) -> anyhow::Result<()> {
        let path = &self.config.config_path;
        let write = || {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, self.render_config())
        };
        match write() {
            Err(source)
                if matches!(
                    source.kind(),
                    ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem
                ) =>
            {
                Err(TftpConfigWriteDenied {
                    path: path.clone(),
                    source,
                }
                .into())
            }
            result => result.with_context(|| format!("failed to write {}", path.display())),
        }
    }

    fn ensure_binary_installed(&self) -> anyhow::Result<()> {
        run_capture("which", &["in.tftpd"]).with_context(|| {
            "tftpd-hpa binary `in.tftpd` not found; install `tftpd-hpa` first".to_string()
        })?;
        Ok(())
    }
}

#[async_trait]
impl TftpManager for SystemTftpdHpaManager {
    fn uses_external_tftpd(&self) -> bool {
        self.config.enabled
    }

    async fn start_if_needed(&self) -> anyhow::Result<()> {
        if self.config.root_dir.exists() {
            return Ok(());
        }

        if !self.config.manage_config {
            bail!(
                "TFTP root {} does not exist; create it manually, or enable `tftp.manage_config`",
                self.config.root_dir.display()
            );
        }

        std::fs::create_dir_all(&self.config.root_dir)
            .with_context(|| format!("failed to create {}", self.config.root_dir.display()))?;
        Ok(())
    }

    async fn reconcile(&self) -> anyhow::Result<()> {
        if !cfg!(target_os = "linux") {
            bail!("system_tftpd_hpa provider is only supported on Linux");
        }
        if !self.config.enabled {
            return Ok(());
        }

        self.ensure_binary_installed()?;
        self.start_if_needed().await?;

        if self.config.manage_config {
            self.write_config().inspect_err(|err| {
                set_last_error(&self.last_error, format!("{err:#}"));
            })?;
            let status = Command::new("systemctl")
                .arg("restart")
                .arg(&self.config.service_name)
                .status()
                .with_context(|| format!("failed to restart {}", self.config.service_name))?;
            if !status.success() {
                let message = format!(
                    "systemctl restart {} exited with status {status}; check `systemctl status {}` and `journalctl -xeu {}`. Current TFTP_DIRECTORY={}",
                    self.config.service_name,
                    self.config.service_name,
                    self.config.service_name,
                    self.config.root_dir.display()
                );
                set_last_error(&self.last_error, message.clone());
                bail!(message);
            }

            if !udp_port_69_is_listening()? {
                let message = format!("{} is not listening on UDP 69", self.config.service_name);
                set_last_error(&self.last_error, message.clone());
                bail!(message);
            }
        }

        clear_last_error(&self.last_error);
        Ok(())
    }

    async fn status(&self) -> anyhow::Result<TftpStatus> {
        let enabled = self.config.enabled;
        let name = self.config.service_name.clone();
        let probe = tokio::task::spawn_blocking(move || {
            let healthy = enabled && udp_port_69_is_listening().unwrap_or(false);
            (healthy, system_service_state(&name))
        });
        let storage_error = check_storage_writable(&self.config.root_dir).await.err();
        let (healthy, service_state) = probe.await?;
        Ok(TftpStatus {
            provider: "system_tftpd_hpa".to_string(),
            enabled: self.config.enabled,
            healthy,
            writable: storage_error.is_none(),
            resolved_server_ip: None,
            resolved_netmask: None,
            root_dir: self.config.root_dir.clone(),
            bind_addr_or_address: Some(self.config.address.clone()),
            service_state,
            last_error: current_last_error(&self.last_error)
                .or_else(|| storage_error.map(|err| format!("{err:#}"))),
        })
    }

    async fn put_session_file(
        &self,
        session_id: &str,
        relative_path: &str,
        bytes: &[u8],
    ) -> anyhow::Result<TftpFileRef> {
        put_session_file(&self.config.root_dir, session_id, relative_path, bytes)
    }

    async fn get_session_file(
        &self,
        session_id: &str,
        relative_path: &str,
    ) -> anyhow::Result<Option<TftpFileRef>> {
        get_session_file(&self.config.root_dir, session_id, relative_path)
    }

    async fn list_session_files(&self, session_id: &str) -> anyhow::Result<Vec<TftpFileRef>> {
        list_session_files(&self.config.root_dir, session_id)
    }

    async fn remove_session_file(
        &self,
        session_id: &str,
        relative_path: &str,
    ) -> anyhow::Result<()> {
        remove_session_file(&self.config.root_dir, session_id, relative_path)
    }

    async fn remove_session_dir(&self, session_id: &str) -> anyhow::Result<()> {
        remove_session_dir(&self.config.root_dir, session_id)
    }

    fn root_dir(&self) -> &Path {
        &self.config.root_dir
    }
}

/// The database is authoritative. Files are regenerated only for serial transfer.
pub struct DatabaseTftpManager {
    inner: Arc<dyn TftpManager>,
    files: crate::persistence::files::SessionFileStore,
}
impl DatabaseTftpManager {
    pub fn new(
        inner: Arc<dyn TftpManager>,
        files: crate::persistence::files::SessionFileStore,
    ) -> Self {
        // Only the manager's own store publishes files for another Unix user.
        #[cfg(unix)]
        let files = if inner.uses_external_tftpd() {
            files.with_external_reader()
        } else {
            files
        };
        Self { inner, files }
    }
}
#[async_trait]
impl TftpManager for DatabaseTftpManager {
    async fn start_if_needed(&self) -> anyhow::Result<()> {
        self.inner.start_if_needed().await
    }
    async fn reconcile(&self) -> anyhow::Result<()> {
        self.inner.reconcile().await
    }
    async fn status(&self) -> anyhow::Result<TftpStatus> {
        self.inner.status().await
    }
    fn root_dir(&self) -> &Path {
        self.inner.root_dir()
    }
    fn uses_external_tftpd(&self) -> bool {
        self.inner.uses_external_tftpd()
    }
    async fn put_session_file(
        &self,
        sid: &str,
        path: &str,
        bytes: &[u8],
    ) -> anyhow::Result<TftpFileRef> {
        let file = self.files.write_bytes(sid, path, bytes).await?;
        self.files.materialize(&file, self.root_dir()).await
    }
    async fn get_session_file(&self, sid: &str, path: &str) -> anyhow::Result<Option<TftpFileRef>> {
        match self.files.get(sid, path).await? {
            Some(file) => Ok(Some(self.files.materialize(&file, self.root_dir()).await?)),
            None => Ok(None),
        }
    }
    async fn list_session_files(&self, sid: &str) -> anyhow::Result<Vec<TftpFileRef>> {
        self.files
            .list(sid)
            .await?
            .iter()
            .map(|file| file.reference(self.root_dir()))
            .collect()
    }
    async fn remove_session_file(&self, sid: &str, path: &str) -> anyhow::Result<()> {
        self.files.delete(sid, path).await?;
        self.inner.remove_session_file(sid, path).await
    }
    async fn remove_session_dir(&self, sid: &str) -> anyhow::Result<()> {
        // Metadata is removed atomically with lease finalization.
        self.inner.remove_session_dir(sid).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::UdpSocket;

    #[cfg(unix)]
    #[tokio::test]
    async fn tftp_status_detects_read_only_storage_and_recovers_without_leaving_files() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let builtin =
            BuiltinTftpManager::new(BuiltinTftpConfig::default_with_root(root.path().into()));
        let external = SystemTftpdHpaManager::new(SystemTftpdHpaConfig {
            root_dir: root.path().into(),
            ..Default::default()
        });
        check_storage_writable(root.path()).await.unwrap();
        for path in ["ostool/.incoming", "ostool/sessions"] {
            let dir = root.path().join(path);
            let permissions = dir.metadata().unwrap().permissions();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
            // Privileged test runners may bypass the directory's mode bits.
            let can_bypass = tempfile::NamedTempFile::new_in(&dir).is_ok();
            for manager in [&builtin as &dyn TftpManager, &external] {
                let status = manager.status().await.unwrap();
                assert_eq!(status.writable, can_bypass);
                assert_eq!(status.last_error.is_none(), can_bypass);
            }
            std::fs::set_permissions(&dir, permissions).unwrap();
            for manager in [&builtin as &dyn TftpManager, &external] {
                let status = manager.status().await.unwrap();
                assert!(status.writable);
                assert!(status.last_error.is_none());
            }
            assert!(dir.read_dir().unwrap().next().is_none());
        }
    }

    #[cfg(unix)]
    #[test]
    fn tftp_managed_config_reports_denied_writes_without_restarting_a_service() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("tftpd-hpa");
        std::fs::write(&path, b"original").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
        if std::fs::OpenOptions::new().write(true).open(&path).is_ok() {
            return; // Privileged runners can override mode bits.
        }
        let manager = SystemTftpdHpaManager::new(SystemTftpdHpaConfig {
            config_path: path.clone(),
            ..Default::default()
        });
        assert!(
            manager
                .write_config()
                .unwrap_err()
                .is::<TftpConfigWriteDenied>()
        );
        assert_eq!(std::fs::read(path).unwrap(), b"original");
    }

    #[tokio::test]
    async fn builtin_reports_bind_failure_and_can_retry() {
        let occupied = UdpSocket::bind("127.0.0.1:0").unwrap();
        let root = tempfile::tempdir().unwrap();
        let manager = BuiltinTftpManager::new(BuiltinTftpConfig {
            enabled: true,
            root_dir: root.path().into(),
            bind_addr: occupied.local_addr().unwrap(),
        });

        assert!(manager.start_if_needed().await.is_err());
        let failed = manager.status().await.unwrap();
        assert!(!failed.healthy);
        assert!(failed.last_error.is_some());

        drop(occupied);
        manager.start_if_needed().await.unwrap();
        let started = manager.status().await.unwrap();
        assert!(started.healthy);
        assert!(started.last_error.is_none());
    }
}
