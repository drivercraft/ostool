//! OS notifications feed the management projection; no periodic list polling.
#[cfg(target_os = "linux")]
mod linux {
    use crate::{AppState, ServerConfig, TftpConfig, admin_events::AdminEvents};
    use anyhow::Context;
    use futures_util::StreamExt;
    use notify::Watcher;
    use std::{
        os::unix::fs::MetadataExt,
        path::{Path, PathBuf},
        time::Duration,
    };
    use tokio::{io::unix::AsyncFd, task::JoinHandle};

    pub struct Monitors {
        tasks: Vec<JoinHandle<()>>,
    }
    impl Drop for Monitors {
        fn drop(&mut self) {
            for task in &self.tasks {
                task.abort();
            }
        }
    }
    struct SerialWatcher {
        files: notify::RecommendedWatcher,
        changes: tokio::sync::mpsc::UnboundedReceiver<notify::Result<notify::Event>>,
        root: PathBuf,
        serial_dirs: [PathBuf; 3],
        serial_identities: [Option<(u64, u64)>; 3],
    }

    impl SerialWatcher {
        fn new(root: &Path) -> anyhow::Result<Self> {
            let (tx, changes) = tokio::sync::mpsc::unbounded_channel();
            let mut files = notify::RecommendedWatcher::new(
                move |event: notify::Result<notify::Event>| {
                    // Reading inventory can generate access notifications itself.
                    // Queue only changes that can affect device identities.
                    if event.as_ref().map_or(true, inventory_change) {
                        let _ = tx.send(event);
                    }
                },
                notify::Config::default().with_follow_symlinks(false),
            )?;
            // Never walk /dev/shm, /dev/pts or other unrelated subdirectories.
            files
                .watch(root, notify::RecursiveMode::NonRecursive)
                .with_context(|| {
                    format!("failed to watch serial device directory {}", root.display())
                })?;
            let serial = root.join("serial");
            let mut watcher = Self {
                files,
                changes,
                root: root.to_path_buf(),
                serial_dirs: [serial.clone(), serial.join("by-id"), serial.join("by-path")],
                serial_identities: [None; 3],
            };
            watcher.refresh_serial_dirs()?;
            Ok(watcher)
        }

        fn refresh_serial_dirs(&mut self) -> anyhow::Result<()> {
            for (path, watched) in self.serial_dirs.iter().zip(&mut self.serial_identities) {
                let identity = match std::fs::symlink_metadata(path) {
                    Ok(metadata) if metadata.is_dir() => Some((metadata.dev(), metadata.ino())),
                    // Optional directories may disappear; never follow directory links.
                    Ok(_) => None,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                    Err(error) => {
                        return Err(error).with_context(|| {
                            format!(
                                "failed to inspect serial identity directory {}",
                                path.display()
                            )
                        });
                    }
                };
                // Keep unchanged watches installed: rearming them can discard pending events.
                if *watched == identity {
                    continue;
                }
                if watched.take().is_some()
                    && let Err(error) = self.files.unwatch(path)
                    && !matches!(error.kind, notify::ErrorKind::WatchNotFound)
                {
                    log::warn!("failed to remove serial directory watch: {error}");
                }
                if identity.is_some() {
                    if let Err(error) = self.files.watch(path, notify::RecursiveMode::NonRecursive)
                    {
                        // Hot-unplug may remove a directory between metadata and watch.
                        if matches!(error.kind, notify::ErrorKind::PathNotFound)
                            || matches!(&error.kind, notify::ErrorKind::Io(error) if error.kind() == std::io::ErrorKind::NotFound)
                        {
                            continue;
                        }
                        return Err(error).with_context(|| {
                            format!(
                                "failed to watch serial identity directory {}",
                                path.display()
                            )
                        });
                    }
                    *watched = identity;
                }
            }
            Ok(())
        }

        async fn next(&mut self) -> Option<notify::Event> {
            while let Some(change) = self.changes.recv().await {
                match change {
                    Ok(event) => {
                        if event
                            .paths
                            .iter()
                            .any(|path| self.serial_dirs.contains(path))
                            && let Err(error) = self.refresh_serial_dirs()
                        {
                            log::warn!("serial directory watcher: {error:#}");
                        }
                        if event.paths.iter().any(|path| {
                            path.starts_with(&self.serial_dirs[0])
                                || (path.parent() == Some(self.root.as_path())
                                    && path.file_name().is_some_and(|name| {
                                        name.to_string_lossy().starts_with("tty")
                                    }))
                        }) {
                            return Some(event);
                        }
                    }
                    Err(error) => log::warn!("serial device watcher: {error}"),
                }
            }
            None
        }
    }

