use std::path::{Path, PathBuf};
use std::process::Stdio;

use async_trait::async_trait;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::oneshot;

use crate::error::{HostError, HostResult};

/// Output returned by [`CommandRunner::run`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub status_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl CommandOutput {
    pub fn ok(stdout: impl Into<Vec<u8>>) -> Self {
        Self {
            status_code: 0,
            stdout: stdout.into(),
            stderr: Vec::new(),
        }
    }

    pub fn fail(status_code: i32, stderr: impl Into<Vec<u8>>) -> Self {
        Self {
            status_code,
            stdout: Vec::new(),
            stderr: stderr.into(),
        }
    }

    pub fn success(&self) -> bool {
        self.status_code == 0
    }

    pub fn stdout_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// OS seam for executing host management commands (`lvcreate`, `lvs`, `nft`, `ip`, etc.).
///
/// Production code injects [`RealCommandRunner`]; tests inject deterministic in-memory
/// state machines (`FakeLvmRunner`, `FakeNetRunner`).
#[async_trait]
pub trait CommandRunner: Send + Sync + std::fmt::Debug {
    async fn run(
        &self,
        bin: &str,
        args: &[String],
        stdin: Option<&[u8]>,
    ) -> Result<CommandOutput, std::io::Error>;
}

/// Default [`CommandRunner`] backed by `tokio::process::Command`.
#[derive(Debug, Default, Clone, Copy)]
pub struct RealCommandRunner;

#[async_trait]
impl CommandRunner for RealCommandRunner {
    async fn run(
        &self,
        bin: &str,
        args: &[String],
        stdin: Option<&[u8]>,
    ) -> Result<CommandOutput, std::io::Error> {
        let mut cmd = Command::new(bin);
        cmd.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());

        if let Some(input) = stdin {
            cmd.stdin(Stdio::piped());
            let mut child = cmd.spawn()?;
            if let Some(mut pipe) = child.stdin.take() {
                pipe.write_all(input).await?;
            }
            let output = child.wait_with_output().await?;
            Ok(CommandOutput {
                status_code: output.status.code().unwrap_or(-1),
                stdout: output.stdout,
                stderr: output.stderr,
            })
        } else {
            cmd.stdin(Stdio::null());
            let output = cmd.output().await?;
            Ok(CommandOutput {
                status_code: output.status.code().unwrap_or(-1),
                stdout: output.stdout,
                stderr: output.stderr,
            })
        }
    }
}

/// POSIX signals used by [`ProcessTable::signal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessSignal {
    Term,
    Kill,
}

/// Exit status observed when a spawned Firecracker process terminates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessExit {
    pub code: Option<i32>,
    pub signal: Option<i32>,
}

impl ProcessExit {
    pub fn is_clean(&self) -> bool {
        self.code == Some(0) && self.signal.is_none()
    }

    pub fn describe(&self) -> String {
        match (self.code, self.signal) {
            (Some(c), _) => format!("exit code {c}"),
            (None, Some(s)) => format!("signal {s}"),
            (None, None) => "unknown status".to_string(),
        }
    }
}

/// Parameters for spawning a Firecracker (or jailer-wrapped Firecracker) process.
#[derive(Debug, Clone)]
pub struct SpawnSpec {
    pub bin: PathBuf,
    pub args: Vec<String>,
    pub log_path: PathBuf,
    pub sandbox_id: String,
    pub socket_path: PathBuf,
}

/// Handle returned by [`ProcessTable::spawn`].
pub struct SpawnedProcess {
    pub pid: u32,
    /// Opaque process identity token persisted in SQLite alongside `pid`
    /// (on Linux: `/proc/<pid>/stat` starttime ticks; in fake process tables:
    /// a monotonic generation token) so PID reuse is reliably detected.
    pub identity: Option<String>,
    /// Resolves when the spawned process exits (used by the async reaper).
    pub exit_rx: oneshot::Receiver<ProcessExit>,
}

/// OS seam for spawning, inspecting, verifying identity of, and signaling
/// Firecracker processes without coupling to raw OS PIDs.
#[async_trait]
pub trait ProcessTable: Send + Sync {
    async fn spawn(&self, spec: SpawnSpec) -> HostResult<SpawnedProcess>;

    async fn is_alive(&self, pid: u32) -> bool;

    /// Returns `true` ONLY if `pid` is currently alive AND still belongs to the
    /// Firecracker/jailer process for `sandbox_id` (and matches `expected_identity`
    /// when supplied). Fails closed when identity cannot be verified so recycled
    /// PIDs can never kill unrelated host daemons.
    async fn is_same_process(
        &self,
        pid: u32,
        sandbox_id: &str,
        expected_identity: Option<&str>,
    ) -> bool;

    async fn signal(&self, pid: u32, sig: ProcessSignal) -> HostResult<()>;
}

