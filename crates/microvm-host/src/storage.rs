use std::path::{Path, PathBuf};

use tokio::process::Command;
use tracing::{debug, warn};

use crate::config::{HostConfig, StorageMode};
use crate::error::{HostError, HostResult};
use crate::model::MachineSize;

/// Manages copy-on-write per-session rootfs disks backed by LVM `dm-thin`,
/// XFS/btrfs reflinks, or sparse files.
#[derive(Debug, Clone)]
pub struct StorageManager {
    mode: StorageMode,
    disks_dir: PathBuf,
    base_rootfs: PathBuf,
    lvm_vg: String,
    lvm_base_lv: String,
}

impl StorageManager {
    pub fn from_config(cfg: &HostConfig) -> Self {
        Self {
            mode: cfg.storage_mode,
            disks_dir: cfg.disks_dir(),
            base_rootfs: cfg.base_rootfs_path.clone(),
            lvm_vg: cfg.lvm_vg.clone(),
            lvm_base_lv: cfg.lvm_base_lv.clone(),
        }
    }

    pub fn rootfs_path_for(&self, sandbox_id: &str) -> String {
        match self.mode {
            StorageMode::LvmThin => format!("/dev/{}/{}", self.lvm_vg, lv_name(sandbox_id)),
            StorageMode::Reflink | StorageMode::FileCopy => self
                .disks_dir
                .join(format!("{sandbox_id}.ext4"))
                .to_string_lossy()
                .into_owned(),
        }
    }

    pub async fn provision_disk(
        &self,
        sandbox_id: &str,
        machine: MachineSize,
        simulate_if_missing_base: bool,
    ) -> HostResult<String> {
        let target = self.rootfs_path_for(sandbox_id);
        let target_gib = machine.profile().disk_gib;

        match self.mode {
            StorageMode::LvmThin => {
                let lv = lv_name(sandbox_id);
                let origin = format!("{}/{}", self.lvm_vg, self.lvm_base_lv);
                run_cmd(
                    "lvcreate",
                    &["--snapshot", "--name", &lv, "-kn", &origin],
                )
                .await?;
                run_cmd("lvchange", &["-ay", "-K", &format!("{}/{lv}", self.lvm_vg)]).await?;
                if target_gib > 52 {
                    let size_arg = format!("{target_gib}G");
                    run_cmd("lvextend", &["-L", &size_arg, &target]).await?;
                    let _ = run_cmd("resize2fs", &["-f", &target]).await;
                }
                Ok(target)
            }
            StorageMode::Reflink => {
                tokio::fs::create_dir_all(&self.disks_dir)
                    .await
                    .map_err(|e| HostError::internal("disk_dir", e.to_string(), false))?;
                run_cmd(
                    "cp",
                    &[
                        "--reflink=always",
                        "--sparse=always",
                        self.base_rootfs.to_str().unwrap_or_default(),
                        &target,
                    ],
                )
                .await?;
                ensure_sparse_file_size(Path::new(&target), target_gib).await?;
                Ok(target)
            }
            StorageMode::FileCopy => {
                tokio::fs::create_dir_all(&self.disks_dir)
                    .await
                    .map_err(|e| HostError::internal("disk_dir", e.to_string(), false))?;
                if self.base_rootfs.exists() {
                    tokio::fs::copy(&self.base_rootfs, &target).await.map_err(|e| {
                        HostError::internal("disk_copy", format!("Failed copying rootfs: {e}"), true)
                    })?;
                    ensure_sparse_file_size(Path::new(&target), target_gib).await?;
                } else if simulate_if_missing_base {
                    // Mock backend / test mode: create a small empty marker file.
                    tokio::fs::write(&target, b"mock-rootfs")
                        .await
                        .map_err(|e| HostError::internal("disk_mock", e.to_string(), false))?;
                } else {
                    return Err(HostError::internal(
                        "missing_base_rootfs",
                        format!("Base rootfs image not found at {}", self.base_rootfs.display()),
                        false,
                    ));
                }
                Ok(target)
            }
        }
    }

