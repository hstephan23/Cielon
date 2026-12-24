#[cfg(all(feature = "community", feature = "selfhost"))]
compile_error!("features `community` and `selfhost` are mutually exclusive");

#[cfg(feature = "community")]
fn should_preserve_installed_at(
    exe: Option<&std::path::Path>,
    installed_at: Option<&std::ffi::OsStr>,
) -> bool {
    exe.is_some_and(|exe| cielon_update::is_valid_trial_installed_at(exe, installed_at))
}

/// Pin the environment inherited by subprocesses including the MCP fast path.
/// # Safety
/// Call before any threads are started, at the beginning of main.
#[cfg(feature = "community")]
pub unsafe fn init_community() {
    let profile = paths::data_dir();
    assert!(profile.is_absolute() && !profile.is_symlink(), "Community needs its own local profile");
    let managed_child = env::is_managed_community_child_env(
        std::env::var_os("CIELON_MANAGED_ENGINE").as_deref(),
        std::env::var_os("CIELON_DATA_DIR").as_deref(),
        &profile,
    );
    let preserve_org = managed_child
        && std::env::var("CIELON_ORG_ID")
            .ok()
            .is_some_and(|v| !v.trim().is_empty());
    let preserve_edge = managed_child
        && std::env::var("CIELON_EDGE_URL")
            .ok()
            .is_some_and(|raw| env::is_valid_community_edge(raw.trim()));
    let preserve_installed_at = should_preserve_installed_at(
        std::env::current_exe().ok().as_deref(),
        std::env::var_os("CIELON_INSTALLED_AT").as_deref(),
    );
    unsafe {
        for key in ["CIELON_EDGE_TOKEN", "CIELON_WORKOS_CLIENT_ID", "CIELON_RELEASES_URL",
                    "CIELON_USER_ID", "CIELON_WORKOS_API_BASE", "CIELON_CALLBACK_PORT",
                    "CIELON_SERVICE_UNIT", "CIELON_WORKTREES_DIR", "CIELON_ADAPTERS_DIR",
                    "ZERON_EDGE_TOKEN", "ZERON_ORG_ID", "ZERON_USER_ID", "ZERON_CALLBACK_PORT",
                    "ZERON_WORKOS_API_BASE", "ZERON_WORKOS_CLIENT_ID", "ZERON_AUTH_MODE", "CIELON_ZGX_ENGINE_DATA",
                    "CIELON_ZGX_ENGINE_PORT", "ZERON_ZGX_EDGE", "ZERON_ZGX_WORKOS_CLIENT",
                    "CIELON_ZGX_ENGINE_BIN", "CIELON_IPC_TOKEN_FILE", "CIELON_IPC_TOKEN",
                    "ZERON_RELEASE_BASE", "ZERON_ZGX_STEP"] {
            std::env::remove_var(key);
        }
        if !preserve_installed_at {
            std::env::remove_var("CIELON_INSTALLED_AT");
        }
        if !managed_child {
            std::env::remove_var("CIELON_MANAGED_ENGINE");
        }
        if !preserve_edge {
            std::env::remove_var("CIELON_EDGE_URL");
        }
        if !preserve_org {
            std::env::remove_var("CIELON_ORG_ID");
            std::env::set_var("CIELON_IPC_PORT", DEFAULT_IPC_PORT.to_string());
        }
        std::env::set_var("CIELON_AUTH_MODE", "native");
        std::env::set_var("CIELON_DATA_DIR", profile);
        std::env::remove_var("ZERON_EDGE_URL");
        std::env::set_var("CIELON_DISABLE_ERROR_REPORTING", "1");
        std::env::set_var("ZERON_DISABLE_ERROR_REPORTING", "1");
    }
}

pub mod daemon;
mod env;
pub mod logging;
pub mod paths;
pub mod update_cli;

use clap::{CommandFactory as _, FromArgMatches as _, Parser, Subcommand};

pub use env::{
    DEFAULT_CALLBACK_PORT, DEFAULT_EDGE_URL, DEFAULT_IPC_PORT, DEFAULT_WORKOS_CLIENT_ID,
    auth_mode_from_env, edge_url_from_env, ipc_port_from, ipc_port_from_env,
    validate_remote_url, workos_client_id_from_env,
};
pub use logging::{
    ErrorLogRecord, RotatingLog, init_logging, long_running_setup, open_log_file,
    set_error_log_sink, should_capture_error_log,
};

pub use cielon_launch::{EngineDescriptor, any_profile_held, list_active_descriptors};

static SELECTED_ORG: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();

/// `--org <ORG_ID>` passed on the CLI, if any.
pub fn selected_org() -> Option<&'static str> {
    SELECTED_ORG.get().and_then(|value| value.as_deref())
}

/// Find an active (flock-held) daemon descriptor matching `org_id` (or its sanitized folder name).
pub fn find_org_descriptor(
    data_dir: &std::path::Path,
    org_id: &str,
) -> Option<cielon_launch::EngineDescriptor> {
    let active = cielon_launch::list_active_descriptors(data_dir);
    if let Some(exact) = active
        .iter()
        .find(|desc| desc.org_id.as_deref() == Some(org_id))
    {
        return Some(exact.clone());
    }
    let sanitized = cielon_launch::sanitize_path_id(org_id);
    active.into_iter().find(|desc| {
        desc.org_id
            .as_deref()
            .is_some_and(|id| cielon_launch::sanitize_path_id(id) == sanitized)
            || desc.ipc_token_file.parent().is_some_and(|profile_dir| {
                profile_dir
                    .parent()
                    .and_then(|org_dir| org_dir.file_name())
                    .and_then(|name| name.to_str())
                    == Some(sanitized.as_str())
            })
    })
}

