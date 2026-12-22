pub mod cli;
pub mod http;
mod jsonrpc;
pub mod pool;
pub mod proxy;
mod tools;
mod transcript;
mod cielon;

pub use http::{ExternalMcpProxy, ExternalProxyRequest, ExternalProxyResponse};
pub use jsonrpc::{cli_instructions, serve_stdio};
pub use pool::{
    ExternalMcpPool, PoolFuture, PooledCallResult, PooledServerInfo, PooledToolSchema,
    PooledToolSummary,
};
pub use tools::{
    AuthenticatedToolDispatch, BlockingWaitObserver, ListedTool, ToolDef, ToolDispatchObserver,
    Tools,
};
pub use transcript::{RenderOptions, RenderedMessage, render_entries};
pub use cielon::{Delegation, Origin, Zeron};

pub const DEFAULT_IPC_PORT: u16 = 27684;
const SELFHOST_IPC_PORT: u16 = 27664;
const COMMUNITY_IPC_PORT: u16 = 27674;

#[derive(Debug, Clone)]
pub struct McpConfig {
    pub ipc_port: u16,
    pub data_dir: Option<std::path::PathBuf>,
    pub origin: Origin,
}

fn resolve_ipc_port(
    port_env: Option<&str>,
    data_dir: Option<&std::path::Path>,
    default_port: Option<u16>,
) -> u16 {
    if let Some(port) = port_env
        .and_then(|p| p.trim().parse::<u16>().ok())
        .filter(|&p| p != 0)
    {
        return port;
    }
    if let Some(port) = default_port.filter(|&p| p != 0) {
        return port;
    }
    match data_dir.and_then(|d| d.file_name()).and_then(|n| n.to_str()) {
        Some(".cielon" | "Cielon Selfhost") => SELFHOST_IPC_PORT,
        Some(".cielon-community" | "Cielon Community") => COMMUNITY_IPC_PORT,
        _ => DEFAULT_IPC_PORT,
    }
}

impl McpConfig {
    pub fn from_env() -> Self {
        let data_dir = std::env::var_os("CIELON_DATA_DIR")
            .filter(|dir| !dir.is_empty())
            .map(std::path::PathBuf::from);
        let ipc_port = resolve_ipc_port(
            std::env::var("CIELON_IPC_PORT").ok().as_deref(),
            data_dir.as_deref(),
            None,
        );
        Self {
            ipc_port,
            data_dir,
            origin: Origin::from_env(),
        }
    }

    pub fn from_env_with_default_port(default_port: u16) -> Self {
        let data_dir = std::env::var_os("CIELON_DATA_DIR")
            .filter(|dir| !dir.is_empty())
            .map(std::path::PathBuf::from);
        let ipc_port = resolve_ipc_port(
            std::env::var("CIELON_IPC_PORT").ok().as_deref(),
            data_dir.as_deref(),
            Some(default_port),
        );
        Self {
            ipc_port,
            data_dir,
            origin: Origin::from_env(),
        }
    }
}

pub async fn run(config: McpConfig) -> anyhow::Result<()> {
    let zeron = Zeron::new(config.ipc_port, config.data_dir, config.origin);
    let tools = Tools::new(std::sync::Arc::new(zeron));
    serve_stdio(std::sync::Arc::new(tools)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn resolve_ipc_port_respects_env_default_and_edition_data_dir() {
        assert_eq!(resolve_ipc_port(Some(" 31000 "), None, None), 31000);
        assert_eq!(resolve_ipc_port(Some("0"), None, None), DEFAULT_IPC_PORT);
        assert_eq!(resolve_ipc_port(Some(""), None, Some(SELFHOST_IPC_PORT)), SELFHOST_IPC_PORT);
        assert_eq!(
            resolve_ipc_port(None, Some(Path::new("/Users/ada/.cielon")), None),
            SELFHOST_IPC_PORT
        );
        assert_eq!(
            resolve_ipc_port(None, Some(Path::new("/Users/ada/.cielon-community")), None),
            COMMUNITY_IPC_PORT
        );
        assert_eq!(
            resolve_ipc_port(None, Some(Path::new("/Users/ada/.cielon-app")), None),
            DEFAULT_IPC_PORT
        );
    }
}
