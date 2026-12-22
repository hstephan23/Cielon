use cielon_cli::{Engines, Launch};

fn main() -> anyhow::Result<()> {
    // SAFETY: first operation in main, before spawning any workers.
    #[cfg(feature = "community")]
    unsafe { cielon_cli::init_community(); }
    #[cfg(target_os = "macos")]
    if std::env::args().nth(1).as_deref() == Some("--keychain-update-helper") {
        std::process::exit(cielon_engine::agent_accounts::run_keychain_update_helper());
    }
    if std::env::args().nth(1).as_deref() == Some("--builtin-plugins-digest") {
        println!("{}", cielon_engine::builtin_plugins_digest());
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("mcp-proxy") {
        return cielon_mcp::proxy::run();
    }
    if let Some(result) = cielon_mcp::cli::try_fast_path() {
        return result;
    }
    match cielon_cli::run(cielon_update::current_version(), Engines::InProcess) {
        Launch::Done(result) => result,
        Launch::Engine(command) => cielon_app::run_engine_command(command),
        #[cfg(target_os = "linux")]
        Launch::Appshot => anyhow::bail!("Appshots are the desktop app's: open Cielon and use its shortcut"),
        Launch::Window { .. } => anyhow::bail!(
            "this `cielon` has no window: open the Cielon app, or run `cielon headless` for the engine alone"
        ),
    }
}