#[derive(Parser)]
#[command(
    name = "cielon",
    version,
    about = "Multi-device controller for coding agents"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    #[arg(
        long,
        global = true,
        value_name = "ORG_ID",
        value_parser = non_empty,
        help = "Target a specific organization engine."
    )]
    org: Option<String>,
    #[arg(value_name = "URL", help = "Open a Cielon conversation URL.")]
    open_url: Option<String>,
    #[arg(
        long,
        help = "Open with Cielon's own interface, whatever template is in use (as holding Alt, or ⌥ on a Mac, as Cielon opens does)."
    )]
    safe_mode: bool,
    #[cfg(windows)]
    #[arg(long, hide = true)]
    wait_for_exit: Option<u32>,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Run the engine without a UI (local-only unless a saved session enables sync).")]
    Headless,
    #[command(
        hide = true,
        about = "The desktop app's background engine (`cielon-engine` where it ships separately): started by the app, it keeps sessions running with the app closed."
    )]
    Engine,
    #[command(about = "Sign in and enable sync on the next engine start.")]
    Login,
    #[command(about = "Remove the saved session and return to local-only on the next start.")]
    Logout,
    #[command(about = "Create, join, and manage accountless teams and shareable invite links.")]
    Team {
        #[command(subcommand)]
        command: TeamCommand,
    },
    #[command(about = "Inspect and manage your local cryptographic Cielon identity, recovery key, and devices.")]
    Identity {
        #[command(subcommand)]
        command: IdentityCommand,
    },
    #[command(about = "Pair another device with your Cielon identity (E2EE) or sync encrypted team bookmarks.")]
    Pair {
        #[command(subcommand)]
        command: PairCommand,
    },
    #[command(about = "Show workspace mode, optional auth, and engine status.")]
    Status,
    #[command(
        about = "Live sync introspection from the running engine: per-room connection state, last pushed-frame/ack ages, rejoin/probe/resync counters."
    )]
    Sync,
    #[command(
        hide = true,
        about = "Cloud sleep handshake: ask the running engine to start no new work. Exits 0 when quiesced, 75 when busy (a turn in flight, a message waiting) — the edge then keeps the machine awake."
    )]
    Quiesce,
    #[cfg(target_os = "linux")]
    #[command(about = "Trigger an Appshot in the running headed instance (desktop shortcut fallback).")]
    Appshot,
    #[command(
        about = "Serve the Cielon MCP (Model Context Protocol) server on stdin/stdout, proxying to the running engine's IPC. Agents use it to create, read, and message chats. Logs go to stderr; stdout is the protocol.",
        long_about = "Serve the Cielon MCP (Model Context Protocol) server on stdin/stdout, proxying to the running engine's IPC. Agents use it to create, read, and message chats. Logs go to stderr; stdout is the protocol.\n\nWith a subcommand, manage the other MCP servers Cielon gives agents (Linear, Notion, your own…) through the running Cielon, as Settings → MCP does."
    )]
    Mcp {
        #[command(subcommand)]
        command: Option<McpCommand>,
    },
    #[command(
        about = "Call Cielon's own agent tools statelessly (`list`, `schema`, `call`) from an agent shell using `CIELON_RUN_FILE` (or `CIELON_MCP_URL` + token)."
    )]
    Tool {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    #[command(about = "Make, sign, check and list plugins (through the running Cielon).")]
    Plugin {
        #[command(subcommand)]
        command: PluginCommand,
    },
    #[command(
        about = "List, make, use and delete templates: whole replacements of Cielon's interface (through the running Cielon). `cielon template use cielon` puts Cielon's own back."
    )]
    Template {
        #[command(subcommand)]
        command: TemplateCommand,
    },
    #[command(about = "Manage `cielon headless` as a background service (launchd / systemd --user).")]
    Daemon {
        #[command(subcommand)]
        command: DaemonCommand,
    },
    #[command(
        about = "Check for a newer release and apply it (download → verify → swap → service restart). `--check` only reports (exits 1 when one is available)."
    )]
    Update {
        #[arg(long)]
        check: bool,
    },
    #[command(
        name = "update-watchdog",
        hide = true,
        about = "Watches a new version while it proves itself after an update: started by the old version just before it hands over."
    )]
    UpdateWatchdog,
    #[command(
        about = "Start, inspect, continue, or stop Cielon Navigator missions from the command line."
    )]
    Navigator {
        #[command(subcommand)]
        command: NavigatorCommand,
    },
    #[command(
        name = "discover-models",
        hide = true,
        about = "An agent's models, discovered now with the credentials this process's environment points it at, as JSON on stdout: what a Cloud sign-in on this computer keeps as the new account's (started by the engine)."
    )]
    DiscoverModels {
        #[arg(help = "The agent (`antigravity`, `grok`, …).")]
        harness: String,
    },
}

#[derive(Subcommand, Debug, PartialEq)]
pub enum NavigatorCommand {
    #[command(about = "Start a new Navigator mission against a project or folder.")]
    Start {
        #[arg(long, help = "Project space id.")]
        project: Option<String>,
        #[arg(long, help = "Working directory (defaults to current directory).")]
        cwd: Option<String>,
        #[arg(long, alias = "crew", help = "Fleet preset id (auto-crew, cross-review, cloud-parallel, or custom).")]
        fleet: Option<String>,
        #[arg(long, help = "Worker access mode (supervised, auto-accept-edits, auto, full-access).")]
        worker_access: Option<String>,
        #[arg(long, help = "Require an independent cross-harness Reviewer before landing.")]
        reviewer: bool,
        #[arg(long, help = "Override Navigator driver harness (claude-code, codex, antigravity, ...).")]
        harness: Option<String>,
        #[arg(long, help = "Override Navigator driver model id.")]
        model: Option<String>,
        #[arg(long, help = "Print as JSON.")]
        json: bool,
        #[arg(value_parser = non_empty, help = "The mission goal to hand to Navigator.")]
        goal: String,
    },
    #[command(about = "Show a Navigator chat's live Mission Board.")]
    Status {
        #[arg(value_parser = non_empty, help = "Navigator chat id.")]
        chat: String,
        #[arg(long, help = "Print as JSON.")]
        json: bool,
    },
    #[command(about = "Resume a Navigator paused by a guardrail, optionally extending limits.")]
    Continue {
        #[arg(value_parser = non_empty, help = "Navigator chat id.")]
        chat: String,
        #[arg(long, help = "Add extra fix retry waves per task.")]
        extra_retries: Option<u32>,
        #[arg(long, help = "Add extra soft USD budget.")]
        extra_budget: Option<f64>,
        #[arg(long, help = "Optional note passed to Navigator on resume.")]
        note: Option<String>,
    },
    #[command(about = "Stop a Navigator chat and cascade-interrupt its active worker fleet.")]
    Stop {
        #[arg(value_parser = non_empty, help = "Navigator chat id.")]
        chat: String,
    },
    #[command(
        visible_alias = "crew",
        about = "Inspect active Fleet Presets, connected harnesses, and rate-limit headroom."
    )]
    Fleet {
        #[arg(long, help = "Optional Navigator chat id.")]
        chat: Option<String>,
        #[arg(long, help = "Print as JSON.")]
        json: bool,
    },
}