/// Default [`ProcessTable`] backed by `tokio::process::Command`, Linux `/proc/<pid>`,
/// and POSIX `kill(2)`.
#[derive(Debug, Default, Clone, Copy)]
pub struct RealProcessTable;

#[async_trait]
impl ProcessTable for RealProcessTable {
    async fn spawn(&self, spec: SpawnSpec) -> HostResult<SpawnedProcess> {
        if let Some(parent) = spec.log_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| HostError::internal("fc_log_dir", e.to_string(), false))?;
        }
        let log_file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&spec.log_path)
            .map_err(|e| HostError::internal("fc_log", e.to_string(), false))?;
        let stderr_file = log_file
            .try_clone()
            .map_err(|e| HostError::internal("fc_log_clone", e.to_string(), false))?;

        let mut cmd = Command::new(&spec.bin);
        cmd.args(&spec.args)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log_file))
            .stderr(Stdio::from(stderr_file));

        let child = cmd.spawn().map_err(|e| {
            HostError::internal(
                "firecracker_spawn",
                format!("Failed spawning Firecracker ({}): {e}", spec.bin.display()),
                false,
            )
        })?;
        let pid = child.id().ok_or_else(|| {
            HostError::internal(
                "firecracker_pid",
                "Firecracker exited before reporting PID",
                true,
            )
        })?;

        let identity = read_proc_identity(pid);

        let (tx, exit_rx) = oneshot::channel();
        tokio::spawn(async move {
            let mut c = child;
            let status = c.wait().await;
            let exit = match status {
                Ok(st) => {
                    #[cfg(unix)]
                    let sig = {
                        use std::os::unix::process::ExitStatusExt;
                        st.signal()
                    };
                    #[cfg(not(unix))]
                    let sig = None;
                    ProcessExit {
                        code: st.code(),
                        signal: sig,
                    }
                }
                Err(_) => ProcessExit {
                    code: None,
                    signal: None,
                },
            };
            let _ = tx.send(exit);
        });

        Ok(SpawnedProcess {
            pid,
            identity,
            exit_rx,
        })
    }

    async fn is_alive(&self, pid: u32) -> bool {
        os_pid_alive(pid)
    }

    async fn is_same_process(
        &self,
        pid: u32,
        sandbox_id: &str,
        expected_identity: Option<&str>,
    ) -> bool {
        if !os_pid_alive(pid) {
            return false;
        }
        verify_linux_proc_identity(Path::new("/proc"), pid, sandbox_id, expected_identity)
    }

    async fn signal(&self, pid: u32, sig: ProcessSignal) -> HostResult<()> {
        #[cfg(unix)]
        {
            if pid <= 1 || pid > i32::MAX as u32 {
                return Err(HostError::internal(
                    "invalid_pid",
                    "Invalid signal target",
                    false,
                ));
            }
            let raw_sig = match sig {
                ProcessSignal::Term => libc::SIGTERM,
                ProcessSignal::Kill => libc::SIGKILL,
            };
            // SAFETY: caller already verified process identity before signaling.
            let rc = unsafe { libc::kill(pid as libc::pid_t, raw_sig) };
            if rc != 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::ESRCH) {
                    return Ok(());
                }
                return Err(HostError::internal(
                    "process_signal_failed",
                    format!("Failed sending {sig:?} to PID {pid}: {err}"),
                    false,
                ));
            }
            Ok(())
        }
        #[cfg(not(unix))]
        {
            let _ = (pid, sig);
            Ok(())
        }
    }
}

