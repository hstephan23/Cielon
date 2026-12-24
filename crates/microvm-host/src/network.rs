use std::sync::Arc;

use tracing::{debug, warn};

use crate::error::{HostError, HostResult};
use crate::model::SlotNetwork;
use crate::os::{CommandRunner, RealCommandRunner};

/// Validate a Linux network interface name (`^[A-Za-z0-9_.:-]{1,15}$`) to prevent
/// nftables rule injection or invalid `IFNAMSIZ` interface names.
pub fn validate_iface_name(iface: &str) -> HostResult<()> {
    let valid = !iface.is_empty()
        && iface.len() <= 15
        && iface
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'));
    if !valid {
        return Err(HostError::bad_request(
            "invalid_uplink_iface",
            format!(
                "Invalid network interface name '{iface}' (must match ^[A-Za-z0-9_.:-]{{1,15}}$)"
            ),
        ));
    }
    Ok(())
}

/// Manages per-microVM Linux TAP interfaces and `nftables` isolation rules:
/// - Outbound masquerade NAT via the validated host uplink interface (with IP forwarding).
/// - Strict IPv4 & IPv6 drop on microVM-to-microVM lateral traffic (`fc*` <-> `fc*`,
///   `172.24.0.0/16` -> `172.24.0.0/16`).
/// - Strict drop on full private, link-local, CGNAT, loopback, and metadata ranges
///   (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `100.64.0.0/10`, `169.254.0.0/16`,
///   `127.0.0.0/8`, `fc00::/7`, `fe80::/10`, `::1/128`) so guests can only reach public
///   egress and their own Firecracker MMDS.
/// - Strict IPv4 & IPv6 input isolation preventing guests from reaching host services.
#[derive(Debug, Clone)]
pub struct NetworkManager {
    uplink_iface: String,
    enabled: bool,
    runner: Arc<dyn CommandRunner>,
}

impl NetworkManager {
    pub fn new(uplink_iface: String, enabled: bool) -> Self {
        Self::with_runner(uplink_iface, enabled, Arc::new(RealCommandRunner))
    }

    pub fn with_runner(
        uplink_iface: String,
        enabled: bool,
        runner: Arc<dyn CommandRunner>,
    ) -> Self {
        Self {
            uplink_iface,
            enabled,
            runner,
        }
    }

    pub async fn ensure_host_rules(&self) -> HostResult<()> {
        if !self.enabled {
            return Ok(());
        }
        let ruleset = self.render_nftables_ruleset()?;
        self.run_cmd("sysctl", &["-w", "net.ipv4.ip_forward=1"], None)
            .await?;
        self.run_cmd("nft", &["-f", "-"], Some(ruleset.as_bytes()))
            .await
            .map_err(|e| match e {
                HostError::Internal { message, .. } => HostError::internal(
                    "nft_failed",
                    format!("nftables setup failed: {message}"),
                    false,
                ),
                other => other,
            })?;
        Ok(())
    }

    pub fn render_nftables_ruleset(&self) -> HostResult<String> {
        validate_iface_name(&self.uplink_iface)?;
        let iface = &self.uplink_iface;
        Ok(format!(
            r#"table inet cielon_microvm
delete table inet cielon_microvm

table inet cielon_microvm {{
    chain forward {{
        type filter hook forward priority 0; policy accept;
        # Deny all microVM-to-microVM lateral traffic (IPv4 & IPv6).
        iifname "fc*" oifname "fc*" drop
        ip saddr 172.24.0.0/16 ip daddr 172.24.0.0/16 drop
        # Never allow microVMs to reach the GCE host metadata server.
        ip saddr 172.24.0.0/16 ip daddr 169.254.169.254 drop
        # Deny full private, CGNAT, link-local, and loopback IPv4 egress.
        ip saddr 172.24.0.0/16 ip daddr {{ 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 100.64.0.0/10, 169.254.0.0/16, 127.0.0.0/8 }} drop
        iifname "fc*" ip daddr {{ 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 100.64.0.0/10, 169.254.0.0/16, 127.0.0.0/8 }} drop
        # Deny IPv6 private, link-local, loopback, lateral, and guest IPv6 forwarding.
        iifname "fc*" ip6 daddr {{ fc00::/7, fe80::/10, ::1/128 }} drop
        iifname "fc*" meta nfproto ipv6 drop
        ct state established,related accept
        ip saddr 172.24.0.0/16 oifname "{iface}" accept
        ip saddr 172.24.0.0/16 drop
        iifname "fc*" drop
    }}

    chain input {{
        type filter hook input priority 0; policy accept;
        # MicroVMs may not reach host control-plane ports (IPv4 & IPv6).
        iifname "fc*" ip6 saddr {{ fc00::/7, fe80::/10, ::1/128 }} drop
        iifname "fc*" meta nfproto ipv6 drop
        ip saddr 172.24.0.0/16 ct state established,related accept
        ip saddr 172.24.0.0/16 drop
        iifname "fc*" ct state established,related accept
        iifname "fc*" drop
    }}

    chain postrouting {{
        type nat hook postrouting priority 100; policy accept;
        ip saddr 172.24.0.0/16 oifname "{iface}" masquerade
    }}
}}
"#
        ))
    }

