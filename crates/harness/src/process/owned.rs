use std::ops::{Deref, DerefMut};

use crate::process::{Child as ProcessChild, Command};

pub fn configure(command: &mut Command) {
    #[cfg(unix)]
    command.process_group(0);
    for key in INHERITED_SESSION_MARKERS {
        command.env_remove(key);
    }
    command.env("CLAUDE_CODE_ENTRYPOINT", "cielon");
}

const INHERITED_SESSION_MARKERS: [&str; 11] = [
    "CLAUDECODE",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_SSE_PORT",
    "CLAUDE_PID",
    "CLAUDE_EFFORT",
    "CLAUDE_AGENT_SDK_VERSION",
];

pub struct Child {
    inner: ProcessChild,
    #[cfg(unix)]
    group: Option<i32>,
    #[cfg(unix)]
    shutting_down: bool,
    pid: Option<u32>,
}

#[cfg(unix)]
fn group_gone(group: i32) -> bool {
    unsafe {
        libc::kill(group, 0) != 0
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }
}

impl Child {
    pub fn new(inner: ProcessChild) -> Self {
        let pid = inner.id();
        Self {
            #[cfg(unix)]
            group: pid.map(|id| -(id as i32)),
            #[cfg(unix)]
            shutting_down: false,
            pid,
            inner,
        }
    }

    pub async fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        let status = self.inner.wait().await?;
        #[cfg(unix)]
        if let Some(group) = self.group
            && group_gone(group)
        {
            self.group = None;
        }
        Ok(status)
    }

    pub fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        let status = self.inner.try_wait()?;
        #[cfg(unix)]
        if status.is_some()
            && let Some(group) = self.group
            && group_gone(group)
        {
            self.group = None;
        }
        Ok(status)
    }

    pub async fn shutdown(&mut self, grace: std::time::Duration) {
        self.shutdown_with(Vec::new(), grace).await;
    }

    pub(crate) async fn shutdown_with(
        &mut self,
        #[cfg_attr(not(unix), allow(unused_mut))] mut earlier: Vec<crate::process::Tracked>,
        grace: std::time::Duration,
    ) {
        #[cfg(unix)]
        let tree = {
            if self.inner.id().is_none()
                && let Some(group) = self.group
                && group_gone(group)
            {
                self.group = None;
            }
            if let (Some(_), Some(pid)) = (self.group, self.inner.id()) {
                for found in crate::process::descendants(pid).await {
                    if !earlier.contains(&found) {
                        earlier.push(found);
                    }
                }
            }
            earlier
        };
        #[cfg(not(unix))]
        let _ = earlier;
        #[cfg(unix)]
        if let Some(group) = self.group {
            self.shutting_down = true;
            crate::send_signal(&group, crate::Signal::Term);
            let deadline = tokio::time::Instant::now() + grace;
            loop {
                let _ = self.inner.try_wait();
                if unsafe { libc::kill(group, 0) } != 0 {
                    self.group = None;
                    self.shutting_down = false;
                    break;
                }
                if tokio::time::Instant::now() >= deadline {
                    crate::send_signal(&group, crate::Signal::Kill);
                    self.group = None;
                    self.shutting_down = false;
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }
        crate::shutdown_child(&mut self.inner, grace).await;
        #[cfg(unix)]
        if self.inner.id().is_none()
            && self.group.is_none_or(group_gone)
        {
            self.group = None;
            self.shutting_down = false;
        }
        #[cfg(unix)]
        crate::process::terminate_tree(&tree, grace).await;
    }

    pub(crate) fn request_group_shutdown(&self) {
        #[cfg(unix)]
        if let Some(group) = self.group
            && (self.inner.id().is_some() || !group_gone(group))
        {
            crate::send_signal(&group, crate::Signal::Term);
        }
    }

    pub(crate) fn terminate_group(&mut self) {
        #[cfg(unix)]
        if let Some(group) = self.group.take() {
            self.shutting_down = false;
            if self.inner.id().is_some() || !group_gone(group) {
                crate::send_signal(&group, crate::Signal::Kill);
            }
        }
    }
}

impl Deref for Child {
    type Target = ProcessChild;
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl DerefMut for Child {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        self.terminate_group();
        if let Some(pid) = self.pid {
            crate::process::registry::forget(pid);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn acp_environment_removes_nested_claude_markers() {
        let mut command = Command::new("unused");
        configure(&mut command);
        let removed: Vec<_> = command
            .as_std()
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .map(|(key, _)| key.to_str().unwrap())
            .collect();
        assert_eq!(
            removed,
            vec![
                "CLAUDECODE",
                "CLAUDE_AGENT_SDK_VERSION",
                "CLAUDE_CODE_CHILD_SESSION",
                "CLAUDE_CODE_EXECPATH",
                "CLAUDE_CODE_MESSAGING_SOCKET",
                "CLAUDE_CODE_MESSAGING_TOKEN",
                "CLAUDE_CODE_SESSION_ATTENDED",
                "CLAUDE_CODE_SESSION_ID",
                "CLAUDE_CODE_SSE_PORT",
                "CLAUDE_EFFORT",
                "CLAUDE_PID",
            ]
        );
        assert_eq!(
            command
                .as_std()
                .get_envs()
                .find(|(key, _)| *key == "CLAUDE_CODE_ENTRYPOINT")
                .and_then(|(_, value)| value),
            Some(std::ffi::OsStr::new("cielon"))
        );
        for kept in [
            "CLAUDE_CONFIG_DIR",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "CLAUDE_CODE_GIT_BASH_PATH",
            "ANTHROPIC_API_KEY",
        ] {
            assert!(!removed.contains(&kept), "{kept}");
        }
    }

    #[tokio::test]
    async fn shutdown_ends_an_earlier_snapshot_after_the_agent_exited() {
        use std::os::unix::process::CommandExt as _;
        let mut orphan = std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        let orphan_pid = orphan.id() as i32;
        let mut command = Command::new("true");
        configure(&mut command);
        let mut child = Child::new(command.spawn().unwrap());
        child.wait().await.unwrap();
        child
            .shutdown_with(
                vec![crate::process::Tracked::now(orphan_pid)],
                std::time::Duration::from_secs(2),
            )
            .await;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while orphan.try_wait().unwrap().is_none() {
            assert!(std::time::Instant::now() < deadline, "orphan survived");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[tokio::test]
    async fn cancelling_shutdown_during_grace_still_kills_group_on_drop() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "trap '' TERM; sleep 30"]);
        configure(&mut command);
        let mut child = Child::new(command.spawn().unwrap());
        let pid = child.id().unwrap() as i32;
        let group = -pid;
        // Let the shell install its SIGTERM trap.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        // Start shutdown with a long grace, then cancel it mid-sleep!
        let _ = tokio::time::timeout(
            std::time::Duration::from_millis(80),
            child.shutdown(std::time::Duration::from_secs(30)),
        )
        .await;
        assert!(
            child.group.is_some(),
            "group must stay armed across grace sleep cancellation"
        );
        drop(child);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while unsafe { libc::kill(group, 0) } == 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "process group survived Drop after cancelled shutdown_with"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[tokio::test]
    async fn wait_clears_group_once_child_is_reaped() {
        let mut command = Command::new("true");
        configure(&mut command);
        let mut child = Child::new(command.spawn().unwrap());
        assert!(child.group.is_some());
        child.wait().await.unwrap();
        assert!(child.group.is_none());
    }
}
