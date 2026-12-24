use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

use cielon_microvm_host::config::{BackendMode, HostConfig, StorageMode};
use cielon_microvm_host::manager::SandboxManager;
use cielon_microvm_host::server;

#[derive(Debug, Parser)]
#[command(
    name = "cielon-microvm-host",
    about = "Firecracker KVM microVM host daemon for Cielon Cloud on GCP"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Run the authenticated Firecracker microVM host HTTP server.
    Serve(Box<ServeArgs>),
    /// Check host prerequisites (/dev/kvm, firecracker binary, kernel, base rootfs).
    Check(CheckArgs),
}

#[derive(Debug, Parser)]
struct ServeArgs {
    #[arg(long)]
    host_id: Option<String>,
    #[arg(long)]
    bind: Option<SocketAddr>,
    #[arg(long)]
    auth_secret: Option<String>,
    #[arg(long)]
    data_dir: Option<PathBuf>,
    #[arg(long)]
    kernel: Option<PathBuf>,
    #[arg(long)]
    rootfs: Option<PathBuf>,
    #[arg(long)]
    firecracker_bin: Option<PathBuf>,
    #[arg(long)]
    jailer_bin: Option<PathBuf>,
    #[arg(long)]
    jailer_uid: Option<u32>,
    #[arg(long)]
    jailer_gid: Option<u32>,
    #[arg(long)]
    storage: Option<String>,
    #[arg(long)]
    lvm_vg: Option<String>,
    #[arg(long)]
    lvm_thin_pool: Option<String>,
    #[arg(long)]
    lvm_base_lv: Option<String>,
    #[arg(long)]
    uplink_iface: Option<String>,
    #[arg(long)]
    enable_network: Option<bool>,
    #[arg(long)]
    backend: Option<String>,
    #[arg(long)]
    max_running_vms: Option<usize>,
    #[arg(long)]
    max_vcpus: Option<u32>,
    #[arg(long)]
    max_memory_mib: Option<u32>,
    #[arg(long)]
    dns: Option<String>,
    #[arg(long)]
    extra_boot_args: Option<String>,
}

#[derive(Debug, Parser)]
struct CheckArgs {
    #[arg(long)]
    firecracker_bin: Option<PathBuf>,
    #[arg(long)]
    kernel: Option<PathBuf>,
    #[arg(long)]
    rootfs: Option<PathBuf>,
}

