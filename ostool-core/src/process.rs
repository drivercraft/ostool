use anyhow::{Context, bail};
use tokio::process::Command;

pub async fn run_shell_command(command: &str) -> anyhow::Result<()> {
    run_power_hook(command, None).await
}

pub async fn run_power_hook(
    command: &str,
    context: Option<(&std::path::Path, &std::path::Path, Option<&std::path::Path>)>,
) -> anyhow::Result<()> {
    if command.trim().is_empty() {
        return Ok(());
    }

    let mut process = if cfg!(target_os = "windows") {
        let mut process = Command::new("powershell");
        process.arg("-Command").arg(command);
        process
    } else {
        let mut process = Command::new("sh");
        process.arg("-c").arg(command);
        process
    };

    if let Some((cwd, workspace, elf)) = context {
        process.current_dir(cwd).env("WORKSPACE_FOLDER", workspace);
        if let Some(elf) = elf {
            process.env("KERNEL_ELF", elf);
        }
    }
    #[cfg(unix)]
    process.process_group(0);
    let mut child = process
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .spawn()
        .context("start power command")?;
    #[cfg(windows)]
    let group = crate::qemu::windows_group::Group::attach(&child)?;
    #[cfg(target_os = "linux")]
    let pid = child.id().context("missing power command pid")?;
    let result = tokio::time::timeout(std::time::Duration::from_secs(60), child.wait()).await;
    #[cfg(target_os = "linux")]
    {
        use nix::{
            sys::signal::{Signal, killpg},
            unistd::Pid,
        };
        if let Err(e) = killpg(Pid::from_raw(pid as i32), Signal::SIGKILL)
            && e != nix::errno::Errno::ESRCH
        {
            return Err(e.into());
        }
    }
    #[cfg(windows)]
    group.terminate()?;
    match result {
        Ok(status) => {
            let status = status?;
            anyhow::ensure!(
                status.success(),
                "power command exited with status {status}"
            );
            Ok(())
        }
        Err(_) => {
            #[cfg(not(any(windows, target_os = "linux")))]
            child.start_kill()?;
            child.wait().await.context("reap timed out power command")?;
            bail!("power command timed out after 60 seconds")
        }
    }
}

pub async fn run_program_command(program: &str, args: &[&str]) -> anyhow::Result<()> {
    let status = Command::new(program)
        .args(args)
        .status()
        .await
        .with_context(|| {
            if args.is_empty() {
                format!("failed to start command `{program}`")
            } else {
                format!("failed to start command `{} {}`", program, args.join(" "))
            }
        })?;

    if status.success() {
        Ok(())
    } else if args.is_empty() {
        bail!("command `{program}` exited with status {status}");
    } else {
        bail!(
            "command `{} {}` exited with status {status}",
            program,
            args.join(" ")
        );
    }
}
