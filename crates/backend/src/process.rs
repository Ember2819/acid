//! Run short-lived helpers without assuming a GNU timeout installation.
use smol::{
    future::{or, try_zip},
    io::{AsyncRead, AsyncReadExt},
    process::{Child, Command},
};
use std::{
    io,
    os::unix::process::CommandExt,
    process::{Output, Stdio},
    time::Duration,
};

// Killing a job also stops tools started by its CLI. The guard exists before
// the first await, including during startup and a stalled stdin write.
pub(crate) struct Process(pub Child);
impl Process {
    fn signal(&mut self, signal: i32) {
        if matches!(self.0.try_status(), Ok(None)) {
            let pid = self.0.id() as libc::pid_t;
            // SAFETY: spawn creates a private group with this live child as leader.
            if pid > 1 {
                unsafe { libc::kill(-pid, signal) };
            }
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.signal(libc::SIGKILL);
    }
}

async fn read(pipe: Option<impl AsyncRead + Unpin>, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    if let Some(pipe) = pipe {
        pipe.take(limit).read_to_end(&mut bytes).await?;
    }
    Ok(bytes)
}

/// Keep the original deadline even if a helper blocks writing to either pipe.
/// Hooks discard output. Machine discovery reads only bounded replies.
pub(crate) fn run(
    mut cmd: std::process::Command,
    seconds: u64,
    capture: bool,
) -> io::Result<Output> {
    cmd.process_group(0);
    let output = || {
        if capture {
            Stdio::piped()
        } else {
            Stdio::null()
        }
    };
    let mut child = Process(
        Command::from(cmd)
            .stdin(Stdio::null())
            .stdout(output())
            .stderr(output())
            .kill_on_drop(true)
            .spawn()?,
    );
    let stdout = read(child.0.stdout.take(), 8 << 20);
    let stderr = read(child.0.stderr.take(), 8192);
    smol::block_on(async {
        let done = async {
            let (stdout, stderr) = try_zip(stdout, stderr).await?;
            let status = child.0.status().await?;
            Ok(Output {
                status,
                stdout,
                stderr,
            })
        };
        let timeout = async {
            smol::Timer::after(Duration::from_secs(seconds)).await;
            None
        };
        if let Some(result) = or(async { Some(done.await) }, timeout).await {
            return result;
        }
        child.signal(libc::SIGTERM);
        let grace = if capture { 1 } else { 3 };
        or(
            async {
                let _ = child.0.status().await;
            },
            async {
                smol::Timer::after(Duration::from_secs(grace)).await;
            },
        )
        .await;
        Err(io::ErrorKind::TimedOut.into())
    })
}

#[test]
fn helper_output_and_deadlines_are_bounded() {
    let mut cmd = std::process::Command::new("/bin/sh");
    cmd.args(["-c", "printf response; printf diagnostic >&2"]);
    let result = run(cmd, 5, true).unwrap();
    assert!(result.status.success());
    assert_eq!(result.stdout, b"response");
    assert_eq!(result.stderr, b"diagnostic");

    let mut cmd = std::process::Command::new("/bin/sleep");
    cmd.arg("20");
    assert_eq!(
        run(cmd, 0, false).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
}
