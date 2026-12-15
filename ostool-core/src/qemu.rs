//! Managed local QEMU. The caller supplies a prepared image and QEMU options,
//! never a shell command or executable path.
use crate::{resource::ResourceId, scheduler::Resources};
use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    process::{ExitStatus, Stdio},
    time::Duration,
};
use tokio::process::{Child, Command};

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QemuSpec {
    pub arch: String,
    pub cwd: PathBuf,
    pub workspace: PathBuf,
    pub args: Vec<String>,
    #[serde(default)]
    pub shell_check_steps: Vec<crate::shell_check::ShellCheckStep>,
    #[serde(default)]
    pub fail_regex: Vec<String>,
    pub timeout_secs: Option<u64>,
}

impl QemuSpec {
    pub fn resources(&self, id: &str) -> anyhow::Result<Resources> {
        ensure!(
            !self.arch.is_empty()
                && self
                    .arch
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_'),
            "invalid QEMU architecture"
        );
        ensure!(
            self.cwd.is_absolute() && self.cwd.is_dir(),
            "invalid QEMU working directory"
        );
        let mut keys = Resources::from([ResourceId::Qemu(id.into())]);
        for arg in &self.args {
            ensure!(
                !matches!(arg.as_str(), "-daemonize" | "--daemonize"),
                "managed QEMU cannot daemonize"
            );
            if arg == "-s" {
                keys.insert(ResourceId::Network("tcp:1234".into()));
            }
            for part in arg.split(',') {
                if let Some(addr) = part.strip_prefix("tcp:").or_else(|| {
                    part.strip_prefix("hostfwd=tcp:")
                        .and_then(|s| s.split_once('-').map(|(a, _)| a))
                }) && let Some(port) =
                    addr.rsplit(':').next().and_then(|v| v.parse::<u16>().ok())
                    && port != 0
                {
                    keys.insert(ResourceId::Network(format!("tcp:{port}")));
                }
            }
        }
        Ok(keys)
    }
    pub fn spawn(&self) -> anyhow::Result<ManagedQemu> {
        self.resources("validate")?;
        let executable = format!("qemu-system-{}", self.arch);
        #[cfg(windows)]
        let executable = {
            let fallback = PathBuf::from(r"C:\msys64\ucrt64\bin").join(format!("{executable}.exe"));
            if fallback.is_file() {
                fallback
            } else {
                PathBuf::from(executable)
            }
        };
        let mut cmd = Command::new(executable);
        cmd.args(&self.args)
            .current_dir(&self.cwd)
            .env("WORKSPACE_FOLDER", &self.workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);
        #[cfg(target_os = "linux")]
        {
            let service = std::process::id() as i32;
            // SAFETY: the child performs only async-signal-safe syscalls before exec.
            unsafe {
                cmd.pre_exec(move || {
                    use nix::libc;
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::getppid() != service {
                        return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
                    }
                    Ok(())
                });
            }
        }
        let child = cmd.spawn().context("start QEMU")?;
        #[cfg(windows)]
        let group = windows_group::Group::attach(&child)?;
        Ok(ManagedQemu {
            child,
            #[cfg(windows)]
            group,
        })
    }
}

pub struct ManagedQemu {
    pub child: Child,
    #[cfg(windows)]
    group: windows_group::Group,
}
impl ManagedQemu {
    pub async fn reap(&mut self, stop: bool) -> anyhow::Result<ExitStatus> {
        if stop && let Some(_id) = self.child.id() {
            #[cfg(target_os = "linux")]
            {
                use nix::{
                    sys::signal::{Signal, killpg},
                    unistd::Pid,
                };
                if let Err(error) = killpg(Pid::from_raw(_id as i32), Signal::SIGKILL)
                    && error != nix::errno::Errno::ESRCH
                {
                    return Err(error.into());
                }
            }
            #[cfg(windows)]
            self.group.terminate()?;
            #[cfg(not(any(windows, target_os = "linux")))]
            self.child.start_kill()?;
        }
        Ok(
            tokio::time::timeout(Duration::from_secs(5), self.child.wait())
                .await
                .context("QEMU did not exit")??,
        )
    }
}

#[cfg(windows)]
pub(crate) mod windows_group {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::*;
    pub(crate) struct Group(OwnedHandle);
    impl Group {
        pub fn attach(child: &tokio::process::Child) -> std::io::Result<Self> {
            // SAFETY: the new handle is immediately owned and both handles stay
            // live through assignment. The kernel copies the limits structure.
            unsafe {
                let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if raw.is_null() {
                    return Err(std::io::Error::last_os_error());
                }
                let handle = OwnedHandle::from_raw_handle(raw);
                let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if SetInformationJobObject(
                    raw,
                    JobObjectExtendedLimitInformation,
                    &limits as *const _ as *const std::ffi::c_void,
                    std::mem::size_of_val(&limits) as u32,
                ) == 0
                    || AssignProcessToJobObject(
                        raw,
                        child
                            .raw_handle()
                            .ok_or_else(|| std::io::Error::other("missing QEMU handle"))?,
                    ) == 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(Self(handle))
            }
        }
        pub fn terminate(&self) -> std::io::Result<()> {
            // SAFETY: self owns this job for the duration of the call.
            if unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) } == 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        }
    }
}
