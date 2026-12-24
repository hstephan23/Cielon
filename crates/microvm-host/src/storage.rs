use std::path::{Path, PathBuf};
use std::sync::Arc;

use tracing::debug;

use crate::config::{HostConfig, StorageMode};
use crate::error::{HostError, HostResult};
use crate::model::MachineSize;
use crate::os::{CommandOutput, CommandRunner, RealCommandRunner};

/// Fail closed when LVM thinpool data usage reaches or exceeds this percentage.
pub const DEFAULT_MAX_THINPOOL_DATA_PERCENT: f64 = 85.0;
/// Fail closed when LVM thinpool metadata usage reaches or exceeds this percentage.
pub const DEFAULT_MAX_THINPOOL_METADATA_PERCENT: f64 = 80.0;

/// Manages copy-on-write per-session rootfs disks backed by LVM `dm-thin`,
/// XFS/btrfs reflinks, or sparse files.
#[derive(Debug, Clone)]
pub struct StorageManager {
    mode: StorageMode,
    disks_dir: PathBuf,
    base_rootfs: PathBuf,
    lvm_vg: String,
    lvm_thin_pool: String,
    lvm_base_lv: String,
    max_thinpool_data_percent: f64,
    max_thinpool_metadata_percent: f64,
    runner: Arc<dyn CommandRunner>,
}

impl StorageManager {
    pub fn from_config(cfg: &HostConfig) -> Self {
        Self::with_runner(cfg, Arc::new(RealCommandRunner))
    }

    pub fn with_runner(cfg: &HostConfig, runner: Arc<dyn CommandRunner>) -> Self {
        Self {
            mode: cfg.storage_mode,
            disks_dir: cfg.disks_dir(),
            base_rootfs: cfg.base_rootfs_path.clone(),
            lvm_vg: cfg.lvm_vg.clone(),
            lvm_thin_pool: cfg.lvm_thin_pool.clone(),
            lvm_base_lv: cfg.lvm_base_lv.clone(),
            max_thinpool_data_percent: DEFAULT_MAX_THINPOOL_DATA_PERCENT,
            max_thinpool_metadata_percent: DEFAULT_MAX_THINPOOL_METADATA_PERCENT,
            runner,
        }
    }

