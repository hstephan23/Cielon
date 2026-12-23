#[cfg(target_os = "macos")]
pub mod allocator;
pub mod auth_cli;
pub mod background;
pub mod crash;
pub mod engine_commands;
pub mod ipc_cli;
pub mod mcp_cli;
pub mod navigator_cli;
pub mod plugin_cli;
pub mod team_cli;

pub use engine_commands::run_engine_command;
pub use cielon_cli::{
    DEFAULT_EDGE_URL, DEFAULT_WORKOS_CLIENT_ID, auth_mode_from_env, edge_url_from_env,
    init_logging, long_running_setup, open_log_file, paths, workos_client_id_from_env,
};

#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOC: allocator::Allocator = allocator::Allocator;

pub fn engine_config_from_env() -> cielon_engine::EngineConfig {
    #[cfg(target_os = "macos")]
    cielon_engine::heap::set_trim(allocator::trim);
    let edge_token = if cfg!(feature = "community") { None } else { std::env::var("CIELON_EDGE_TOKEN").ok().filter(|t| !t.is_empty()) };
    let org_id = cielon_cli::selected_org()
        .map(str::to_owned)
        .or_else(|| {
            std::env::var("CIELON_ORG_ID")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        });
    let idle_exit_secs = std::env::var("CIELON_IDLE_EXIT_SECS")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("ZERON_IDLE_EXIT_SECS").ok())
        .and_then(|s| s.trim().parse::<u64>().ok());
    let auth_mode = auth_mode_from_env(&edge_token)
        .as_deref()
        .and_then(cielon_engine::AuthMode::parse);
    cielon_engine::EngineConfig {
        data_dir: paths::data_dir(),
        edge_url: edge_url_from_env(),
        ipc_port: cielon_cli::ipc_port_from_env(),
        default_harness: harness_from_env(),
        org_id,
        workos_client_id: workos_client_id_from_env(&edge_token),
        auth_mode,
        edge_token,
        idle_exit_secs,
    }
}

pub fn resolve_ipc_target(
    ipc_port: u16,
    data_dir: &std::path::Path,
) -> anyhow::Result<(u16, Option<std::path::PathBuf>, std::path::PathBuf)> {
    let explicit_org = cielon_cli::selected_org().map(str::to_owned).or_else(|| {
        std::env::var("CIELON_ORG_ID")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    });
    if let Some(org_id) = explicit_org {
        if let Some(desc) = cielon_cli::find_org_descriptor(data_dir, &org_id) {
            let token_dir = desc
                .ipc_token_file
                .parent()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_else(|| data_dir.to_path_buf());
            return Ok((desc.port, Some(desc.ipc_token_file), token_dir));
        }
        if cielon_cli::selected_org().is_some() {
            anyhow::bail!("no active Cielon engine found for organization '{org_id}'");
        }
    }
    if let Some(active) = cielon_cli::list_active_descriptors(data_dir)
        .into_iter()
        .find(|d| d.port == ipc_port)
    {
        let token_dir = active
            .ipc_token_file
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| data_dir.to_path_buf());
        return Ok((active.port, Some(active.ipc_token_file), token_dir));
    }
    Ok((ipc_port, None, data_dir.to_path_buf()))
}

pub(crate) async fn connect_configured_ipc(
    ipc_port: u16,
    data_dir: &std::path::Path,
) -> anyhow::Result<cielon_rpc::RpcClient> {
    let (port, token_file, token_dir) = resolve_ipc_target(ipc_port, data_dir)?;
    cielon_rpc::connect_ipc_with_token_file(port, token_file.as_deref(), Some(&token_dir))
        .await
        .map_err(|e| anyhow::anyhow!("no engine listening on 127.0.0.1:{port} ({e})"))
}

pub fn harness_from_env() -> cielon_engine::HarnessId {
    let raw = std::env::var("CIELON_HARNESS")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("ZERON_HARNESS").ok());
    match raw.as_deref().map(str::trim) {
        Some("mock") => cielon_engine::HarnessId::Mock,
        Some("codex") => cielon_engine::HarnessId::Codex,
        Some("cursor") => cielon_engine::HarnessId::Cursor,
        Some("devin") => cielon_engine::HarnessId::Devin,
        Some("grok") => cielon_engine::HarnessId::Grok,
        Some("hermes") => cielon_engine::HarnessId::Hermes,
        Some("pi") => cielon_engine::HarnessId::Pi,
        Some("omp") => cielon_engine::HarnessId::Omp,
        Some("antigravity") => cielon_engine::HarnessId::Antigravity,
        Some("muse") => cielon_engine::HarnessId::Muse,
        _ => cielon_engine::HarnessId::ClaudeCode,
    }
}

pub fn run_mcp() -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let mut config = cielon_mcp::McpConfig::from_env();
    let base_dir = config.data_dir.clone().unwrap_or_else(paths::data_dir);
    let (port, token_file, token_dir) = resolve_ipc_target(config.ipc_port, &base_dir)?;
    config.ipc_port = port;
    config.data_dir = if token_file.is_some() {
        Some(token_dir)
    } else {
        Some(base_dir)
    };
    runtime.block_on(cielon_mcp::run(config))
}
