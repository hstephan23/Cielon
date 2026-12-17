#![cfg_attr(windows, windows_subsystem = "windows")]

use zeron_cli::{Engines, Launch};

fn main() -> anyhow::Result<()> {
    // SAFETY: first operation in main, before spawning any workers.
    #[cfg(feature = "community")]
    unsafe { zeron_cli::init_community(); }
    #[cfg(target_os = "macos")]
    if std::env::args().nth(1).as_deref() == Some("--keychain-update-helper") {
        std::process::exit(zeron_engine::agent_accounts::run_keychain_update_helper());
    }
    if let Some(result) = zeron_mcp::cli::try_fast_path() {
        return result;
    }
    match std::env::args().nth(1).as_deref() {
        Some("--noop-browser") => Ok(()),
        Some("mcp-proxy") => zeron_mcp::proxy::run(),
        Some("--version" | "-V") => {
            println!("cielon-engine {}", zeron_update::current_version());
            Ok(())
        }
        Some("--build-id") => {
            println!("{}", zeron_engine::build_id());
            Ok(())
        }
        Some("--builtin-plugins-digest") => {
            println!("{}", zeron_engine::builtin_plugins_digest());
            Ok(())
        }
        None => zeron_app::background::run(),
        Some(_) => match zeron_cli::run(zeron_update::current_version(), Engines::InProcess) {
            Launch::Done(result) => result,
            Launch::Engine(command) => zeron_app::run_engine_command(command),
            Launch::Window { .. } => {
                anyhow::bail!("cielon-engine has no window: open the Cielon app")
            }
            #[cfg(target_os = "linux")]
            Launch::Appshot => anyhow::bail!("cielon-engine has no window: open the Cielon app"),
        },
    }
}
