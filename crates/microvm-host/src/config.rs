use std::net::SocketAddr;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StorageMode {
    /// Instant copy-on-write thin snapshots backed by LVM thin pool (`lvcreate --snapshot`).
    LvmThin,
    /// Instant copy-on-write reflink copies on XFS/btrfs (`cp --reflink=always --sparse=always`).
    Reflink,
    /// Sparse file copy fallback for plain ext4 or local dev/testing.
    FileCopy,
}

impl StorageMode {
    pub fn parse(raw: &str) -> anyhow::Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "lvm-thin" | "lvm_thin" | "dm-thin" => Ok(Self::LvmThin),
            "reflink" => Ok(Self::Reflink),
            "file-copy" | "file_copy" | "file" => Ok(Self::FileCopy),
            other => anyhow::bail!(
                "unsupported storage mode '{other}' (expected lvm-thin, reflink, or file-copy)"
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BackendMode {
    /// Real Firecracker KVM microVMs (Linux /dev/kvm).
    Firecracker,
    /// In-memory simulated hypervisor for tests & non-KVM local dev.
    Mock,
}

impl BackendMode {
    pub fn parse(raw: &str) -> anyhow::Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "firecracker" | "fc" => Ok(Self::Firecracker),
            "mock" => Ok(Self::Mock),
            other => {
                anyhow::bail!("unsupported backend mode '{other}' (expected firecracker or mock)")
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct HostConfig {
    pub host_id: String,
    pub bind: SocketAddr,
    pub auth_secret: String,
    pub data_dir: PathBuf,
    pub kernel_path: PathBuf,
    pub base_rootfs_path: PathBuf,
    pub firecracker_bin: PathBuf,
    pub jailer_bin: Option<PathBuf>,
    pub jailer_uid: u32,
    pub jailer_gid: u32,
    pub storage_mode: StorageMode,
    pub lvm_vg: String,
    pub lvm_thin_pool: String,
    pub lvm_base_lv: String,
    pub uplink_iface: String,
    pub enable_network_setup: bool,
    pub backend_mode: BackendMode,
    pub max_running_vms: usize,
    pub max_vcpus: u32,
    pub max_memory_mib: u32,
    pub dns_servers: Vec<String>,
    pub extra_boot_args: String,
}

impl HostConfig {
    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("host.sqlite3")
    }

    pub fn disks_dir(&self) -> PathBuf {
        self.data_dir.join("disks")
    }

    pub fn snapshots_dir(&self) -> PathBuf {
        self.data_dir.join("snapshots")
    }

    pub fn run_dir(&self) -> PathBuf {
        self.data_dir.join("run")
    }

    pub fn for_test(data_dir: PathBuf, auth_secret: impl Into<String>) -> Self {
        Self {
            host_id: "test-host-1".to_string(),
            bind: "127.0.0.1:0".parse().expect("valid loopback addr"),
            auth_secret: auth_secret.into(),
            kernel_path: data_dir.join("images/vmlinux"),
            base_rootfs_path: data_dir.join("images/rootfs.ext4"),
            data_dir,
            firecracker_bin: PathBuf::from("/usr/local/bin/firecracker"),
            jailer_bin: None,
            jailer_uid: 1000,
            jailer_gid: 1000,
            storage_mode: StorageMode::FileCopy,
            lvm_vg: "cielon-vg".to_string(),
            lvm_thin_pool: "thinpool".to_string(),
            lvm_base_lv: "rootfs-base".to_string(),
            uplink_iface: "ens4".to_string(),
            enable_network_setup: false,
            backend_mode: BackendMode::Mock,
            max_running_vms: 32,
            max_vcpus: 64,
            max_memory_mib: 65_536,
            dns_servers: vec!["1.1.1.1".to_string(), "8.8.8.8".to_string()],
            extra_boot_args: String::new(),
        }
    }
}