#[derive(Subcommand, Debug, PartialEq)]
pub enum TeamCommand {
    #[command(about = "List teams saved in your local workspace registry.")]
    List {
        #[arg(long, help = "Print as JSON.")]
        json: bool,
    },
    #[command(about = "Create a new accountless team on the default or a custom self-hosted Edge.")]
    Create {
        #[arg(value_parser = non_empty, help = "The team's display name.")]
        name: String,
        #[arg(long, value_parser = remote_url, help = "Custom Edge server URL (defaults to Cielon Edge).")]
        edge: Option<String>,
        #[arg(long, value_name = "SECRET", help = "Server join secret for private self-hosted Edges.")]
        server_secret: Option<String>,
        #[arg(long, help = "Print as JSON.")]
        json: bool,
    },
    #[command(about = "Join a team using an invite code (`CLN-...`) or invite link (`cielon://join?...`).")]
    Join {
        #[arg(value_parser = non_empty, help = "Invite code or invite URL.")]
        invite: String,
        #[arg(long, value_parser = remote_url, help = "Custom Edge server URL if joining by bare code.")]
        edge: Option<String>,
        #[arg(long, value_parser = non_empty, help = "Display name to show teammates.")]
        name: Option<String>,
        #[arg(long, help = "Only preview the team invite without joining.")]
        preview: bool,
        #[arg(long, help = "Print as JSON.")]
        json: bool,
    },
    #[command(about = "Create a shareable invite link and code for a team.")]
    Invite {
        #[arg(value_parser = non_empty, help = "Team organization ID (`org_...`).")]
        org_id: String,
        #[arg(long, value_parser = remote_url, help = "Override Edge URL for this team.")]
        edge: Option<String>,
        #[arg(long, default_value = "member", help = "Role granted by this invite (`member` or `admin`).")]
        role: String,
        #[arg(long, help = "Maximum number of uses (omit for unlimited).")]
        max_uses: Option<u32>,
        #[arg(long, help = "Expiration in hours (omit for server default 7 days).")]
        expires_hours: Option<f64>,
        #[arg(long, conflicts_with = "expires_hours", help = "Create an invite link that never expires.")]
        never_expires: bool,
        #[arg(long, help = "Require an admin to approve join requests from this invite.")]
        require_approval: bool,
        #[arg(long, help = "Print as JSON.")]
        json: bool,
    },
    #[command(about = "List shareable invite links for a team.")]
    Invites {
        #[arg(value_parser = non_empty, help = "Team organization ID (`org_...`).")]
        org_id: String,
        #[arg(long, value_parser = remote_url, help = "Override Edge URL for this team.")]
        edge: Option<String>,
        #[arg(long, help = "Print as JSON.")]
        json: bool,
    },
    #[command(name = "revoke-invite", about = "Revoke an existing invite link.")]
    RevokeInvite {
        #[arg(value_parser = non_empty, help = "Team organization ID (`org_...`).")]
        org_id: String,
        #[arg(value_parser = non_empty, help = "Invite ID to revoke.")]
        invite_id: String,
        #[arg(long, value_parser = remote_url, help = "Override Edge URL for this team.")]
        edge: Option<String>,
    },
    #[command(about = "List pending join requests for an approval-gated team.")]
    Requests {
        #[arg(value_parser = non_empty, help = "Team organization ID (`org_...`).")]
        org_id: String,
        #[arg(long, value_parser = remote_url, help = "Override Edge URL for this team.")]
        edge: Option<String>,
        #[arg(long, help = "Print as JSON.")]
        json: bool,
    },
    #[command(about = "Approve a pending team join request.")]
    Approve {
        #[arg(value_parser = non_empty, help = "Team organization ID (`org_...`).")]
        org_id: String,
        #[arg(value_parser = non_empty, help = "Join request ID to approve.")]
        request_id: String,
        #[arg(long, value_parser = remote_url, help = "Override Edge URL for this team.")]
        edge: Option<String>,
    },
    #[command(about = "Deny a pending team join request.")]
    Deny {
        #[arg(value_parser = non_empty, help = "Team organization ID (`org_...`).")]
        org_id: String,
        #[arg(value_parser = non_empty, help = "Join request ID to deny.")]
        request_id: String,
        #[arg(long, value_parser = remote_url, help = "Override Edge URL for this team.")]
        edge: Option<String>,
    },
    #[command(about = "Remove a team bookmark from this device's local registry.")]
    Remove {
        #[arg(value_parser = non_empty, help = "Team organization ID (`org_...`).")]
        org_id: String,
    },
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum IdentityCommand {
    #[command(about = "Show your local Cielon identity ID, device ID, key tier, and display name.")]
    Show {
        #[arg(long, help = "Print as JSON.")]
        json: bool,
    },
    #[command(name = "set-name", about = "Set the display name (and optional title) teammates see.")]
    SetName {
        #[arg(value_parser = non_empty, help = "Display name.")]
        name: String,
        #[arg(long, help = "Optional role or title (e.g., \"Staff Engineer\").")]
        title: Option<String>,
    },
    #[command(name = "recovery-key", about = "Export your root Recovery Key (`CLN-REC-...`) for safe backup.")]
    RecoveryKey,
    #[command(about = "Restore your root Cielon identity from a Recovery Key (`CLN-REC-...`).")]
    Restore {
        #[arg(value_parser = non_empty, help = "Recovery Key (`CLN-REC-...`).")]
        recovery_key: String,
    },
    #[command(about = "List devices authorized under your identity on an Edge server.")]
    Devices {
        #[arg(long, value_parser = remote_url, help = "Edge server URL (defaults to Cielon Edge).")]
        edge: Option<String>,
        #[arg(long, help = "Print as JSON.")]
        json: bool,
    },
    #[command(name = "revoke-device", about = "Revoke a lost or old device using your root identity key.")]
    RevokeDevice {
        #[arg(value_parser = non_empty, help = "Device ID to revoke.")]
        device_id: String,
        #[arg(long, value_parser = remote_url, help = "Edge server URL (defaults to Cielon Edge).")]
        edge: Option<String>,
    },
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum PairCommand {
    #[command(about = "Start a pairing session on this primary device to link a new device.")]
    Start {
        #[arg(long, value_parser = remote_url, help = "Edge server URL used for the E2EE pairing rendezvous (defaults to Cielon Edge).")]
        edge: Option<String>,
        #[arg(long, help = "Grant full root-key tier to the new device (allows it to revoke devices and pair others).")]
        full: bool,
        #[arg(long, help = "Automatically approve without prompting once the other device connects.")]
        yes: bool,
        #[arg(long, help = "Print status events as JSON.")]
        json: bool,
    },
    #[command(about = "Join this device to an existing Cielon identity using a short code (`XXXX-XXXX`) or `cielon://pair?...` link.")]
    Join {
        #[arg(value_parser = non_empty, help = "Pairing short code or `cielon://pair?...` URL.")]
        code: String,
        #[arg(long, value_parser = remote_url, help = "Custom Edge server URL if joining by bare short code.")]
        edge: Option<String>,
        #[arg(long, value_parser = non_empty, help = "Friendly name for this device (defaults to hostname).")]
        name: Option<String>,
        #[arg(long, help = "Print as JSON.")]
        json: bool,
    },
    #[command(name = "sync-teams", about = "Sync your E2EE team bookmarks across primary devices holding your root key.")]
    SyncTeams {
        #[arg(long, value_parser = remote_url, help = "Edge server URL (defaults to Cielon Edge).")]
        edge: Option<String>,
        #[arg(long, help = "Print as JSON.")]
        json: bool,
    },
}

#[derive(Subcommand)]
enum DaemonCommand {
    #[command(about = "Install, enable, and start the service (captures CIELON_* env).")]
    Install,
    #[command(about = "Stop and remove the service.")]
    Uninstall,
    #[command(about = "Start the installed service.")]
    Start,
    #[command(about = "Stop the service.")]
    Stop,
    #[command(about = "Restart the service.")]
    Restart,
    #[command(about = "Show the service manager's view of the daemon.")]
    Status,
}

#[derive(Subcommand)]
pub enum PluginCommand {
    #[command(about = "Make a new plugin in Cielon's plugins folder, signed as you.")]
    New {
        #[arg(help = "Its id: lowercase letters, digits and dashes.")]
        id: String,
        #[arg(long, help = "Its name (defaults to the id).")]
        name: Option<String>,
        #[arg(
            long = "permission",
            value_name = "P",
            help = "A permission it asks for (repeat for more)."
        )]
        permissions: Vec<String>,
    },
    #[command(about = "Sign a plugin as you: an id in the plugins folder, or a folder's path.")]
    Sign { target: String },
    #[command(about = "Check a plugin folder's signature and who made it.")]
    Verify { path: String },
    #[command(about = "List the plugins Cielon knows.")]
    List,
    #[command(
        about = "Save a plugin as one signed .cielon-plugin file to share (attach it to a GitHub release, or send it): anyone installs it from that file or its link. Your own plugin is signed again first."
    )]
    Export {
        #[arg(help = "The plugin's id (`cielon plugin list` names them).")]
        id: String,
        #[arg(
            long,
            value_name = "PATH",
            value_parser = absolute_path,
            help = "Where to save it: a folder, or a file ending .cielon-plugin (defaults to Cielon's plugin-exports folder)."
        )]
        to: Option<std::path::PathBuf>,
    },
}