pub fn os_pid_alive(pid: u32) -> bool {
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    #[cfg(unix)]
    {
        // SAFETY: kill(pid, 0) checks process existence without delivering a signal.
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

fn read_proc_identity(pid: u32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_proc_stat_starttime(&stat).map(|ticks| ticks.to_string())
}

/// Parse field 22 (`starttime` in clock ticks since boot) from Linux `/proc/<pid>/stat`.
///
/// Correctly handles process `comm` names containing spaces or closing parentheses by
/// scanning from the *last* `)` in the line.
pub fn parse_proc_stat_starttime(stat: &str) -> Option<u64> {
    let rparen = stat.rfind(')')?;
    let after = stat.get(rparen + 1..)?.trim_start();
    // Fields after `comm`: index 0 is field 3 (`state`), so field 22 (`starttime`) is index 19.
    let field22 = after.split_whitespace().nth(19)?;
    field22.parse::<u64>().ok()
}

/// Verify NUL-delimited `/proc/<pid>/cmdline` belongs to a Firecracker or jailer
/// instance launched for `sandbox_id` (`--id <sandbox_id>`).
pub fn verify_proc_cmdline(cmdline: &[u8], sandbox_id: &str) -> bool {
    if cmdline.is_empty() || sandbox_id.is_empty() {
        return false;
    }
    let Ok(text) = std::str::from_utf8(cmdline) else {
        return false;
    };
    let mut args = text.split('\0');
    let name = Path::new(args.next().unwrap_or_default())
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if !matches!(name, "firecracker" | "jailer")
        && !name.starts_with("firecracker-v")
        && !name.starts_with("jailer-v")
    {
        return false;
    }
    while let Some(arg) = args.next() {
        if arg == "--id" {
            return args.next() == Some(sandbox_id);
        }
        if let Some(value) = arg.strip_prefix("--id=") {
            return value == sandbox_id;
        }
    }
    false
}

/// Verify `/proc/<pid>` identity against a configurable procfs root (testable on macOS & Linux).
pub fn verify_linux_proc_identity(
    proc_root: &Path,
    pid: u32,
    sandbox_id: &str,
    expected_identity: Option<&str>,
) -> bool {
    let pid_dir = proc_root.join(pid.to_string());
    let Ok(cmdline) = std::fs::read(pid_dir.join("cmdline")) else {
        return false;
    };
    if !verify_proc_cmdline(&cmdline, sandbox_id) {
        return false;
    }
    if let Some(expected) = expected_identity {
        let Ok(stat) = std::fs::read_to_string(pid_dir.join("stat")) else {
            return false;
        };
        let Some(actual_ticks) = parse_proc_stat_starttime(&stat) else {
            return false;
        };
        if actual_ticks.to_string() != expected {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn parses_proc_stat_starttime_even_with_tricky_comm() {
        // Field 2 `(comm)` contains spaces and `)`!
        // Fields 3..22: S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 987654321
        let stat = "4242 (fc ) worker) S 1 4242 4242 0 -1 4194304 10 0 0 0 1 2 0 0 20 0 4 0 987654321 10000 500";
        assert_eq!(parse_proc_stat_starttime(stat), Some(987_654_321));
        assert_eq!(parse_proc_stat_starttime("malformed"), None);
    }

    #[test]
    fn verifies_firecracker_and_rejects_unrelated_daemons() {
        let fc_cmd =
            b"/usr/local/bin/firecracker\0--id\0mvm-abc123\0--api-sock\0/run/mvm-abc123.sock\0";
        assert!(verify_proc_cmdline(fc_cmd, "mvm-abc123"));
        assert!(!verify_proc_cmdline(fc_cmd, "mvm-other"));

        let jailer_cmd =
            b"/usr/local/bin/jailer\0--id=mvm-abc123\0--exec-file\0/usr/local/bin/firecracker\0";
        assert!(verify_proc_cmdline(jailer_cmd, "mvm-abc123"));

        assert!(!verify_proc_cmdline(
            b"/usr/bin/not-firecracker\0--id\0mvm-abc123\0",
            "mvm-abc123"
        ));
        assert!(!verify_proc_cmdline(
            b"/usr/bin/firecracker\0--id\0\0mvm-abc123\0",
            "mvm-abc123"
        ));
        let sshd_cmd = b"/usr/sbin/sshd\0-D\0";
        assert!(!verify_proc_cmdline(sshd_cmd, "mvm-abc123"));

        // Even if an unrelated daemon happens to contain the sandbox ID in its args
        let fake_daemon = b"/usr/bin/journald\0--id\0mvm-abc123\0";
        assert!(!verify_proc_cmdline(fake_daemon, "mvm-abc123"));
    }

    #[test]
    fn verify_linux_proc_identity_detects_recycled_pid_by_cmdline_and_starttime() {
        let tmp = TempDir::new().unwrap();
        let pid_dir = tmp.path().join("12345");
        std::fs::create_dir_all(&pid_dir).unwrap();
        std::fs::write(
            pid_dir.join("cmdline"),
            b"/usr/local/bin/firecracker\0--id\0mvm-sandbox-1\0--api-sock\0/tmp/x.sock\0",
        )
        .unwrap();
        std::fs::write(
            pid_dir.join("stat"),
            "12345 (firecracker) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 20 0 2 0 555001 1 1",
        )
        .unwrap();

        // Matching cmdline + starttime passes.
        assert!(verify_linux_proc_identity(
            tmp.path(),
            12345,
            "mvm-sandbox-1",
            Some("555001")
        ));
        // Recycled PID with different starttime fails closed.
        assert!(!verify_linux_proc_identity(
            tmp.path(),
            12345,
            "mvm-sandbox-1",
            Some("111000")
        ));
        // Wrong sandbox fails closed.
        assert!(!verify_linux_proc_identity(
            tmp.path(),
            12345,
            "mvm-sandbox-2",
            Some("555001")
        ));
        // Replaced by unrelated host daemon fails closed even without stored starttime.
        std::fs::write(pid_dir.join("cmdline"), b"/usr/sbin/sshd\0-D\0").unwrap();
        assert!(!verify_linux_proc_identity(
            tmp.path(),
            12345,
            "mvm-sandbox-1",
            None
        ));
    }
}
