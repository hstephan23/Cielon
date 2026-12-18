use tokio::process::Command;
use tracing::{debug, warn};

use crate::error::{HostError, HostResult};
use crate::model::SlotNetwork;

/// Manages per-microVM Linux TAP interfaces and `nftables` isolation rules:
/// - Outbound masquerade NAT via the host uplink interface (with IP forwarding).
/// - Strict drop on microVM-to-microVM lateral traffic (`172.24.0.0/16` -> `172.24.0.0/16`).
/// - Strict drop on forwarded traffic to GCP host metadata (`169.254.169.254`) so guests
///   can only ever talk to their own Firecracker MMDS, never the GCE host metadata server.
#[derive(Debug, Clone)]
pub struct NetworkManager {
    uplink_iface: String,
    enabled: bool,
}

impl NetworkManager {
    pub fn new(uplink_iface: String, enabled: bool) -> Self {
        Self {
            uplink_iface,
            enabled,
        }
    }

    pub async fn ensure_host_rules(&self) -> HostResult<()> {
        if !self.enabled {
            return Ok(());
        }
        run_cmd("sysctl", &["-w", "net.ipv4.ip_forward=1"]).await?;
        let ruleset = self.render_nftables_ruleset();
        let mut child = Command::new("nft")
            .arg("-f")
            .arg("-")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| {
                HostError::internal("nft_spawn", format!("Failed spawning nft: {e}"), false)
            })?;
        if let Some(mut stdin) = child.stdin.take() {
            use tokio::io::AsyncWriteExt;
            stdin.write_all(ruleset.as_bytes()).await.map_err(|e| {
                HostError::internal("nft_stdin", format!("Failed writing nft rules: {e}"), false)
            })?;
        }
        let output = child.wait_with_output().await.map_err(|e| {
            HostError::internal("nft_wait", format!("Failed waiting for nft: {e}"), false)
        })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(HostError::internal(
                "nft_failed",
                format!("nftables setup failed: {}", stderr.trim()),
                false,
            ));
        }
        Ok(())
    }

    pub fn render_nftables_ruleset(&self) -> String {
        let iface = &self.uplink_iface;
        format!(
            r#"table inet cielon_microvm
delete table inet cielon_microvm

table inet cielon_microvm {{
    chain forward {{
        type filter hook forward priority 0; policy accept;
        # Never allow microVMs to reach the GCE host metadata server.
        ip saddr 172.24.0.0/16 ip daddr 169.254.169.254 drop
        # Deny all microVM-to-microVM lateral traffic.
        ip saddr 172.24.0.0/16 ip daddr 172.24.0.0/16 drop
        # Deny microVMs from reaching host RFC1918 VPC neighbors (10.42.0.0/20).
        ip saddr 172.24.0.0/16 ip daddr 10.42.0.0/20 drop
        ct state established,related accept
        ip saddr 172.24.0.0/16 oifname "{iface}" accept
        ip saddr 172.24.0.0/16 drop
    }}

    chain input {{
        type filter hook input priority 0; policy accept;
        # MicroVMs may not reach host control-plane ports.
        ip saddr 172.24.0.0/16 ct state established,related accept
        ip saddr 172.24.0.0/16 drop
    }}

    chain postrouting {{
        type nat hook postrouting priority 100; policy accept;
        ip saddr 172.24.0.0/16 oifname "{iface}" masquerade
    }}
}}
"#
        )
    }

    pub async fn ensure_tap(&self, net: &SlotNetwork) -> HostResult<()> {
        if !self.enabled {
            debug!(tap = %net.tap_name, guest_ip = %net.guest_ip, "network setup disabled; skipping TAP create");
            return Ok(());
        }
        // Idempotent: remove any stale TAP with the same name first.
        let _ = run_cmd("ip", &["link", "del", &net.tap_name]).await;
        run_cmd("ip", &["tuntap", "add", "dev", &net.tap_name, "mode", "tap"]).await?;
        run_cmd("ip", &["addr", "add", &net.cidr, "dev", &net.tap_name]).await?;
        run_cmd("ip", &["link", "set", "dev", &net.tap_name, "mtu", "1460", "up"]).await?;
        Ok(())
    }

    pub async fn remove_tap(&self, net: &SlotNetwork) {
        if !self.enabled {
            return;
        }
        if let Err(e) = run_cmd("ip", &["link", "del", &net.tap_name]).await {
            warn!(tap = %net.tap_name, error = %e, "failed deleting TAP interface (may already be gone)");
        }
    }
}

async fn run_cmd(bin: &str, args: &[&str]) -> HostResult<()> {
    let output = Command::new(bin).args(args).output().await.map_err(|e| {
        HostError::internal(
            "net_cmd_spawn",
            format!("Failed executing {bin} {}: {e}", args.join(" ")),
            false,
        )
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(HostError::internal(
            "net_cmd_failed",
            format!("{bin} {} failed: {}", args.join(" "), stderr.trim()),
            false,
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_isolation_nftables_rules() {
        let mgr = NetworkManager::new("ens4".to_string(), true);
        let rules = mgr.render_nftables_ruleset();
        assert!(rules.contains("ip saddr 172.24.0.0/16 ip daddr 169.254.169.254 drop"));
        assert!(rules.contains("ip saddr 172.24.0.0/16 ip daddr 172.24.0.0/16 drop"));
        assert!(rules.contains("ip saddr 172.24.0.0/16 oifname \"ens4\" masquerade"));
    }
}