fn absolute_path(text: &str) -> Result<std::path::PathBuf, String> {
    if text.trim().is_empty() {
        return Err("give a path".into());
    }
    std::path::absolute(text).map_err(|e| e.to_string())
}

#[derive(Subcommand)]
pub enum TemplateCommand {
    #[command(about = "List the templates on this device, Cielon's own first.")]
    List,
    #[command(
        about = "Run Cielon's window with a template. `cielon template use cielon` puts Cielon's own back, even with Cielon closed."
    )]
    Use { id: String },
    #[command(about = "Make a new template: a full copy of Cielon's interface to rewrite.")]
    Create {
        #[arg(help = "Its id: lowercase letters, digits and dashes.")]
        id: String,
        #[arg(long, help = "Its name (defaults to the id).")]
        name: Option<String>,
        #[arg(long, help = "A template to start from (defaults to Cielon's own).")]
        from: Option<String>,
    },
    #[command(about = "Show a template's errors, out-of-date files and what it inherits.")]
    Status { id: String },
    #[command(about = "Delete a template (it's set aside in the templates folder's .removed).")]
    Delete { id: String },
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum McpCommand {
    #[command(
        about = "List the servers, by service: each account, the name agents see it by, whether it's signed in and where it's kept. Then the ones there are to add."
    )]
    List {
        #[arg(long, help = "Print the running Cielon's whole list (servers and the ones to add) as JSON.")]
        json: bool,
    },
    #[command(
        about = "Add a server: one of Cielon's by its id (`cielon mcp list` names them), a remote one by its address (`--url`), or one this device runs (`--command`). One that signs in in the browser starts its sign-in."
    )]
    Add(McpAdd),
    #[command(about = "Sign in to a server in the browser (Ctrl-C cancels).")]
    SignIn {
        server: String,
        #[command(flatten)]
        client: McpClientArgs,
    },
    #[command(about = "Sign out of a server, keeping it (sign in again with `sign-in`).")]
    SignOut { server: String },
    #[command(
        about = "Name a server's account (\"Work\"), telling it apart from the service's other accounts, here and to agents. An empty name clears it."
    )]
    Rename { server: String, account: String },
    #[command(about = "Turn a server on: agents get it again.")]
    On { server: String },
    #[command(about = "Turn a server off: agents don't get it until it's on again.")]
    Off { server: String },
    #[command(about = "Remove a server and its sign-in.")]
    Remove {
        server: String,
        #[arg(long, short, help = "Don't ask first.")]
        yes: bool,
    },
    #[command(about = "List connected external MCP servers from an agent run (fast stateless CLI).")]
    Servers {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    #[command(about = "List or search tools on connected external MCP servers (fast stateless CLI).")]
    Tools {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    #[command(about = "Print the full inputSchema for one external MCP tool (fast stateless CLI).")]
    Schema {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    #[command(about = "Call one external MCP tool via the engine pool (fast stateless CLI).")]
    Call {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

#[derive(clap::Args, Debug, PartialEq, Eq)]
#[command(group(clap::ArgGroup::new("server").required(true).args(["preset", "url", "command"])))]
pub struct McpAdd {
    #[arg(value_name = "ID", help = "One of Cielon's servers, by id (`linear`, `notion`, …).")]
    pub preset: Option<String>,
    #[arg(
        long,
        value_parser = remote_url,
        help = "A remote server's address: https://…, or http:// on this computer."
    )]
    pub url: Option<String>,
    #[arg(
        long,
        value_name = "CMD",
        value_parser = non_empty,
        conflicts_with_all = ["auth", "token_env", "client_id"],
        help = "A server this device runs, speaking MCP on its stdin/stdout; its arguments follow `--`."
    )]
    pub command: Option<String>,
    #[arg(
        long,
        value_parser = non_empty,
        required_unless_present = "preset",
        conflicts_with = "preset",
        help = "Its name (`--url` and `--command` servers'; a preset has its own)."
    )]
    pub name: Option<String>,
    #[arg(
        long,
        value_name = "NAME",
        help = "The account's name (\"Work\"): what tells two accounts of one service apart. Needed to add a second account of a service."
    )]
    pub account: Option<String>,
    #[arg(
        long,
        value_enum,
        conflicts_with = "preset",
        help = "How a `--url` server signs in (default: oauth, or bearer with `--token-env`)."
    )]
    pub auth: Option<McpAuth>,
    #[arg(
        long,
        value_name = "VAR",
        help = "The environment variable holding its token, for one that signs in with a bearer token (never on the command line, where other processes and your shell's history would see it)."
    )]
    pub token_env: Option<String>,
    #[arg(
        long = "env",
        value_name = "VAR",
        conflicts_with_all = ["preset", "url"],
        help = "An environment variable of this shell's to hand a `--command` server, with its value now (repeat for more)."
    )]
    pub env: Vec<String>,
    #[command(flatten)]
    pub client: McpClientArgs,
    #[arg(
        last = true,
        value_name = "ARGS",
        conflicts_with_all = ["preset", "url"],
        help = "The `--command` server's arguments."
    )]
    pub args: Vec<String>,
}

#[derive(clap::Args, Debug, PartialEq, Eq, Default)]
pub struct McpClientArgs {
    #[arg(
        long,
        value_name = "ID",
        value_parser = non_empty,
        help = "Your OAuth app's client ID, for a server that signs in only with an app of your own."
    )]
    pub client_id: Option<String>,
    #[arg(
        long,
        value_name = "VAR",
        requires = "client_id",
        help = "The environment variable holding that app's client secret."
    )]
    pub client_secret_env: Option<String>,
}

#[derive(clap::ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpAuth {
    #[value(help = "In the browser (OAuth).")]
    Oauth,
    #[value(help = "With a token (`--token-env`).")]
    Bearer,
    #[value(help = "Not at all.")]
    None,
}

fn remote_url(text: &str) -> Result<String, String> {
    env::validate_remote_url(text)
}

fn non_empty(text: &str) -> Result<String, String> {
    match text.trim() {
        "" => Err("it can't be empty".into()),
        text => Ok(text.to_owned()),
    }
}