    /// Resize a stopped sandbox's disk for a new machine size.
    /// Growing extends the block device / sparse image; shrinking validates that current
    /// allocated bytes fit inside the target machine's disk budget or returns `disk_too_small`.
    pub async fn resize_disk(
        &self,
        sandbox_id: &str,
        rootfs_path: &str,
        current: MachineSize,
        target: MachineSize,
        is_mock: bool,
    ) -> HostResult<()> {
        let cur_gib = current.profile().disk_gib;
        let next_gib = target.profile().disk_gib;
        if next_gib == cur_gib {
            return Ok(());
        }
        if next_gib < cur_gib {
            let used_gib = self.allocated_gib(rootfs_path, is_mock).await;
            if used_gib > f64::from(next_gib) {
                return Err(HostError::disk_too_small(
                    format!(
                        "Sandbox uses {used_gib:.1} GiB of disk, which does not fit '{}' ({next_gib} GiB)",
                        target.as_str()
                    ),
                    Some((used_gib * 10.0).ceil() / 10.0),
                ));
            }
            return Ok(());
        }

        if is_mock {
            debug!(sandbox_id, next_gib, "mock disk resize");
            return Ok(());
        }

        match self.mode {
            StorageMode::LvmThin => {
                let size_arg = format!("{next_gib}G");
                run_cmd("lvextend", &["-L", &size_arg, rootfs_path]).await?;
                let _ = run_cmd("e2fsck", &["-f", "-p", rootfs_path]).await;
                let _ = run_cmd("resize2fs", &[rootfs_path]).await;
                Ok(())
            }
            StorageMode::Reflink | StorageMode::FileCopy => {
                ensure_sparse_file_size(Path::new(rootfs_path), next_gib).await?;
                let _ = run_cmd("e2fsck", &["-f", "-p", rootfs_path]).await;
                let _ = run_cmd("resize2fs", &[rootfs_path]).await;
                Ok(())
            }
        }
    }

    async fn allocated_gib(&self, rootfs_path: &str, is_mock: bool) -> f64 {
        if is_mock {
            return 0.0;
        }
        match self.mode {
            StorageMode::LvmThin => {
                let output = Command::new("lvs")
                    .args([
                        "--noheadings",
                        "--nosuffix",
                        "--units",
                        "b",
                        "-o",
                        "lv_size,data_percent",
                        rootfs_path,
                    ])
                    .output()
                    .await;
                if let Ok(out) = output
                    && out.status.success()
                {
                    let text = String::from_utf8_lossy(&out.stdout);
                    let mut parts = text.split_whitespace();
                    if let (Some(sz), Some(pct)) = (parts.next(), parts.next())
                        && let (Ok(bytes), Ok(percent)) = (sz.parse::<f64>(), pct.parse::<f64>())
                    {
                        return (bytes * (percent / 100.0)) / (1024.0 * 1024.0 * 1024.0);
                    }
                }
                0.0
            }
            StorageMode::Reflink | StorageMode::FileCopy => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if let Ok(meta) = std::fs::metadata(rootfs_path) {
                        let used_bytes = (meta.blocks() as f64) * 512.0;
                        return used_bytes / (1024.0 * 1024.0 * 1024.0);
                    }
                }
                0.0
            }
        }
    }

    pub async fn delete_disk(&self, sandbox_id: &str, rootfs_path: &str) {
        match self.mode {
            StorageMode::LvmThin => {
                let lv_path = format!("{}/{}", self.lvm_vg, lv_name(sandbox_id));
                if let Err(e) = run_cmd("lvremove", &["-f", &lv_path]).await {
                    warn!(lv = %lv_path, error = %e, "failed removing thin LV");
                }
            }
            StorageMode::Reflink | StorageMode::FileCopy => {
                if let Err(e) = tokio::fs::remove_file(rootfs_path).await
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    warn!(path = %rootfs_path, error = %e, "failed removing rootfs file");
                }
            }
        }
    }
}

fn lv_name(sandbox_id: &str) -> String {
    format!("sbx-{}", sandbox_id.replace('-', "_"))
}

async fn ensure_sparse_file_size(path: &Path, target_gib: u32) -> HostResult<()> {
    let target_bytes = u64::from(target_gib) * 1024 * 1024 * 1024;
    let file = tokio::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .await
        .map_err(|e| HostError::internal("disk_open", e.to_string(), false))?;
    let meta = file
        .metadata()
        .await
        .map_err(|e| HostError::internal("disk_meta", e.to_string(), false))?;
    if meta.len() < target_bytes {
        file.set_len(target_bytes)
            .await
            .map_err(|e| HostError::internal("disk_truncate", e.to_string(), false))?;
    }
    Ok(())
}

async fn run_cmd(bin: &str, args: &[&str]) -> HostResult<()> {
    let output = Command::new(bin).args(args).output().await.map_err(|e| {
        HostError::internal(
            "storage_cmd_spawn",
            format!("Failed executing {bin} {}: {e}", args.join(" ")),
            false,
        )
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(HostError::internal(
            "storage_cmd_failed",
            format!("{bin} {} failed: {}", args.join(" "), stderr.trim()),
            false,
        ));
    }
    Ok(())
}