    pub async fn ensure_tap(&self, net: &SlotNetwork) -> HostResult<()> {
        if !self.enabled {
            debug!(tap = %net.tap_name, guest_ip = %net.guest_ip, "network setup disabled; skipping TAP create");
            return Ok(());
        }
        validate_iface_name(&net.tap_name)?;
        // A new slot is not proof that we own an existing kernel device.
        // Only reset/resume explicitly remove their own TAP after shutdown.
        self.run_cmd(
            "ip",
            &["tuntap", "add", "dev", &net.tap_name, "mode", "tap"],
            None,
        )
        .await?;

        let cfg_res: HostResult<()> = async {
            self.run_cmd(
                "ip",
                &["addr", "add", &net.cidr, "dev", &net.tap_name],
                None,
            )
            .await?;
            self.run_cmd(
                "ip",
                &["link", "set", "dev", &net.tap_name, "mtu", "1460", "up"],
                None,
            )
            .await?;
            Ok(())
        }
        .await;

        if let Err(err) = cfg_res {
            let _ = self
                .run_cmd("ip", &["link", "del", &net.tap_name], None)
                .await;
            return Err(err);
        }
        Ok(())
    }

    pub async fn remove_tap(&self, net: &SlotNetwork) {
        if !self.enabled {
            return;
        }
        if let Err(e) = validate_iface_name(&net.tap_name) {
            warn!(tap = %net.tap_name, error = %e, "refusing to delete invalid TAP name");
            return;
        }
        if let Err(e) = self
            .run_cmd("ip", &["link", "del", &net.tap_name], None)
            .await
        {
            warn!(tap = %net.tap_name, error = %e, "failed deleting TAP interface (may already be gone)");
        }
    }

    async fn run_cmd(&self, bin: &str, args: &[&str], stdin: Option<&[u8]>) -> HostResult<()> {
        let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        let output = self.runner.run(bin, &owned, stdin).await.map_err(|e| {
            HostError::internal(
                "net_cmd_spawn",
                format!("Failed executing {bin} {}: {e}", args.join(" ")),
                false,
            )
        })?;
        if !output.success() {
            return Err(HostError::internal(
                "net_cmd_failed",
                format!(
                    "{bin} {} failed (exit {}): {}",
                    args.join(" "),
                    output.status_code,
                    output.stderr_lossy().trim()
                ),
                false,
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_isolation_nftables_rules() {
        let mgr = NetworkManager::new("ens4".to_string(), true);
        let rules = mgr.render_nftables_ruleset().expect("valid iface");
        assert!(rules.contains("ip saddr 172.24.0.0/16 ip daddr 169.254.169.254 drop"));
        assert!(rules.contains("ip saddr 172.24.0.0/16 ip daddr 172.24.0.0/16 drop"));
        assert!(rules.contains("10.0.0.0/8"));
        assert!(rules.contains("172.16.0.0/12"));
        assert!(rules.contains("192.168.0.0/16"));
        assert!(rules.contains("100.64.0.0/10"));
        assert!(rules.contains("169.254.0.0/16"));
        assert!(rules.contains("127.0.0.0/8"));
        assert!(rules.contains("fc00::/7"));
        assert!(rules.contains("fe80::/10"));
        assert!(rules.contains("::1/128"));
        assert!(rules.contains("iifname \"fc*\" oifname \"fc*\" drop"));
        assert!(rules.contains("iifname \"fc*\" meta nfproto ipv6 drop"));
        assert!(rules.contains("ip saddr 172.24.0.0/16 oifname \"ens4\" masquerade"));
    }

    #[test]
    fn rejects_invalid_or_injected_uplink_interface_names() {
        for bad in [
            "",
            "ens4\" accept #",
            "eth0\nip daddr 0.0.0.0/0 accept",
            "eth0; rm -rf /",
            "a_very_long_interface_name_16",
            "eth 0",
            "eth0/1",
        ] {
            let mgr = NetworkManager::new(bad.to_string(), true);
            let err = mgr.render_nftables_ruleset().unwrap_err();
            assert_eq!(
                err.body().code,
                "invalid_uplink_iface",
                "should reject '{bad}'"
            );
        }

        for good in [
            "ens4",
            "eth0",
            "enp0s3",
            "vlan.100",
            "br-0",
            "eth0:1",
            "a12345678901234",
        ] {
            assert!(validate_iface_name(good).is_ok(), "should accept '{good}'");
        }
    }
}