    fn inventory_change(event: &notify::Event) -> bool {
        matches!(
            event.kind,
            notify::EventKind::Create(_)
                | notify::EventKind::Remove(_)
                | notify::EventKind::Modify(
                    notify::event::ModifyKind::Name(_) | notify::event::ModifyKind::Metadata(_)
                )
        )
    }

    pub fn start(state: &AppState) -> anyhow::Result<Monitors> {
        let mut serial = SerialWatcher::new(Path::new("/dev"))?;
        let mut socket = netlink_sys::Socket::new(netlink_sys::protocols::NETLINK_ROUTE)?;
        // RTMGRP_LINK | RTMGRP_IPV4_IFADDR: inventory and IPv4 configuration.
        socket.bind(&netlink_sys::SocketAddr::new(0, 1 | 0x10))?;
        socket.set_non_blocking(true)?;
        let socket = AsyncFd::new(socket)?;
        let mut child = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::child())?;
        let events = state.admin_events.clone();
        let mut tasks = vec![tokio::spawn(async move {
            while serial.next().await.is_some() {
                events.invalidate(&["serial"]);
            }
        })];
        let events = state.admin_events.clone();
        tasks.push(tokio::spawn(async move {
            loop {
                let Ok(mut ready) = socket.readable().await else {
                    break;
                };
                let result = ready.try_io(|fd| fd.get_ref().recv(&mut Vec::<u8>::new(), 0));
                match result {
                    Ok(Ok(_)) => events.invalidate(&["network"]),
                    Ok(Err(e)) => {
                        log::warn!("network watcher: {e}");
                        break;
                    }
                    Err(_) => {}
                }
            }
        }));
        let events = state.admin_events.clone();
        tasks.push(tokio::spawn(async move {
            while child.recv().await.is_some() {
                events.invalidate(&["virtual"]);
            }
        }));
        let events = state.admin_events.clone();
        let config = state.config.clone();
        tasks.push(tokio::spawn(async move {
            loop {
                if let Err(error) = systemd(&events, &config).await {
                    log::warn!("systemd event connection unavailable: {error:#}");
                }
                // Connection retry, not status polling. Keep the last projection.
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        }));
        Ok(Monitors { tasks })
    }
    async fn systemd(
        events: &AdminEvents,
        config: &tokio::sync::RwLock<ServerConfig>,
    ) -> anyhow::Result<()> {
        let connection = zbus::Connection::system().await?;
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender("org.freedesktop.systemd1")?
            .interface("org.freedesktop.DBus.Properties")?
            .member("PropertiesChanged")?
            .build();
        let mut messages = zbus::MessageStream::for_match_rule(rule, &connection, Some(64)).await?;
        let manager = zbus::Proxy::new(
            &connection,
            "org.freedesktop.systemd1",
            "/org/freedesktop/systemd1",
            "org.freedesktop.systemd1.Manager",
        )
        .await?;
        manager.call::<_, _, ()>("Subscribe", &()).await?;
        loop {
            // The provider can change without restarting the server.
            if matches!(config.read().await.tftp, TftpConfig::SystemTftpdHpa(_)) {
                events.invalidate(&["tftp_status"]);
            }
            let Some(message) = messages.next().await else {
                break;
            };
            message.context("systemd event stream")?;
        }
        Ok(())
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        use std::{
            fs,
            os::unix::fs::{PermissionsExt, symlink},
        };

        async fn event_for(watcher: &mut SerialWatcher, path: &Path) {
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let event = watcher.next().await.expect("serial watcher stopped");
                    if event.paths.iter().any(|changed| changed == path) {
                        break;
                    }
                }
            })
            .await
            .unwrap_or_else(|error| {
                panic!(
                    "serial change for {} was not observed: {error}",
                    path.display()
                )
            });
        }

        async fn raw_event_for(watcher: &mut SerialWatcher, path: &Path, excluded: &[PathBuf]) {
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let event = watcher.changes.recv().await.unwrap().unwrap();
                    assert!(
                        !event
                            .paths
                            .iter()
                            .any(|changed| excluded.iter().any(|path| changed.starts_with(path))),
                        "observed unrelated directory: {event:?}"
                    );
                    if event.paths.iter().any(|changed| changed == path) {
                        break;
                    }
                }
            })
            .await
            .unwrap();
        }

        #[tokio::test]
        async fn unrelated_private_directories_and_directory_links_are_not_traversed() {
            let root = tempfile::tempdir().unwrap();
            let outside = tempfile::tempdir().unwrap();
            symlink(outside.path(), root.path().join("fd")).unwrap();
            let cache = root.path().join("shm/unrelated-cache");
            fs::create_dir_all(&cache).unwrap();
            fs::set_permissions(&cache, fs::Permissions::from_mode(0o000)).unwrap();
            let result = SerialWatcher::new(root.path());
            // Restore fixture permissions even when initialization regresses.
            fs::set_permissions(&cache, fs::Permissions::from_mode(0o700)).unwrap();
            let mut watcher = result.unwrap();
            let unrelated = root.path().join("shm/unrelated");
            fs::create_dir(&unrelated).unwrap();
            fs::create_dir(outside.path().join("unrelated")).unwrap();
            let tty = root.path().join("ttyUSB0");
            fs::write(&tty, []).unwrap();
            // Inspect raw events too, so this also catches traversal when tests
            // run as root and Unix permission checks would not reject it.
            raw_event_for(
                &mut watcher,
                &tty,
                &[unrelated, outside.path().to_path_buf()],
            )
            .await;
            fs::remove_file(&tty).unwrap();
            event_for(&mut watcher, &tty).await;
        }

        #[tokio::test]
        async fn existing_udev_aliases_report_creation_rename_and_removal() {
            let root = tempfile::tempdir().unwrap();
            for directory in ["serial/by-id", "serial/by-path"] {
                fs::create_dir_all(root.path().join(directory)).unwrap();
            }
            let mut watcher = SerialWatcher::new(root.path()).unwrap();
            for directory in ["serial/by-id", "serial/by-path"] {
                let alias = root.path().join(directory).join("adapter");
                symlink(root.path().join("ttyUSB0"), &alias).unwrap();
                event_for(&mut watcher, &alias).await;
                let renamed = alias.with_file_name("renamed");
                fs::rename(&alias, &renamed).unwrap();
                event_for(&mut watcher, &renamed).await;
                fs::remove_file(&renamed).unwrap();
                event_for(&mut watcher, &renamed).await;
            }
        }

        #[tokio::test]
        async fn refreshing_unchanged_directories_preserves_pending_alias_changes() {
            let root = tempfile::tempdir().unwrap();
            let directory = root.path().join("serial/by-id");
            fs::create_dir_all(&directory).unwrap();
            let mut watcher = SerialWatcher::new(root.path()).unwrap();
            for index in 0..32 {
                let alias = directory.join(format!("adapter-{index}"));
                symlink(root.path().join("ttyUSB0"), &alias).unwrap();
                watcher.refresh_serial_dirs().unwrap();
                event_for(&mut watcher, &alias).await;
            }
        }

        #[tokio::test]
        async fn lazily_created_and_replaced_udev_directories_remain_watched() {
            let root = tempfile::tempdir().unwrap();
            let mut watcher = SerialWatcher::new(root.path()).unwrap();
            let serial = root.path().join("serial");
            for _ in 0..2 {
                // Create the full hierarchy before consuming the parent event:
                // reconciliation must pick up children created in the same burst.
                fs::create_dir_all(serial.join("by-id")).unwrap();
                fs::create_dir_all(serial.join("by-path")).unwrap();
                event_for(&mut watcher, &serial).await;
                for directory in ["by-id", "by-path"] {
                    let alias = serial.join(directory).join("adapter");
                    symlink(root.path().join("ttyUSB0"), &alias).unwrap();
                    event_for(&mut watcher, &alias).await;
                }
                fs::remove_dir_all(&serial).unwrap();
                event_for(&mut watcher, &serial).await;
            }
        }

        #[tokio::test]
        async fn directory_links_inside_serial_are_not_followed() {
            let root = tempfile::tempdir().unwrap();
            let outside = tempfile::tempdir().unwrap();
            fs::create_dir(root.path().join("serial")).unwrap();
            symlink(outside.path(), root.path().join("serial/by-id")).unwrap();
            let mut watcher = SerialWatcher::new(root.path()).unwrap();
            fs::create_dir(outside.path().join("unrelated")).unwrap();
            let tty = root.path().join("ttyUSB0");
            fs::write(&tty, []).unwrap();
            raw_event_for(
                &mut watcher,
                &tty,
                &[root.path().join("serial/by-id/unrelated")],
            )
            .await;
        }

        #[test]
        fn missing_device_root_is_still_an_initialization_error() {
            let root = tempfile::tempdir().unwrap();
            let error = SerialWatcher::new(&root.path().join("missing"))
                .err()
                .unwrap();
            assert!(
                error
                    .to_string()
                    .contains("failed to watch serial device directory")
            );
        }
    }
}
#[cfg(target_os = "linux")]
pub use linux::start;