pub enum EngineCommand {
    Headless,
    Engine,
    Login,
    Logout,
    Team(TeamCommand),
    Identity(IdentityCommand),
    Pair(PairCommand),
    Status,
    Sync,
    Quiesce,
    Mcp,
    McpServers(McpCommand),
    McpPool(Vec<String>),
    Tool(Vec<String>),
    Plugin(PluginCommand),
    Template(TemplateCommand),
    Navigator(NavigatorCommand),
    DiscoverModels(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engines {
    InProcess,
    Helper,
}

pub enum Launch {
    Done(anyhow::Result<()>),
    Engine(EngineCommand),
    Window { open_url: Option<String>, safe_mode: bool },
    #[cfg(target_os = "linux")]
    Appshot,
}

pub fn command(version: &'static str) -> clap::Command {
    let command = Cli::command().version(version);
    #[cfg(feature = "community")]
    let command = command
        .about(if cfg!(target_os = "macos") {
            "Cielon Community — local coding agents on this Mac"
        } else if cfg!(windows) {
            "Cielon Community — local coding agents on this PC"
        } else {
            "Cielon Community — local coding agents on this computer"
        })
        .mut_subcommand("login", |cmd| cmd.hide(true))
        .mut_subcommand("logout", |cmd| cmd.hide(true))
        .mut_subcommand("sync", |cmd| cmd.hide(true))
        .mut_subcommand("headless", |cmd| cmd.about("Run the Cielon engine without a window."))
        .mut_subcommand("status", |cmd| {
            cmd.about(if cfg!(target_os = "macos") {
                "Show this Mac's workspace, team, and engine status."
            } else if cfg!(windows) {
                "Show this PC's workspace, team, and engine status."
            } else {
                "Show this computer's workspace, team, and engine status."
            })
        });
    command
}

pub fn run(version: &'static str, engines: Engines) -> Launch {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--noop-browser")) {
        return Launch::Done(Ok(()));
    }
    #[cfg(windows)]
    attach_parent_console();
    let cli = match Cli::from_arg_matches(&command(version).get_matches()) {
        Ok(cli) => cli,
        Err(error) => error.exit(),
    };
    #[cfg(feature = "community")]
    if matches!(
        &cli.command,
        Some(Command::Login | Command::Logout | Command::Sync)
    ) {
        return Launch::Done(Err(anyhow::anyhow!(
            "Cielon Community uses accountless teams. Use 'cielon team' or the sidebar org switcher instead of WorkOS login."
        )));
    }
    let _ = SELECTED_ORG.set(cli.org);
    if engines == Engines::Helper && cli.command.as_ref().is_some_and(Command::runs_engine) {
        #[cfg(windows)]
        if matches!(&cli.command, Some(Command::Headless) | Some(Command::Engine)) {
            cielon_update::windows::cleanup_previous_image();
        }
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(error) => return Launch::Done(Err(error.into())),
        };
        let error = cielon_launch::exec_helper(&exe, std::env::args_os().skip(1));
        return Launch::Done(Err(anyhow::anyhow!("couldn't start the engine: {error}")));
    }
    #[cfg(windows)]
    if let Some(pid) = cli.wait_for_exit {
        if let Err(error) = cielon_update::windows::wait_for_exit(pid) {
            return Launch::Done(Err(error));
        }
    } else if matches!(
        &cli.command,
        None | Some(Command::Headless) | Some(Command::Engine)
    ) {
        cielon_update::windows::cleanup_previous_image();
    }
    let long_running = matches!(&cli.command, None | Some(Command::Headless));
    let mode = if cli.command.is_some() {
        "headless"
    } else {
        "headed"
    };
    if !matches!(&cli.command, Some(Command::Engine)) {
        init_logging(
            long_running,
            mode,
            matches!(
                &cli.command,
                Some(
                    Command::Mcp { .. }
                        | Command::Tool { .. }
                        | Command::Plugin { .. }
                        | Command::Template { .. }
                        | Command::Team { .. }
                        | Command::Identity { .. }
                        | Command::Pair { .. }
                        | Command::DiscoverModels { .. }
                )
            ),
        );
    }
    if long_running {
        long_running_setup();
    }

    let engine = |command| match engines {
        Engines::InProcess => Launch::Engine(command),
        Engines::Helper => unreachable!("engine commands run in the helper"),
    };
    match cli.command {
        Some(Command::Headless) => engine(EngineCommand::Headless),
        Some(Command::Engine) => engine(EngineCommand::Engine),
        Some(Command::Login) => engine(EngineCommand::Login),
        Some(Command::Logout) => engine(EngineCommand::Logout),
        Some(Command::Team { command }) => engine(EngineCommand::Team(command)),
        Some(Command::Identity { command }) => engine(EngineCommand::Identity(command)),
        Some(Command::Pair { command }) => engine(EngineCommand::Pair(command)),
        Some(Command::Status) => engine(EngineCommand::Status),
        Some(Command::Sync) => engine(EngineCommand::Sync),
        Some(Command::Quiesce) => engine(EngineCommand::Quiesce),
        Some(Command::Mcp { command: None }) => engine(EngineCommand::Mcp),
        Some(Command::Mcp { command: Some(McpCommand::Servers { args }) }) => {
            let mut full = vec!["servers".to_owned()];
            full.extend(args);
            engine(EngineCommand::McpPool(full))
        }
        Some(Command::Mcp { command: Some(McpCommand::Tools { args }) }) => {
            let mut full = vec!["tools".to_owned()];
            full.extend(args);
            engine(EngineCommand::McpPool(full))
        }
        Some(Command::Mcp { command: Some(McpCommand::Schema { args }) }) => {
            let mut full = vec!["schema".to_owned()];
            full.extend(args);
            engine(EngineCommand::McpPool(full))
        }
        Some(Command::Mcp { command: Some(McpCommand::Call { args }) }) => {
            let mut full = vec!["call".to_owned()];
            full.extend(args);
            engine(EngineCommand::McpPool(full))
        }
        Some(Command::Mcp { command: Some(command) }) => engine(EngineCommand::McpServers(command)),
        Some(Command::Tool { args }) => engine(EngineCommand::Tool(args)),
        Some(Command::DiscoverModels { harness }) => engine(EngineCommand::DiscoverModels(harness)),
        Some(Command::Plugin { command }) => engine(EngineCommand::Plugin(command)),
        Some(Command::Template { command }) => engine(EngineCommand::Template(command)),
        Some(Command::Navigator { command }) => engine(EngineCommand::Navigator(command)),
        #[cfg(target_os = "linux")]
        Some(Command::Appshot) => Launch::Appshot,
        Some(Command::Update { check }) => Launch::Done(
            tokio::runtime::Runtime::new()
                .map_err(anyhow::Error::from)
                .and_then(|runtime| runtime.block_on(update_cli::update(&edge_url_from_env(), check))),
        ),
        Some(Command::UpdateWatchdog) => Launch::Done(cielon_update::transaction::run_watchdog()),
        Some(Command::Daemon { command }) => Launch::Done(match command {
            DaemonCommand::Install => daemon::install(&paths::data_dir()),
            DaemonCommand::Uninstall => daemon::uninstall(),
            DaemonCommand::Start => daemon::start(),
            DaemonCommand::Stop => daemon::stop(),
            DaemonCommand::Restart => daemon::restart(),
            DaemonCommand::Status => daemon::status(),
        }),
        None => Launch::Window {
            open_url: cli.open_url,
            safe_mode: cli.safe_mode,
        },
    }
}

impl Command {
    fn runs_engine(&self) -> bool {
        match self {
            Self::Headless
            | Self::Engine
            | Self::Login
            | Self::Logout
            | Self::Team { .. }
            | Self::Identity { .. }
            | Self::Pair { .. }
            | Self::Status
            | Self::Sync
            | Self::Quiesce
            | Self::Mcp { .. }
            | Self::Tool { .. }
            | Self::Plugin { .. }
            | Self::Template { .. }
            | Self::Navigator { .. }
            | Self::DiscoverModels { .. } => true,
            #[cfg(target_os = "linux")]
            Self::Appshot => false,
            Self::Update { .. } | Self::UpdateWatchdog | Self::Daemon { .. } => false,
        }
    }
}

