#![cfg_attr(windows, windows_subsystem = "windows")]

use cielon_cli::{Engines, Launch};

fn main() -> anyhow::Result<()> {
    // SAFETY: first operation in main, before spawning any workers.
    #[cfg(feature = "community")]
    unsafe { cielon_cli::init_community(); }
    #[cfg(target_os = "macos")]
    if std::env::args().nth(1).as_deref() == Some("--keychain-update-helper") {
        std::process::exit(cielon_engine::agent_accounts::run_keychain_update_helper());
    }
    if let Some(result) = cielon_mcp::cli::try_fast_path() {
        return result;
    }
    match std::env::args().nth(1).as_deref() {
        Some("--noop-browser") => Ok(()),
        Some("mcp-proxy") => cielon_mcp::proxy::run(),
        Some("--version" | "-V") => {
            println!("cielon-engine {}", cielon_update::current_version());
            Ok(())
        }
        Some("--build-id") => {
            println!("{}", cielon_engine::build_id());
            Ok(())
        }
        Some("--builtin-plugins-digest") => {
            println!("{}", cielon_engine::builtin_plugins_digest());
            Ok(())
        }
        None => cielon_app::background::run(),
        Some(_) => match cielon_cli::run(cielon_update::current_version(), Engines::InProcess) {
            Launch::Done(result) => result,
            Launch::Engine(command) => cielon_app::run_engine_command(command),
            Launch::Window { .. } => {
                anyhow::bail!("cielon-engine has no window: open the Cielon app")
            }
            #[cfg(target_os = "linux")]
            Launch::Appshot => anyhow::bail!("cielon-engine has no window: open the Cielon app"),
        },
    }
}
