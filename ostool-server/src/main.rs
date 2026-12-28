use std::{path::PathBuf, time::Duration};

use anyhow::{Context, anyhow};
use clap::{Parser, Subcommand};
use log::info;
use ostool_server::{
    build_app_state, build_router,
    tftp::service::build_tftp_manager,
    virtual_lab::{VirtualLabAction, run_virtual_lab},
};
use tokio::{sync::watch, task::JoinSet};

#[derive(Parser, Debug)]
#[command(version, about = "ostool board server")]
struct Cli {
    /// Load deployment variables from this file (defaults to .env if present).
    #[arg(long)]
    env_file: Option<PathBuf>,
    /// Validate the sole environment configuration without starting listeners or storage.
    #[arg(long)]
    check_config: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Manage the isolated QEMU network namespace and TAP pool.
    VirtualLab {
        #[command(subcommand)]
        action: VirtualLabCommand,
    },
}

#[derive(Subcommand, Debug)]
enum VirtualLabCommand {
    Up,
    Status,
    Down,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    env_logger::init();

    let cli = Cli::parse();
    let config = ostool_server::environment::load(cli.env_file.as_deref())?;
    anyhow::ensure!(
        !config.edition.is_public() || config.auth.public_base_url.is_some(),
        "public edition requires OSTOOL_PUBLIC_BASE_URL"
    );
    if cli.check_config {
        config.validate()?;
        println!("配置检查通过");
        return Ok(());
    }
    if let Some(Command::VirtualLab { action }) = cli.command {
        let action = match action {
            VirtualLabCommand::Up => VirtualLabAction::Up,
            VirtualLabCommand::Status => VirtualLabAction::Status,
            VirtualLabCommand::Down => VirtualLabAction::Down,
        };
        return run_virtual_lab(&config.virtual_qemu, action).await;
    }
    let state = build_app_state(
        cli.env_file.unwrap_or_else(|| PathBuf::from(".env")),
        config,
        build_tftp_manager,
    )
    .await
    .context("failed to load saved settings (see docs/admin-ui.md for offline TFTP recovery)")?;
    let config = state.config.read().await.clone();
    let listen_addr = config.listen_addr;
    let listener = tokio::net::TcpListener::bind(listen_addr)
        .await
        .with_context(|| format!("failed to bind management listener at {listen_addr}"))?;
    let network_test_config = config.network_test.clone();
    // Shared device files are independent of the kernel HTTP Boot publication switch.
    let device_http_addr = config.http_boot.listen_addr;
    let device_http_listener = if let Some(addr) = device_http_addr {
        Some(
            tokio::net::TcpListener::bind(addr)
                .await
                .with_context(|| format!("failed to bind device HTTP listener at {addr}"))?,
        )
    } else {
        None
    };
    let network_test_listener = if network_test_config.enabled {
        let addr = network_test_config.listen_addr;
        anyhow::ensure!(
            addr.ip().is_loopback(),
            "network test API must use a loopback listener behind the HTTPS gateway"
        );
        Some(
            tokio::net::TcpListener::bind(addr)
                .await
                .with_context(|| format!("failed to bind network test listener at {addr}"))?,
        )
    } else {
        None
    };
    start_tftp(&state, &config.tftp).await.context(
        "failed to start saved TFTP configuration (see docs/admin-ui.md for offline TFTP recovery)",
    )?;
    ostool_server::uploads::cleanup_interrupted(&state).await?;
    state.monitor.start(state.clone());
    for (board_id, err) in state.power_off_all_boards_on_startup().await {
        log::warn!(
            "failed to power off board `{board_id}` during server startup; blocking allocation for this process: {err}"
        );
    }
    let discovery_task = ostool_server::loader::start_udp_discovery(state.clone()).await?;
    let device_task = ostool_server::device::start_authenticated_devices(state.clone());
    let gc_state = state.clone();
    state.monitor.register("session_gc", "会话租约清理", 1);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let start = std::time::Instant::now();
            gc_state.monitor.task_started("session_gc");
            let result = gc_state.cleanup_expired_sessions().await;
            gc_state
                .monitor
                .task_finished("session_gc", result.is_ok(), start.elapsed());
            if let Err(err) = result {
                log::warn!("failed to cleanup expired sessions: {err:#}");
            }
        }
    });

    #[cfg(target_os = "linux")]
    let _admin_monitors =
        ostool_server::admin_monitor::start(&state).context("failed to start admin OS monitors")?;
    start_audit_retention(&state).await;
    let app = build_router(state.clone());
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let mut servers = JoinSet::new();
    if let Some(device_listener) = device_http_listener {
        let device_app = ostool_server::device_network::router(state.clone());
        let device_shutdown = shutdown_tx.subscribe();
        servers.spawn(async move {
            axum::serve(device_listener, device_app)
                .with_graceful_shutdown(wait_for_shutdown(device_shutdown))
                .await
                .context("device HTTP listener failed")
        });
        info!(
            "ostoold device file API listening on {}",
            device_http_addr.unwrap()
        );
    }
    servers.spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .with_graceful_shutdown(wait_for_shutdown(shutdown_rx))
        .await
        .context("management listener failed")
    });
    info!("ostoold management API listening on {listen_addr}");
    if let Some(test_listener) = network_test_listener {
        let test_shutdown = shutdown_tx.subscribe();
        let test_addr = network_test_config.listen_addr;
        let mut test_app = ostool_server::network_test::build_router(network_test_config);
        test_app = test_app
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                ostool_server::api::auth::middleware,
            ))
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                ostool_server::security::web::gate,
            ))
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                ostool_server::security::web::transport,
            ));
        servers.spawn(async move {
            axum::serve(
                test_listener,
                test_app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .with_graceful_shutdown(wait_for_shutdown(test_shutdown))
            .await
            .context("network test listener failed")
        });
        info!("ostoold network test API listening on {test_addr}");
    }

    let mut serve_result: anyhow::Result<()> = tokio::select! {
        _ = shutdown_signal() => Ok(()),
        completed = servers.join_next() => match completed {
            Some(Ok(Ok(()))) => Err(anyhow!("server listener stopped unexpectedly")),
            Some(Ok(Err(error))) => Err(error),
            Some(Err(error)) => Err(error.into()),
            None => Err(anyhow!("no server listeners are running")),
        },
    };
    shutdown_tx.send_replace(true);
    state.shutdown().await;
    // axum's graceful shutdown waits for in-flight connections, but SSE and
    // WebSocket streams held by open admin consoles never complete on their
    // own. Bound the drain window; remaining streams are disconnected when
    // the process exits right after.
    let drain = async {
        while let Some(completed) = servers.join_next().await {
            let result = completed
                .context("server listener task failed")
                .and_then(|result| result);
            if let Err(error) = result {
                if serve_result.is_ok() {
                    serve_result = Err(error);
                } else {
                    log::warn!("server listener failed while shutting down: {error:#}");
                }
            }
        }
    };
    if tokio::time::timeout(std::time::Duration::from_secs(10), drain)
        .await
        .is_err()
    {
        log::warn!("graceful connection drain timed out after 10s; forcing exit");
    }
    device_task.abort();
    let _ = device_task.await;
    if let Some(task) = discovery_task {
        task.abort();
        let _ = task.await;
    }
    serve_result
}

