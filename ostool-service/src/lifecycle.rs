//! Single-user process discovery. The locked file is never replaced. Connection
//! metadata is published only after the listener and runtime are ready.
#[cfg(feature = "server")]
use crate::{
    AppState, BuiltinTftpConfig, ServerConfig, TftpConfig, policy::SessionPolicy,
    tftp::service::build_tftp_manager,
};
use anyhow::{Context, ensure};
#[cfg(feature = "server")]
use axum::{
    Json,
    extract::{Request, State},
    http::StatusCode,
    middleware::{Next, from_fn_with_state},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use reqwest::header;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    path::PathBuf,
    process::Stdio,
    time::Duration,
};
use tokio::time::Instant;
use uuid::Uuid;
#[cfg(feature = "server")]
use {
    std::net::Ipv4Addr,
    tokio::{net::TcpListener, sync::watch},
};

const VERSION: u32 = 1;
#[derive(Clone, Serialize, Deserialize)]
pub struct Endpoint {
    port: u16,
    instance: Uuid,
    version: u32,
    pub(crate) token: String,
}

pub fn directory() -> anyhow::Result<PathBuf> {
    let path = if let Some(path) = std::env::var_os("OSTOOL_SERVICE_DIR") {
        PathBuf::from(path)
    } else {
        #[cfg(windows)]
        let root =
            PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is unset")?);
        #[cfg(not(windows))]
        let root = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
            .context("no user state directory")?;
        root.join("ostool/service")
    };
    ensure!(path.is_absolute(), "service directory must be absolute");
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&path)?;
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_dir(), "expected a private service directory");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            meta.mode() & 0o077 == 0 && meta.uid() == nix::unistd::geteuid().as_raw(),
            "service directory must be owned by the current user with mode 0700"
        );
    }
    Ok(path)
}

fn lock_file() -> anyhow::Result<File> {
    Ok(OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(directory()?.join("service.lock"))?)
}

