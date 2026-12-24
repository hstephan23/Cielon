use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;

use async_trait::async_trait;
use cielon_microvm_host::os::{CommandOutput, CommandRunner};

#[derive(Debug, Default)]
pub struct Pool {
    pub data: f64,
    pub metadata: f64,
    pub used: f64,
    pub snapshots: HashMap<String, u64>,
    pub active: HashSet<String>,
    pub faults: VecDeque<(&'static str, i32)>,
    pub calls: Vec<String>,
    pub malformed: bool,
}

#[derive(Debug, Default)]
pub struct FakeLvmRunner(pub Mutex<Pool>);

impl FakeLvmRunner {
    pub fn fail(&self, command: &'static str, status: i32) {
        self.0.lock().unwrap().faults.push_back((command, status));
    }
}

#[async_trait]
impl CommandRunner for FakeLvmRunner {
    async fn run(
        &self,
        bin: &str,
        args: &[String],
        stdin: Option<&[u8]>,
    ) -> std::io::Result<CommandOutput> {
        assert!(stdin.is_none());
        tokio::task::yield_now().await;
        let mut pool = self.0.lock().unwrap();
        pool.calls.push(bin.to_string());
        if let Some(&(fault, status)) = pool.faults.front()
            && bin == fault
        {
            pool.faults.pop_front();
            return Ok(CommandOutput::fail(status, "injected failure"));
        }
        let args: Vec<_> = args.iter().map(String::as_str).collect();
        let path = args.last().unwrap().trim_start_matches("/dev/");
        let out = match (bin, args.as_slice()) {
            ("lvs", _) if pool.malformed => "NaN -1".to_string(),
            (
                "lvs",
                [
                    "--noheadings",
                    "--nosuffix",
                    "-o",
                    "data_percent,metadata_percent",
                    "vg/session-pool",
                ],
            ) => format!("  {}  {}\n", pool.data, pool.metadata),
            (
                "lvs",
                [
                    "--noheadings",
                    "--nosuffix",
                    "--units",
                    "b",
                    "-o",
                    "lv_size,data_percent",
                    _,
                ],
            ) => format!("{} {}", pool.snapshots[path] << 30, pool.used),
            ("lvcreate", ["--snapshot", "--name", lv, "-kn", "vg/rootfs-base"]) => {
                let name = format!("vg/{lv}");
                if pool.snapshots.contains_key(&name) {
                    return Ok(CommandOutput::fail(5, "LV exists"));
                }
                pool.snapshots.insert(name, 52);
                String::new()
            }
            ("lvchange", ["-ay", "-K", _]) => {
                assert!(pool.snapshots.contains_key(path));
                pool.active.insert(path.to_owned());
                String::new()
            }
            ("lvextend", ["-L", size, _]) => {
                assert!(pool.active.contains(path));
                let gib = size.strip_suffix('G').unwrap().parse().unwrap();
                if gib <= pool.snapshots[path] {
                    return Ok(CommandOutput::fail(5, "New size must be larger"));
                }
                pool.snapshots.insert(path.to_owned(), gib);
                String::new()
            }
            ("e2fsck", ["-f", "-p", _]) | ("resize2fs", [_] | ["-f", _]) => {
                assert!(pool.active.contains(path));
                String::new()
            }
            ("lvremove", ["-f", _]) => {
                pool.active.remove(path);
                if pool.snapshots.remove(path).is_none() {
                    return Ok(CommandOutput::fail(5, "Failed to find logical volume"));
                }
                String::new()
            }
            _ => panic!("unexpected command: {bin} {args:?}"),
        };
        Ok(CommandOutput::ok(out))
    }
}

#[derive(Debug, Default)]
pub struct Network {
    pub taps: HashSet<String>,
    pub removed: Vec<String>,
    pub scripts: usize,
    pub calls: usize,
    pub fail_setup: bool,
}

#[derive(Debug, Default)]
pub struct FakeNetRunner(pub Mutex<Network>);

#[async_trait]
impl CommandRunner for FakeNetRunner {
    async fn run(
        &self,
        bin: &str,
        args: &[String],
        stdin: Option<&[u8]>,
    ) -> std::io::Result<CommandOutput> {
        tokio::task::yield_now().await;
        let mut net = self.0.lock().unwrap();
        net.calls += 1;
        let args: Vec<_> = args.iter().map(String::as_str).collect();
        match (bin, args.as_slice()) {
            ("sysctl", ["-w", "net.ipv4.ip_forward=1"]) => {}
            ("nft", ["-f", "-"]) => {
                let script = std::str::from_utf8(stdin.unwrap()).unwrap();
                let (forward, input) = script.split_once("chain input").unwrap();
                let (input, nat) = input.split_once("chain postrouting").unwrap();
                assert!(forward.contains(r#"iifname "fc*" oifname "fc*" drop"#));
                for (family, ranges) in [
                    (
                        "ip",
                        &[
                            "10.0.0.0/8",
                            "172.16.0.0/12",
                            "192.168.0.0/16",
                            "100.64.0.0/10",
                            "169.254.0.0/16",
                            "127.0.0.0/8",
                        ][..],
                    ),
                    ("ip6", &["fc00::/7", "fe80::/10", "::1/128"][..]),
                ] {
                    for cidr in ranges {
                        assert!(forward.lines().any(|line| {
                            line.contains(&format!(r#"iifname "fc*" {family} daddr"#))
                                && line.contains(cidr)
                                && line.ends_with("drop")
                        }));
                    }
                }
                assert!(input.contains(r#"iifname "fc*" meta nfproto ipv6 drop"#));
                assert!(input.contains(r#"iifname "fc*" drop"#));
                assert!(nat.contains(r#"oifname "ens4" masquerade"#));
                net.scripts += 1;
            }
            ("ip", ["link", "del", name]) => {
                if net.taps.remove(*name) {
                    net.removed.push(name.to_string());
                } else {
                    return Ok(CommandOutput::fail(1, "Cannot find device"));
                }
            }
            ("ip", ["tuntap", "add", "dev", name, "mode", "tap"]) => {
                if !net.taps.insert(name.to_string()) {
                    return Ok(CommandOutput::fail(1, "TAP already exists"));
                }
            }
            ("ip", ["addr", "add", _, "dev", name])
            | ("ip", ["link", "set", "dev", name, "mtu", "1460", "up"]) => {
                assert!(net.taps.contains(*name));
                if net.fail_setup {
                    return Ok(CommandOutput::fail(1, "injected ip failure"));
                }
            }
            _ => panic!("unexpected command: {bin} {args:?}"),
        }
        Ok(CommandOutput::ok(""))
    }
}