fn env_str(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn opt_str(arg: Option<String>, env_key: &str, default: &str) -> String {
    arg.or_else(|| env_str(env_key))
        .unwrap_or_else(|| default.to_string())
}

fn opt_path(arg: Option<PathBuf>, env_key: &str, default: &str) -> PathBuf {
    arg.or_else(|| env_str(env_key).map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(default))
}

fn opt_parse<T: std::str::FromStr>(arg: Option<T>, env_key: &str, default: T) -> anyhow::Result<T>
where
    T::Err: std::fmt::Display,
{
    if let Some(v) = arg {
        return Ok(v);
    }
    if let Some(raw) = env_str(env_key) {
        return raw
            .parse::<T>()
            .map_err(|e| anyhow::anyhow!("invalid {env_key}='{raw}': {e}"));
    }
    Ok(default)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    match cli.command {
        Commands::Check(args) => run_check(args),
        Commands::Serve(args) => {
            let args = *args;
            let auth_secret = args
                .auth_secret
                .or_else(|| env_str("GCP_MICROVM_AUTH_SECRET"))
                .unwrap_or_default();
            if auth_secret.trim().is_empty() {
                anyhow::bail!(
                    "GCP_MICROVM_AUTH_SECRET (or --auth-secret) must be set and non-empty"
                );
            }

            let storage_mode =
                StorageMode::parse(&opt_str(args.storage, "CIELON_MICROVM_STORAGE", "lvm-thin"))?;
            let backend_mode = BackendMode::parse(&opt_str(
                args.backend,
                "CIELON_MICROVM_BACKEND",
                "firecracker",
            ))?;
            let bind = opt_parse(
                args.bind,
                "CIELON_MICROVM_BIND",
                "127.0.0.1:8788".parse::<SocketAddr>()?,
            )?;
            let enable_network =
                opt_parse(args.enable_network, "CIELON_MICROVM_ENABLE_NETWORK", true)?;
            let dns_raw = opt_str(args.dns, "CIELON_MICROVM_DNS", "1.1.1.1,8.8.8.8");
            let dns_servers = dns_raw
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();

            let cfg = HostConfig {
                host_id: opt_str(args.host_id, "CIELON_MICROVM_HOST_ID", "gcp-microvm-1"),
                bind,
                auth_secret,
                data_dir: opt_path(
                    args.data_dir,
                    "CIELON_MICROVM_DATA_DIR",
                    "/var/lib/cielon-microvm",
                ),
                kernel_path: opt_path(
                    args.kernel,
                    "CIELON_MICROVM_KERNEL",
                    "/var/lib/cielon-microvm/images/vmlinux",
                ),
                base_rootfs_path: opt_path(
                    args.rootfs,
                    "CIELON_MICROVM_ROOTFS",
                    "/var/lib/cielon-microvm/images/rootfs.ext4",
                ),
                firecracker_bin: opt_path(
                    args.firecracker_bin,
                    "CIELON_MICROVM_FIRECRACKER_BIN",
                    "/usr/local/bin/firecracker",
                ),
                jailer_bin: args
                    .jailer_bin
                    .or_else(|| env_str("CIELON_MICROVM_JAILER_BIN").map(PathBuf::from)),
                jailer_uid: opt_parse(args.jailer_uid, "CIELON_MICROVM_JAILER_UID", 1000)?,
                jailer_gid: opt_parse(args.jailer_gid, "CIELON_MICROVM_JAILER_GID", 1000)?,
                storage_mode,
                lvm_vg: opt_str(args.lvm_vg, "CIELON_MICROVM_LVM_VG", "cielon-vg"),
                lvm_thin_pool: opt_str(args.lvm_thin_pool, "CIELON_MICROVM_LVM_POOL", "thinpool"),
                lvm_base_lv: opt_str(
                    args.lvm_base_lv,
                    "CIELON_MICROVM_LVM_BASE_LV",
                    "rootfs-base",
                ),
                uplink_iface: opt_str(args.uplink_iface, "CIELON_MICROVM_UPLINK", "ens4"),
                enable_network_setup: enable_network && backend_mode == BackendMode::Firecracker,
                backend_mode,
                max_running_vms: opt_parse(args.max_running_vms, "CIELON_MICROVM_MAX_VMS", 24)?,
                max_vcpus: opt_parse(args.max_vcpus, "CIELON_MICROVM_MAX_VCPUS", 64)?,
                max_memory_mib: opt_parse(
                    args.max_memory_mib,
                    "CIELON_MICROVM_MAX_MEMORY_MIB",
                    57_344,
                )?,
                dns_servers,
                extra_boot_args: opt_str(
                    args.extra_boot_args,
                    "CIELON_MICROVM_EXTRA_BOOT_ARGS",
                    "",
                ),
            };

            let manager = Arc::new(
                SandboxManager::new(cfg).context("failed initializing microVM sandbox manager")?,
            );
            manager
                .init_host()
                .await
                .context("failed initializing microVM host environment")?;

            server::serve(manager).await
        }
    }
}

fn run_check(args: CheckArgs) -> anyhow::Result<()> {
    let checks: [(&str, PathBuf); 4] = [
        ("/dev/kvm", PathBuf::from("/dev/kvm")),
        (
            "firecracker binary",
            opt_path(
                args.firecracker_bin,
                "CIELON_MICROVM_FIRECRACKER_BIN",
                "/usr/local/bin/firecracker",
            ),
        ),
        (
            "guest kernel (vmlinux)",
            opt_path(
                args.kernel,
                "CIELON_MICROVM_KERNEL",
                "/var/lib/cielon-microvm/images/vmlinux",
            ),
        ),
        (
            "base rootfs image",
            opt_path(
                args.rootfs,
                "CIELON_MICROVM_ROOTFS",
                "/var/lib/cielon-microvm/images/rootfs.ext4",
            ),
        ),
    ];
    let mut failed = false;
    for (label, path) in checks {
        if path.exists() {
            println!("[ok]      {label}: {}", path.display());
        } else {
            println!("[missing] {label}: {}", path.display());
            failed = true;
        }
    }
    if failed {
        anyhow::bail!("one or more microVM host prerequisites are missing");
    }
    Ok(())
}