async fn start_tftp(
    state: &ostool_server::AppState,
    config: &ostool_server::TftpConfig,
) -> anyhow::Result<()> {
    let manager = &state.tftp_manager;
    state.ensure_data_dirs().await.with_context(|| {
        format!(
            "failed to prepare storage at {}",
            manager.root_dir().display()
        )
    })?;
    ostool_server::tftp::service::check_storage_writable(manager.root_dir()).await?;
    if !config.enabled() {
        return Ok(());
    }
    if let ostool_server::TftpConfig::SystemTftpdHpa(system) = config {
        if system.manage_config && system.reconcile_on_start {
            return manager.reconcile().await;
        }
        log::warn!(
            "TFTP startup reconciliation is off. Verify the tftpd-hpa configuration and any old listeners manually."
        );
    }
    manager.start_if_needed().await
}

async fn start_audit_retention(state: &ostool_server::AppState) {
    ostool_server::audit::system_event(
        state,
        "system.started",
        "服务器启动",
        "system",
        None,
        true,
        serde_json::json!({"version":env!("CARGO_PKG_VERSION")}),
    )
    .await;
    state
        .monitor
        .register("audit_retention", "审计日志保留策略", 3600);
    let state = state.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            let Some(days) = state.config.read().await.audit.retention_days else {
                continue;
            };
            let start = std::time::Instant::now();
            state.monitor.task_started("audit_retention");
            let result = ostool_server::audit::run_retention(&state, days).await;
            state
                .monitor
                .task_finished("audit_retention", result.is_ok(), start.elapsed());
            if let Err(error) = result {
                log::warn!("audit retention failed: {}", error.message);
            }
        }
    });
}

async fn wait_for_shutdown(mut shutdown: watch::Receiver<bool>) {
    let _ = shutdown.wait_for(|requested| *requested).await;
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};

        let mut terminate = match signal(SignalKind::terminate()) {
            Ok(signal) => signal,
            Err(error) => {
                log::warn!("failed to install SIGTERM handler: {error}");
                let _ = tokio::signal::ctrl_c().await;
                return;
            }
        };
        tokio::select! {
            result = tokio::signal::ctrl_c() => {
                if let Err(error) = result {
                    log::warn!("failed to wait for Ctrl-C: {error}");
                }
            }
            _ = terminate.recv() => {}
        }
    }

    #[cfg(not(unix))]
    if let Err(error) = tokio::signal::ctrl_c().await {
        log::warn!("failed to wait for Ctrl-C: {error}");
    }
}