impl Endpoint {
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
    pub fn authorization(&self) -> String {
        format!("Bearer {}", self.token)
    }
    pub fn client(&self) -> anyhow::Result<reqwest::Client> {
        let mut headers = header::HeaderMap::new();
        let mut auth = header::HeaderValue::from_str(&self.authorization())?;
        auth.set_sensitive(true);
        headers.insert(header::AUTHORIZATION, auth);
        Ok(reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .default_headers(headers)
            .build()?)
    }
    async fn verify(&self) -> anyhow::Result<()> {
        ensure!(
            self.version == VERSION,
            "local service protocol mismatch; stop the existing service after releasing active sessions"
        );
        let reply = self
            .client()?
            .get(format!("{}/api/v1/service", self.url()))
            .timeout(Duration::from_secs(2))
            .send()
            .await?
            .error_for_status()?
            .json::<Info>()
            .await?;
        ensure!(
            reply.instance == self.instance && reply.version == VERSION,
            "local service instance changed"
        );
        Ok(())
    }
    pub async fn stop(&self) -> anyhow::Result<()> {
        self.client()?
            .post(format!("{}/api/v1/service/stop", self.url()))
            .timeout(Duration::from_secs(3))
            .send()
            .await?
            .error_for_status()?;
        let deadline = Instant::now() + Duration::from_secs(30);
        let lock = lock_file()?;
        loop {
            if lock.try_lock().is_ok() {
                return Ok(());
            }
            ensure!(
                Instant::now() < deadline,
                "service still cleaning up active jobs"
            );
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Info {
    instance: Uuid,
    version: u32,
}

pub async fn connect(start: bool) -> anyhow::Result<Endpoint> {
    let root = directory()?;
    let lock = lock_file()?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut child = None;
    let mut last = None;
    loop {
        match lock.try_lock() {
            Ok(()) => {
                lock.unlock()?;
                if !start {
                    anyhow::bail!("local service is stopped")
                }
                if child.is_none() {
                    let exe = std::env::current_exe()?;
                    let name = format!("ostool{}", std::env::consts::EXE_SUFFIX);
                    let sibling = exe.with_file_name(&name);
                    let mut cmd = std::process::Command::new(if sibling.is_file() {
                        sibling
                    } else {
                        PathBuf::from(name)
                    });
                    cmd.args(["service", "run"])
                        .current_dir(&root)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null());
                    #[cfg(unix)]
                    {
                        use std::os::unix::process::CommandExt;
                        cmd.process_group(0);
                    }
                    #[cfg(windows)]
                    {
                        use std::os::windows::process::CommandExt;
                        cmd.creation_flags(0x08000000);
                    }
                    child = Some(cmd.spawn().context("start ostool service run")?);
                }
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                if let Ok(bytes) = fs::read(root.join("endpoint.json"))
                    && let Ok(endpoint) = serde_json::from_slice::<Endpoint>(&bytes)
                {
                    match endpoint.verify().await {
                        Ok(()) => return Ok(endpoint),
                        Err(e) => last = Some(e),
                    }
                }
            }
            Err(e) => return Err(e.into()),
        }
        if let Some(process) = child.as_mut()
            && let Some(status) = process.try_wait()?
            && !status.success()
        {
            last = Some(anyhow::anyhow!(
                "service exited {status}; use ostool service run for diagnostics"
            ));
        }
        if Instant::now() >= deadline {
            return Err(
                last.unwrap_or_else(|| anyhow::anyhow!("local service readiness timed out"))
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[cfg(feature = "server")]
async fn authorize(
    State((endpoint, studio)): State<(Endpoint, crate::studio::Studio)>,
    request: Request,
    next: Next,
) -> Response {
    let headers = request.headers();
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let origin = headers.get(header::ORIGIN);
    let native = origin.is_none() && auth == endpoint.authorization();
    let browser = origin.is_none_or(|o| o == endpoint.url().as_str())
        && headers
            .get(header::HOST)
            .is_some_and(|h| h == format!("127.0.0.1:{}", endpoint.port).as_str())
        && !request.uri().path().ends_with("/ws")
        && !request.uri().path().starts_with("/api/v1/service")
        && request.uri().path() != "/api/v1/studio"
        && studio.permitted(auth);
    if !native && !browser {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    next.run(request).await
}

#[cfg(feature = "server")]
pub async fn run() -> anyhow::Result<()> {
    let root = directory()?;
    let lock = lock_file()?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Ok(()),
        Err(e) => return Err(e.into()),
    }
    let metadata = root.join("endpoint.json");
    if metadata.exists() {
        fs::remove_file(&metadata)?;
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let endpoint = Endpoint {
        port: listener.local_addr()?.port(),
        instance: Uuid::new_v4(),
        version: VERSION,
        token: format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple()),
    };
    let mut config = ServerConfig {
        listen_addr: listener.local_addr()?,
        data_dir: root.clone(),
        board_dir: root.join("boards"),
        dtb_dir: root.join("dtbs"),
        ..Default::default()
    };
    config.http_boot.root_dir = root.join("http-boot");
    config.loader_network.enabled = false;
    config.network_test.enabled = false;
    config.virtual_qemu.enabled = false;
    config.tftp = TftpConfig::Builtin(BuiltinTftpConfig {
        enabled: false,
        ..BuiltinTftpConfig::default_with_root(root.join("tftp"))
    });
    let manager = build_tftp_manager(&config.tftp);
    let state = crate::state::build_with_policy(
        root.join("service.toml"),
        config,
        manager,
        SessionPolicy::local(chrono::Duration::seconds(30)),
    )
    .await?;
    crate::uploads::cleanup_interrupted(&state).await?;
    let (stop, mut stopped) = watch::channel(false);
    let info = Info {
        version: VERSION,
        instance: endpoint.instance,
    };
    let studio = crate::studio::Studio::default();
    let app = crate::build_router(state.clone())
        .merge({
            #[cfg(target_os = "linux")]
            {
                crate::interactive::routes(state.clone(), endpoint.instance)
            }
            #[cfg(not(target_os = "linux"))]
            {
                axum::Router::new()
            }
        })
        .merge(studio.protected())
        .route("/api/v1/service", get(move || async move { Json(info) }))
        .route(
            "/api/v1/service/stop",
            post(move || async move {
                stop.send_replace(true);
                StatusCode::ACCEPTED
            }),
        )
        .layer(from_fn_with_state(
            (endpoint.clone(), studio.clone()),
            authorize,
        ))
        .merge(studio.public());
    let temp = root.join(format!("{}.tmp", endpoint.instance));
    fs::write(&temp, serde_json::to_vec(&endpoint)?)?;
    fs::rename(temp, &metadata)?;
    let gc = tokio::spawn(expire_sessions(state.clone()));
    let result = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            tokio::select! {_=stopped.wait_for(|v|*v)=>{},_=tokio::signal::ctrl_c()=>{}}
            state.shutdown().await;
        })
        .await;
    gc.abort();
    fs::remove_file(metadata)?;
    result?;
    Ok(())
}

#[cfg(feature = "server")]
pub async fn expire_sessions(state: AppState) {
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if let Err(e) = state.cleanup_expired_sessions().await {
            log::warn!("session cleanup: {e:#}");
        }
    }
}