    pub fn with_thinpool_thresholds(mut self, max_data_pct: f64, max_meta_pct: f64) -> Self {
        self.max_thinpool_data_percent = max_data_pct;
        self.max_thinpool_metadata_percent = max_meta_pct;
        self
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

    /// Inspect `lvm_thin_pool` `data_percent` and `metadata_percent` before provisioning,
    /// extending, or snapshotting. Fails closed if `lvs` fails, output is unparseable,
    /// or either percentage reaches/exceeds the configured safety threshold.
    pub async fn check_thin_pool_health(&self) -> HostResult<()> {
        if self.mode != StorageMode::LvmThin {
            return Ok(());
        }
        let pool_spec = format!("{}/{}", self.lvm_vg, self.lvm_thin_pool);
        let output = self
            .run_cmd_output(
                "lvs",
                &[
                    "--noheadings",
                    "--nosuffix",
                    "-o",
                    "data_percent,metadata_percent",
                    &pool_spec,
                ],
            )
            .await
            .map_err(|e| {
                HostError::internal(
                    "lvm_thinpool_check_failed",
                    format!("Failed inspecting LVM thinpool {pool_spec}: {e}"),
                    true,
                )
            })?;

        let text = output.stdout_lossy();
        let mut parts = text.split_whitespace();
        let (Some(raw_data), Some(raw_meta)) = (parts.next(), parts.next()) else {
            return Err(HostError::internal(
                "lvm_thinpool_parse_failed",
                format!(
                    "Unable to parse LVM thinpool {pool_spec} usage from lvs output: '{}'",
                    text.trim()
                ),
                true,
            ));
        };
        let (Ok(data_pct), Ok(meta_pct)) = (raw_data.parse::<f64>(), raw_meta.parse::<f64>())
        else {
            return Err(HostError::internal(
                "lvm_thinpool_parse_failed",
                format!(
                    "Invalid numeric LVM thinpool {pool_spec} percentages: data='{raw_data}', metadata='{raw_meta}'"
                ),
                true,
            ));
        };
        if parts.next().is_some()
            || !data_pct.is_finite()
            || !meta_pct.is_finite()
            || !(0.0..=100.0).contains(&data_pct)
            || !(0.0..=100.0).contains(&meta_pct)
        {
            return Err(HostError::internal(
                "lvm_thinpool_parse_failed",
                format!(
                    "Out-of-range LVM thinpool {pool_spec} percentages: data={data_pct}, metadata={meta_pct}"
                ),
                true,
            ));
        }

        if data_pct >= self.max_thinpool_data_percent {
            return Err(HostError::capacity(format!(
                "LVM thinpool {pool_spec} data usage {data_pct:.1}% exceeds safe threshold {:.1}%",
                self.max_thinpool_data_percent
            )));
        }
        if meta_pct >= self.max_thinpool_metadata_percent {
            return Err(HostError::capacity(format!(
                "LVM thinpool {pool_spec} metadata usage {meta_pct:.1}% exceeds safe threshold {:.1}%",
                self.max_thinpool_metadata_percent
            )));
        }
        Ok(())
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
                self.check_thin_pool_health().await?;

                let lv = lv_name(sandbox_id);
                let lv_path = format!("{}/{lv}", self.lvm_vg);
                let origin = format!("{}/{}", self.lvm_vg, self.lvm_base_lv);
                self.run_cmd("lvcreate", &["--snapshot", "--name", &lv, "-kn", &origin])
                    .await?;

                let setup_res: HostResult<()> = async {
                    self.run_cmd("lvchange", &["-ay", "-K", &lv_path]).await?;
                    if target_gib > MachineSize::Small.profile().disk_gib {
                        let size_arg = format!("{target_gib}G");
                        self.run_cmd("lvextend", &["-L", &size_arg, &target])
                            .await?;
                        self.run_e2fsck(&target).await?;
                        self.run_cmd("resize2fs", &[&target]).await?;
                    }
                    Ok(())
                }
                .await;

                if let Err(err) = setup_res {
                    if let Err(cleanup) = self.delete_disk(sandbox_id, &target).await {
                        return Err(HostError::internal(
                            "disk_rollback_failed",
                            format!("{err}. Could not roll back {lv_path}: {cleanup}"),
                            true,
                        ));
                    }
                    return Err(err);
                }
                Ok(target)
            }
            StorageMode::Reflink => {
                tokio::fs::create_dir_all(&self.disks_dir)
                    .await
                    .map_err(|e| HostError::internal("disk_dir", e.to_string(), false))?;
                self.run_cmd(
                    "cp",
                    &[
                        "--reflink=always",
                        "--sparse=always",
                        self.base_rootfs.to_str().unwrap_or_default(),
                        &target,
                    ],
                )
                .await?;
                if let Err(err) = ensure_sparse_file_size(Path::new(&target), target_gib).await {
                    let _ = tokio::fs::remove_file(&target).await;
                    return Err(err);
                }
                Ok(target)
            }
            StorageMode::FileCopy => {
                tokio::fs::create_dir_all(&self.disks_dir)
                    .await
                    .map_err(|e| HostError::internal("disk_dir", e.to_string(), false))?;
                if self.base_rootfs.exists() {
                    tokio::fs::copy(&self.base_rootfs, &target)
                        .await
                        .map_err(|e| {
                            HostError::internal(
                                "disk_copy",
                                format!("Failed copying rootfs: {e}"),
                                true,
                            )
                        })?;
                    if let Err(err) = ensure_sparse_file_size(Path::new(&target), target_gib).await
                    {
                        let _ = tokio::fs::remove_file(&target).await;
                        return Err(err);
                    }
                } else if simulate_if_missing_base {
                    // Mock backend / test mode: create a small empty marker file.
                    tokio::fs::write(&target, b"mock-rootfs")
                        .await
                        .map_err(|e| HostError::internal("disk_mock", e.to_string(), false))?;
                } else {
                    return Err(HostError::internal(
                        "missing_base_rootfs",
                        format!(
                            "Base rootfs image not found at {}",
                            self.base_rootfs.display()
                        ),
                        false,
                    ));
                }
                Ok(target)
            }
        }
    }

    /// Resize a stopped sandbox's disk for a new machine size.
    /// Growing extends the block device / sparse image and propagates `e2fsck`/`resize2fs`
    /// errors. Shrinking fails closed on `lvs` errors, reports `disk_too_small` when
    /// allocated bytes exceed the target budget, and refuses unsafe offline disk shrink
    /// instead of returning `Ok(())` without shrinking.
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
            let used_gib = self.allocated_gib(rootfs_path, is_mock).await?;
            if used_gib > f64::from(next_gib) {
                return Err(HostError::disk_too_small(
                    format!(
                        "Sandbox uses {used_gib:.1} GiB of disk, which does not fit '{}' ({next_gib} GiB)",
                        target.as_str()
                    ),
                    Some((used_gib * 10.0).ceil() / 10.0),
                ));
            }
            return Err(HostError::bad_request(
                "unsafe_disk_shrink",
                format!(
                    "Refusing unsafe rootfs shrink from {cur_gib} GiB to {next_gib} GiB (allocated {used_gib:.1} GiB); recreate sandbox on '{}'",
                    target.as_str()
                ),
            ));
        }

        if is_mock {
            debug!(sandbox_id, next_gib, "mock disk resize");
            return Ok(());
        }

        match self.mode {
            StorageMode::LvmThin => {
                self.check_thin_pool_health().await?;
                let (bytes, _) = self.thin_volume_stats(rootfs_path).await?;
                let desired = f64::from(next_gib) * 1073741824.0;
                if bytes > desired {
                    return Err(HostError::bad_request(
                        "unsafe_disk_shrink",
                        "Existing LV exceeds target disk size",
                    ));
                }
                if bytes < desired {
                    let size_arg = format!("{next_gib}G");
                    self.run_cmd("lvextend", &["-L", &size_arg, rootfs_path])
                        .await?;
                }
                self.run_e2fsck(rootfs_path).await?;
                self.run_cmd("resize2fs", &[rootfs_path]).await?;
                Ok(())
            }
            StorageMode::Reflink | StorageMode::FileCopy => {
                ensure_sparse_file_size(Path::new(rootfs_path), next_gib).await?;
                self.run_e2fsck(rootfs_path).await?;
                self.run_cmd("resize2fs", &[rootfs_path]).await?;
                Ok(())
            }
        }
    }

    async fn thin_volume_stats(&self, rootfs_path: &str) -> HostResult<(f64, f64)> {
        let out = self
            .run_cmd_output(
                "lvs",
                &[
                    "--noheadings",
                    "--nosuffix",
                    "--units",
                    "b",
                    "-o",
                    "lv_size,data_percent",
                    rootfs_path,
                ],
            )
            .await?;
        let text = out.stdout_lossy();
        let mut parts = text.split_whitespace();
        let (Some(sz), Some(pct)) = (parts.next(), parts.next()) else {
            return Err(HostError::internal(
                "lvs_parse_failed",
                format!(
                    "Unable to parse lvs output for {rootfs_path}: '{}'",
                    text.trim()
                ),
                false,
            ));
        };
        let (Ok(bytes), Ok(percent)) = (sz.parse::<f64>(), pct.parse::<f64>()) else {
            return Err(HostError::internal(
                "lvs_parse_failed",
                format!("Invalid numeric lvs fields for {rootfs_path}: '{sz}', '{pct}'"),
                false,
            ));
        };
        if parts.next().is_some()
            || !bytes.is_finite()
            || !percent.is_finite()
            || bytes <= 0.0
            || !(0.0..=100.0).contains(&percent)
        {
            return Err(HostError::internal(
                "lvs_parse_failed",
                format!(
                    "Out-of-range lvs fields for {rootfs_path}: bytes={bytes}, percent={percent}"
                ),
                false,
            ));
        }
        Ok((bytes, percent))
    }

    pub async fn allocated_gib(&self, rootfs_path: &str, is_mock: bool) -> HostResult<f64> {
        if is_mock {
            return Ok(0.0);
        }
        match self.mode {
            StorageMode::LvmThin => {
                let (bytes, percent) = self.thin_volume_stats(rootfs_path).await?;
                Ok((bytes * (percent / 100.0)) / (1024.0 * 1024.0 * 1024.0))
            }
            StorageMode::Reflink | StorageMode::FileCopy => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    let meta = tokio::fs::metadata(rootfs_path).await.map_err(|e| {
                        HostError::internal(
                            "disk_stat_failed",
                            format!("Failed inspecting rootfs {rootfs_path}: {e}"),
                            false,
                        )
                    })?;
                    let used_bytes = (meta.blocks() as f64) * 512.0;
                    Ok(used_bytes / (1024.0 * 1024.0 * 1024.0))
                }
                #[cfg(not(unix))]
                {
                    let meta = tokio::fs::metadata(rootfs_path).await.map_err(|e| {
                        HostError::internal(
                            "disk_stat_failed",
                            format!("Failed inspecting rootfs {rootfs_path}: {e}"),
                            false,
                        )
                    })?;
                    Ok((meta.len() as f64) / (1024.0 * 1024.0 * 1024.0))
                }
            }
        }
    }

    pub async fn delete_disk(&self, sandbox_id: &str, rootfs_path: &str) -> HostResult<()> {
        match self.mode {
            StorageMode::LvmThin => {
                let lv_path = format!("{}/{}", self.lvm_vg, lv_name(sandbox_id));
                let args: Vec<String> = vec!["-f".to_string(), lv_path.clone()];
                let output = self
                    .runner
                    .run("lvremove", &args, None)
                    .await
                    .map_err(|e| {
                        HostError::internal(
                            "lvremove_spawn",
                            format!("Failed executing lvremove -f {lv_path}: {e}"),
                            true,
                        )
                    })?;
                if !output.success() {
                    let stderr = output.stderr_lossy();
                    let lower = stderr.to_ascii_lowercase();
                    if lower.contains("failed to find logical volume") {
                        return Ok(());
                    }
                    return Err(HostError::internal(
                        "lvremove_failed",
                        format!("lvremove -f {lv_path} failed: {}", stderr.trim()),
                        true,
                    ));
                }
                Ok(())
            }
            StorageMode::Reflink | StorageMode::FileCopy => {
                match tokio::fs::remove_file(rootfs_path).await {
                    Ok(()) => Ok(()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    Err(e) => Err(HostError::internal(
                        "disk_delete_failed",
                        format!("Failed removing rootfs file {rootfs_path}: {e}"),
                        true,
                    )),
                }
            }
        }
    }

    async fn run_e2fsck(&self, rootfs_path: &str) -> HostResult<()> {
        let args = vec!["-f".to_string(), "-p".to_string(), rootfs_path.to_string()];
        let output = self.runner.run("e2fsck", &args, None).await.map_err(|e| {
            HostError::internal(
                "e2fsck_spawn",
                format!("Failed executing e2fsck -f -p {rootfs_path}: {e}"),
                false,
            )
        })?;
        // e2fsck exit codes: 0 = clean, 1 = errors corrected; >= 2 or < 0 = operational/unfixed failure.
        if output.status_code == 0 || output.status_code == 1 {
            return Ok(());
        }
        Err(HostError::internal(
            "e2fsck_failed",
            format!(
                "e2fsck -f -p {rootfs_path} failed (exit {}): {}",
                output.status_code,
                output.stderr_lossy().trim()
            ),
            false,
        ))
    }

    async fn run_cmd(&self, bin: &str, args: &[&str]) -> HostResult<()> {
        let _ = self.run_cmd_output(bin, args).await?;
        Ok(())
    }

    async fn run_cmd_output(&self, bin: &str, args: &[&str]) -> HostResult<CommandOutput> {
        let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        let output = self.runner.run(bin, &owned, None).await.map_err(|e| {
            HostError::internal(
                "storage_cmd_spawn",
                format!("Failed executing {bin} {}: {e}", args.join(" ")),
                false,
            )
        })?;
        if !output.success() {
            return Err(HostError::internal(
                "storage_cmd_failed",
                format!(
                    "{bin} {} failed (exit {}): {}",
                    args.join(" "),
                    output.status_code,
                    output.stderr_lossy().trim()
                ),
                false,
            ));
        }
        Ok(output)
    }
}

pub fn lv_name(sandbox_id: &str) -> String {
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