#[cfg(windows)]
fn attach_parent_console() {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE,
        STD_OUTPUT_HANDLE, SetStdHandle,
    };

    unsafe {
        let saved = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]
            .map(|id| (id, GetStdHandle(id)));
        if AttachConsole(ATTACH_PARENT_PROCESS) != 0 {
            for (id, handle) in saved {
                if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                    SetStdHandle(id, handle);
                }
            }
        }
    }
}

pub fn subcommand_paths(version: &'static str) -> Vec<Vec<String>> {
    fn walk(command: &clap::Command, path: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
        out.push(path.clone());
        for sub in command.get_subcommands() {
            if sub.get_name() == "help" {
                continue;
            }
            path.push(sub.get_name().to_owned());
            walk(sub, path, out);
            path.pop();
        }
    }
    let mut out = Vec::new();
    walk(&command(version), &mut Vec::new(), &mut out);
    out
}

pub fn help_for(version: &'static str, path: &[String]) -> String {
    let argv = std::iter::once("cielon".to_owned())
        .chain(path.iter().cloned())
        .chain(std::iter::once("--help".to_owned()));
    match command(version).try_get_matches_from(argv) {
        Err(help) if help.kind() == clap::error::ErrorKind::DisplayHelp => help.render().to_string(),
        other => panic!("cielon {} --help didn't print help: {other:?}", path.join(" ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_line_is_well_formed() {
        command("0.0.0").debug_assert();
    }

    #[test]
    fn every_subcommand_is_reachable() {
        let paths = subcommand_paths("0.0.0");
        for expected in [
            &["headless"][..],
            &["engine"],
            &["login"],
            &["logout"],
            &["status"],
            &["sync"],
            &["quiesce"],
            &["mcp"],
            &["mcp", "list"],
            &["mcp", "add"],
            &["mcp", "sign-in"],
            &["mcp", "remove"],
            &["plugin", "new"],
            &["plugin", "export"],
            &["template", "use"],
            &["daemon", "install"],
            &["update"],
        ] {
            assert!(
                paths.iter().any(|path| path == expected),
                "{expected:?} missing from {paths:?}"
            );
        }
    }

    #[test]
    fn engine_commands_are_the_ones_that_run_the_engine() {
        let parse = |args: &[&str]| {
            let argv = std::iter::once("zeron").chain(args.iter().copied());
            Cli::from_arg_matches(&command("0.0.0").try_get_matches_from(argv).unwrap())
                .unwrap()
                .command
        };
        for args in [
            &["headless"][..],
            &["engine"],
            &["login"],
            &["logout"],
            &["status"],
            &["sync"],
            &["quiesce"],
            &["mcp"],
            &["plugin", "list"],
            &["plugin", "export", "focus"],
            &["template", "list"],
        ] {
            assert!(parse(args).unwrap().runs_engine(), "{args:?}");
        }
        for args in [&["update", "--check"][..], &["daemon", "status"]] {
            assert!(!parse(args).unwrap().runs_engine(), "{args:?}");
        }
        assert!(parse(&[]).is_none());
    }

    #[test]
    fn plugin_export_takes_a_full_path() {
        let export = |args: &[&str]| {
            let argv = ["zeron", "plugin", "export"].into_iter().chain(args.iter().copied());
            match Cli::from_arg_matches(&command("0.0.0").try_get_matches_from(argv).unwrap())
                .unwrap()
                .command
            {
                Some(Command::Plugin { command: PluginCommand::Export { id, to } }) => (id, to),
                _ => panic!("not plugin export"),
            }
        };
        assert_eq!(export(&["focus"]), ("focus".to_owned(), None));
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(
            export(&["focus", "--to", "dist/focus.zeron-plugin"]).1,
            Some(cwd.join("dist/focus.zeron-plugin"))
        );
        assert_eq!(export(&["focus", "--to", "."]).1.unwrap(), cwd);
        let full = if cfg!(windows) { r"C:\out" } else { "/tmp/out" };
        assert_eq!(export(&["focus", "--to", full]).1, Some(std::path::PathBuf::from(full)));
        assert!(
            command("0.0.0")
                .try_get_matches_from(["zeron", "plugin", "export", "focus", "--to", ""])
                .is_err()
        );
        assert!(command("0.0.0").try_get_matches_from(["zeron", "plugin", "export"]).is_err());
    }

    fn mcp(args: &[&str]) -> Result<Option<McpCommand>, clap::Error> {
        let argv = ["zeron", "mcp"].into_iter().chain(args.iter().copied());
        match Cli::from_arg_matches(&command("0.0.0").try_get_matches_from(argv)?)?.command {
            Some(Command::Mcp { command }) => Ok(command),
            _ => panic!("not mcp"),
        }
    }

    #[test]
    fn plain_mcp_still_serves_stdio() {
        assert_eq!(mcp(&[]).unwrap(), None);
        assert!(mcp(&["--no-such-flag"]).is_err());
        assert!(mcp(&["serve"]).is_err());
        assert_eq!(mcp(&["list"]).unwrap(), Some(McpCommand::List { json: false }));
        assert_eq!(mcp(&["list", "--json"]).unwrap(), Some(McpCommand::List { json: true }));
        assert_eq!(
            mcp(&["sign-in", "linear/Work"]).unwrap(),
            Some(McpCommand::SignIn { server: "linear/Work".into(), client: McpClientArgs::default() })
        );
        assert_eq!(mcp(&["sign-out", "linear"]).unwrap(), Some(McpCommand::SignOut { server: "linear".into() }));
        assert_eq!(
            mcp(&["rename", "linear", ""]).unwrap(),
            Some(McpCommand::Rename { server: "linear".into(), account: String::new() })
        );
        assert_eq!(mcp(&["on", "linear"]).unwrap(), Some(McpCommand::On { server: "linear".into() }));
        assert_eq!(mcp(&["off", "linear"]).unwrap(), Some(McpCommand::Off { server: "linear".into() }));
        assert_eq!(
            mcp(&["remove", "linear", "-y"]).unwrap(),
            Some(McpCommand::Remove { server: "linear".into(), yes: true })
        );
        assert!(mcp(&["remove"]).is_err());
        let parse = |args: &[&str]| {
            let argv = ["zeron", "mcp"].into_iter().chain(args.iter().copied());
            Cli::from_arg_matches(&command("0.0.0").try_get_matches_from(argv).unwrap()).unwrap().command.unwrap()
        };
        assert!(parse(&[]).runs_engine());
        assert!(parse(&["list"]).runs_engine());
    }

    #[test]
    fn mcp_add_takes_one_kind_of_server() {
        let add = |args: &[&str]| match mcp(&[&["add"][..], args].concat()) {
            Ok(Some(McpCommand::Add(add))) => Ok(add),
            Ok(other) => panic!("not add: {other:?}"),
            Err(error) => Err(error),
        };
        let preset = add(&["linear", "--account", "Work"]).unwrap();
        assert_eq!(preset.preset.as_deref(), Some("linear"));
        assert_eq!(preset.account.as_deref(), Some("Work"));
        assert_eq!((preset.url, preset.command, preset.name), (None, None, None));

        let remote = add(&["--url", "https://mcp.example.com/mcp", "--name", "Example", "--token-env", "EXAMPLE_TOKEN"]).unwrap();
        assert_eq!(remote.url.as_deref(), Some("https://mcp.example.com/mcp"));
        assert_eq!(remote.name.as_deref(), Some("Example"));
        assert_eq!(remote.token_env.as_deref(), Some("EXAMPLE_TOKEN"));
        assert_eq!(add(&["--url", "https://x.dev", "--name", "X", "--auth", "none"]).unwrap().auth, Some(McpAuth::None));
        assert!(add(&["--url", "http://localhost:3000/mcp", "--name", "Dev"]).is_ok());
        assert!(add(&["--url", "http://127.0.0.1", "--name", "Dev"]).is_ok());
        assert!(add(&["--url", "http://[::1]:8080/mcp", "--name", "Dev"]).is_ok());
        assert!(add(&["--url", "http://localhost#frag", "--name", "Dev"]).is_ok());

        let local = add(&["--command", "npx", "--name", "Files", "--env", "ROOT", "--", "-y", "@acme/files", "--root"]).unwrap();
        assert_eq!(local.command.as_deref(), Some("npx"));
        assert_eq!(local.args, ["-y", "@acme/files", "--root"]);
        assert_eq!(local.env, ["ROOT"]);

        for bad in [
            &[][..],
            &["linear", "--url", "https://x.dev"],
            &["--url", "https://x.dev", "--command", "npx", "--name", "X"],
            &["--url", "https://x.dev"],
            &["--command", "npx"],
            &["linear", "--name", "Mine"],
            &["--url", "https://x.dev", "--name", " "],
            &["--url", "http://mcp.example.com", "--name", "X"],
            &["--url", "http://localhost.evil.com", "--name", "X"],
            &["--url", "http://localhost.evil.example", "--name", "X"],
            &["--url", "http://127.0.0.1.evil.example", "--name", "X"],
            &["--url", "http://localhost:80@evil.example", "--name", "X"],
            &["--url", "http://localhost@evil.example", "--name", "X"],
            &["--url", "http://127.0.0.1:80@evil.example/mcp", "--name", "X"],
            &["--url", "http://[::1]:80@evil.example", "--name", "X"],
            &["--url", "https://user:pass@x.dev", "--name", "X"],
            &["--url", "ftp://x.dev", "--name", "X"],
            &["--url", "https://", "--name", "X"],
            &["--url", "https://x.dev/a b", "--name", "X"],
            &["linear", "--auth", "none"],
            &["--command", "npx", "--name", "X", "--token-env", "T"],
            &["--command", "npx", "--name", "X", "--client-id", "abc"],
            &["linear", "--env", "ROOT"],
            &["linear", "--", "-y"],
            &["--url", "https://x.dev", "--name", "X", "--client-secret-env", "S"],
        ] {
            assert!(add(bad).is_err(), "zeron mcp add {bad:?} parsed");
        }
    }

    #[test]
    fn mcp_sign_in_takes_your_own_app() {
        let Some(McpCommand::SignIn { server, client }) =
            mcp(&["sign-in", "slack", "--client-id", "123.456", "--client-secret-env", "SLACK_SECRET"]).unwrap()
        else {
            panic!("not sign-in");
        };
        assert_eq!(server, "slack");
        assert_eq!(client.client_id.as_deref(), Some("123.456"));
        assert_eq!(client.client_secret_env.as_deref(), Some("SLACK_SECRET"));
        assert!(mcp(&["sign-in", "slack", "--client-secret-env", "S"]).is_err());
        assert!(mcp(&["sign-in", "slack", "--client-secret", "s3cret"]).is_err());
    }

    #[test]
    fn the_version_is_the_build_s() {
        let version = command("0.2.136-beta.1").render_version();
        assert_eq!(version.trim(), "cielon 0.2.136-beta.1");
    }

    #[test]
    fn org_flag_parses_before_and_after_subcommands() {
        let before = Cli::from_arg_matches(
            &command("0.1.0")
                .try_get_matches_from(["zeron", "--org", "org_a", "status"])
                .unwrap(),
        )
        .unwrap();
        assert_eq!(before.org.as_deref(), Some("org_a"));
        assert!(matches!(before.command, Some(Command::Status)));

        let after = Cli::from_arg_matches(
            &command("0.1.0")
                .try_get_matches_from(["zeron", "status", "--org", "org_b"])
                .unwrap(),
        )
        .unwrap();
        assert_eq!(after.org.as_deref(), Some("org_b"));
        assert!(matches!(after.command, Some(Command::Status)));

        assert!(
            command("0.1.0")
                .try_get_matches_from(["zeron", "--org", "   ", "status"])
                .is_err()
        );
    }

    #[test]
    fn navigator_fleet_subcommand_and_flag_keep_crew_aliases() {
        let parse_nav = |args: &[&str]| {
            let argv = ["zeron", "navigator"].into_iter().chain(args.iter().copied());
            match Cli::from_arg_matches(&command("0.1.0").try_get_matches_from(argv).unwrap())
                .unwrap()
                .command
            {
                Some(Command::Navigator { command }) => command,
                _ => panic!("not navigator"),
            }
        };

        assert_eq!(
            parse_nav(&["fleet", "--chat", "c1", "--json"]),
            NavigatorCommand::Fleet {
                chat: Some("c1".into()),
                json: true,
            }
        );
        assert_eq!(
            parse_nav(&["crew", "--chat", "c1", "--json"]),
            NavigatorCommand::Fleet {
                chat: Some("c1".into()),
                json: true,
            }
        );

        let via_fleet = parse_nav(&["start", "--fleet", "cross-review", "Ship it"]);
        let via_crew = parse_nav(&["start", "--crew", "cross-review", "Ship it"]);
        assert_eq!(via_fleet, via_crew);
        match via_fleet {
            NavigatorCommand::Start { fleet, goal, .. } => {
                assert_eq!(fleet.as_deref(), Some("cross-review"));
                assert_eq!(goal, "Ship it");
            }
            other => panic!("not start: {other:?}"),
        }

        let nav_help = help_for("0.1.0", &["navigator".into()]);
        assert!(nav_help.contains("fleet"));
        assert!(nav_help.contains("Fleet Presets"));
        let start_help = help_for("0.1.0", &["navigator".into(), "start".into()]);
        assert!(start_help.contains("--fleet"));
        assert!(start_help.contains("Fleet preset id"));
    }

    #[cfg(unix)]
    #[test]
    fn find_org_descriptor_matches_active_held_profile_only() {
        use std::fs::File;
        use std::os::unix::io::AsRawFd;

        let dir = tempfile::tempdir().unwrap();
        let profile = cielon_launch::synced_profile_root(dir.path(), "org:a/1", "user_1");
        std::fs::create_dir_all(&profile).unwrap();
        let desc = cielon_launch::EngineDescriptor {
            pid: std::process::id(),
            port: 49999,
            build_id: None,
            org_id: Some("org:a/1".into()),
            user_id: Some("user_1".into()),
            scope: "synced".into(),
            ipc_token_file: profile.join("ipc-token"),
            started_at_ms: 123,
        };
        cielon_launch::write_descriptor_atomic(&profile, &desc).unwrap();

        assert!(find_org_descriptor(dir.path(), "org:a/1").is_none());
        let lock_file = File::create(profile.join("engine.lock")).unwrap();
        let rc = unsafe { libc_flock(lock_file.as_raw_fd(), 2 | 4) };
        assert_eq!(rc, 0, "flock lock_file should succeed");
        let found_exact = find_org_descriptor(dir.path(), "org:a/1");
        assert_eq!(found_exact.as_ref().map(|d| d.port), Some(49999));
        let found_sanitized = find_org_descriptor(dir.path(), "org_a_1");
        assert_eq!(found_sanitized.as_ref().map(|d| d.port), Some(49999));
        assert!(find_org_descriptor(dir.path(), "org_other").is_none());
        drop(lock_file);

        unsafe extern "C" {
            #[link_name = "flock"]
            fn libc_flock(fd: i32, op: i32) -> i32;
        }
    }

    #[cfg(feature = "community")]
    #[test]
    fn community_preserves_valid_trial_installed_at_and_strips_hostile_values() {
        let root = tempfile::tempdir().unwrap();

        #[cfg(target_os = "macos")]
        {
            let apps = root.path().join("Applications");
            let bundle = apps.join("Cielon Community.app");
            std::fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
            std::fs::write(bundle.join("Contents/Info.plist"), "<plist></plist>").unwrap();
            let installed_exe = bundle.join("Contents/MacOS/cielon");
            std::fs::write(&installed_exe, "").unwrap();

            let stage_exe = apps.join(".cielon-update-trial/Cielon Community.app/Contents/MacOS/cielon");
            std::fs::create_dir_all(stage_exe.parent().unwrap()).unwrap();
            std::fs::write(&stage_exe, "").unwrap();

            let new_bundle_stage = apps.join(".Cielon Community.app.new-trial");
            let new_bundle_exe = new_bundle_stage.join("Contents/MacOS/cielon");
            std::fs::create_dir_all(new_bundle_exe.parent().unwrap()).unwrap();
            std::fs::write(new_bundle_stage.join("Contents/Info.plist"), "<plist></plist>").unwrap();
            std::fs::write(&new_bundle_exe, "").unwrap();

            // Valid staged trial paths are preserved.
            assert!(should_preserve_installed_at(
                Some(&stage_exe),
                Some(bundle.as_os_str()),
            ));
            assert!(should_preserve_installed_at(
                Some(&new_bundle_exe),
                Some(bundle.as_os_str()),
            ));

            // Hostile/ambient values are stripped.
            assert!(!should_preserve_installed_at(
                Some(&installed_exe),
                Some(bundle.as_os_str()),
            ));
            assert!(!should_preserve_installed_at(
                Some(&stage_exe),
                Some(std::ffi::OsStr::new("/tmp/nonexistent.app")),
            ));
            assert!(!should_preserve_installed_at(
                Some(&stage_exe),
                Some(std::ffi::OsStr::new("relative/Cielon Community.app")),
            ));
            assert!(!should_preserve_installed_at(None, Some(bundle.as_os_str())));
        }

        #[cfg(windows)]
        {
            let install = root.path().join("Cielon");
            let stage = install.join(".cielon-update-trial");
            std::fs::create_dir_all(&stage).unwrap();
            std::fs::write(install.join("cielon-update.json"), "{}").unwrap();
            std::fs::write(stage.join("version"), format!("{}\n", cielon_update::app_version()))
                .unwrap();
            let stage_exe = stage.join("cielon.exe");
            let installed_exe = install.join("cielon.exe");
            std::fs::write(&stage_exe, "").unwrap();
            std::fs::write(&installed_exe, "").unwrap();

            assert!(should_preserve_installed_at(
                Some(&stage_exe),
                Some(install.as_os_str()),
            ));
            assert!(!should_preserve_installed_at(
                Some(&installed_exe),
                Some(install.as_os_str()),
            ));
            assert!(!should_preserve_installed_at(
                Some(&stage_exe),
                Some(root.path().as_os_str()),
            ));
        }

        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let fake = root.path().join("cielon");
            std::fs::write(&fake, "").unwrap();
            assert!(!should_preserve_installed_at(
                Some(&fake),
                Some(root.path().as_os_str()),
            ));
        }
    }

    #[cfg(all(feature = "community", target_os = "macos"))]
    #[test]
    fn init_community_child_preserves_valid_trial_and_strips_hostile_installed_at() {
        const PROBE_ENV: &str = "CIELON_TEST_INIT_COMMUNITY_PROBE";
        if std::env::var_os(PROBE_ENV).is_some() {
            // Child process: run real `init_community()` and report whether
            // `CIELON_INSTALLED_AT` survived.
            unsafe {
                init_community();
            }
            let survived = std::env::var_os("CIELON_INSTALLED_AT")
                .map(|v| v.to_string_lossy().into_owned())
                .unwrap_or_default();
            println!("INSTALLED_AT={survived}");
            return;
        }

        let current_exe = std::env::current_exe().unwrap();
        let root = tempfile::tempdir().unwrap();
        let apps = root.path().join("Applications");
        let bundle = apps.join("Cielon Community.app");
        std::fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
        std::fs::write(bundle.join("Contents/Info.plist"), "<plist></plist>").unwrap();

        // 1. Valid staged trial binary in `.cielon-update-*` keeps CIELON_INSTALLED_AT.
        let stage_exe = apps.join(".cielon-update-child/Cielon Community.app/Contents/MacOS/cielon-test");
        std::fs::create_dir_all(stage_exe.parent().unwrap()).unwrap();
        std::fs::copy(&current_exe, &stage_exe).unwrap();
        let valid_out = std::process::Command::new(&stage_exe)
            .args([
                "--exact",
                "tests::init_community_child_preserves_valid_trial_and_strips_hostile_installed_at",
                "--nocapture",
            ])
            .env(PROBE_ENV, "1")
            .env("CIELON_INSTALLED_AT", &bundle)
            .output()
            .unwrap();
        assert!(valid_out.status.success(), "valid child failed: {:?}", valid_out);
        let valid_stdout = String::from_utf8_lossy(&valid_out.stdout);
        let expected_line = format!("INSTALLED_AT={}", bundle.display());
        assert!(
            valid_stdout.contains(&expected_line),
            "valid trial must preserve CIELON_INSTALLED_AT, got: {valid_stdout}"
        );

        // 2. Normal binary with ambient/hostile CIELON_INSTALLED_AT has it stripped.
        let hostile_out = std::process::Command::new(&current_exe)
            .args([
                "--exact",
                "tests::init_community_child_preserves_valid_trial_and_strips_hostile_installed_at",
                "--nocapture",
            ])
            .env(PROBE_ENV, "1")
            .env("CIELON_INSTALLED_AT", &bundle)
            .output()
            .unwrap();
        assert!(hostile_out.status.success(), "hostile child failed: {:?}", hostile_out);
        let hostile_stdout = String::from_utf8_lossy(&hostile_out.stdout);
        assert!(
            hostile_stdout.contains("INSTALLED_AT=\n") || hostile_stdout.ends_with("INSTALLED_AT="),
            "hostile/ambient CIELON_INSTALLED_AT must be stripped, got: {hostile_stdout}"
        );
    }
}
