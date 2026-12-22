use std::io::{self, Write};
use std::time::Duration;

use cielon_cli::{IdentityCommand, PairCommand, TeamCommand};
use cielon_engine::{AuthMode, Engine, EngineConfig, identity::ActiveWorkspace, native_client::CreateInviteLinkParams};

async fn build_native_auth(mut config: EngineConfig) -> cielon_engine::Auth {
    if config.auth_mode.is_none() {
        config.auth_mode = Some(AuthMode::Native);
    }
    Engine::build_auth(&config).await
}

pub async fn run_team(command: TeamCommand, config: EngineConfig) -> anyhow::Result<()> {
    let auth = build_native_auth(config).await;
    match command {
        TeamCommand::List { json } => {
            let reg = auth.team_registry();
            if json {
                println!("{}", serde_json::to_string_pretty(&reg)?);
                return Ok(());
            }
            if reg.teams.is_empty() {
                println!("No teams yet (using Personal Local workspace).");
                println!("Default Edge: {}", reg.default_edge_url);
                println!("Create one with `cielon team create <NAME>` or join with `cielon team join <CODE_OR_URL>`.");
                return Ok(());
            }
            let active_org = match &reg.active_workspace {
                ActiveWorkspace::Team { org_id } => Some(org_id.as_str()),
                ActiveWorkspace::Local => None,
            };
            for team in &reg.teams {
                let marker = if active_org == Some(team.org_id.as_str()) { "*" } else { " " };
                let role = team.role.as_deref().unwrap_or("member");
                println!(
                    "{marker} {} ({}) [{}] — {}",
                    team.name, team.org_id, role, team.edge_url
                );
            }
            Ok(())
        }
        TeamCommand::Create {
            name,
            edge,
            server_secret,
            json,
        } => {
            let team = auth
                .create_native_team(&name, edge.as_deref(), server_secret.as_deref())
                .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&team)?);
                return Ok(());
            }
            println!("Created team \"{}\" ({})", team.name, team.org_id);
            println!("  Edge: {}", team.edge_url);
            println!("  Role: {}", team.role.as_deref().unwrap_or("admin"));
            println!("\nInvite teammates with:");
            println!("  cielon team invite {}", team.org_id);
            println!("Run this team's headless engine with:");
            println!("  cielon --org {} headless", team.org_id);
            Ok(())
        }
        TeamCommand::Join {
            invite,
            edge,
            name,
            preview,
            json,
        } => {
            let info = auth.preview_team_invite(&invite, edge.as_deref()).await?;
            if preview {
                if json {
                    println!("{}", serde_json::to_string_pretty(&info)?);
                } else {
                    println!("Team: {} ({})", info.org_name, info.org_id);
                    println!("  Edge: {}{}", info.edge_url, if info.is_custom_edge { " (custom server)" } else { "" });
                    println!("  Members: {}", info.member_count);
                    println!("  Role: {}", info.role);
                    println!(
                        "  Approval required: {}",
                        if info.require_approval { "yes" } else { "no" }
                    );
                }
                return Ok(());
            }
            if !json && info.is_custom_edge {
                eprintln!(
                    "Note: connecting to custom Edge server {} to join \"{}\"",
                    info.edge_url, info.org_name
                );
            }
            let result = auth
                .redeem_team_invite(&invite, edge.as_deref(), name.as_deref())
                .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
                return Ok(());
            }
            if result.status == "pending_approval" {
                println!(
                    "Join request submitted for \"{}\" ({})",
                    result.name, result.organization_id
                );
                if let Some(req_id) = result.request_id {
                    println!("  Request ID: {req_id}");
                }
                println!("  Wait for a team admin to approve your request.");
            } else {
                println!("Joined team \"{}\" ({})", result.name, result.organization_id);
                println!("  Edge: {}", result.edge_url);
                println!("  Role: {}", result.role);
                println!("\nRun this team's headless engine with:");
                println!("  cielon --org {} headless", result.organization_id);
            }
            Ok(())
        }
        TeamCommand::Invite {
            org_id,
            edge,
            role,
            max_uses,
            expires_hours,
            never_expires,
            require_approval,
            json,
        } => {
            let expires_in_hours = if never_expires {
                Some(None)
            } else {
                expires_hours.map(Some)
            };
            let created = auth
                .create_invite_link(
                    &org_id,
                    edge.as_deref(),
                    CreateInviteLinkParams {
                        role: Some(role),
                        expires_in_hours,
                        max_uses: max_uses.map(Some),
                        require_approval,
                    },
                )
                .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&created)?);
                return Ok(());
            }
            println!("Invite created ({})", created.invite.id);
            println!("  Code: {}", created.code);
            println!("  Link: {}", created.invite_url);
            println!("  Role: {}", created.invite.role);
            if let Some(max) = created.invite.max_uses {
                println!("  Max uses: {max}");
            }
            if created.invite.require_approval {
                println!("  Admin approval required: yes");
            }
            Ok(())
        }
        TeamCommand::Invites { org_id, edge, json } => {
            let invites = auth.list_invite_links(&org_id, edge.as_deref()).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&invites)?);
                return Ok(());
            }
            if invites.is_empty() {
                println!("No invite links for {org_id}.");
                return Ok(());
            }
            for inv in invites {
                let uses = match inv.max_uses {
                    Some(max) => format!("{}/{max}", inv.use_count),
                    None => format!("{}/unlimited", inv.use_count),
                };
                println!(
                    "{}  {}  role={}  uses={}  state={}{}",
                    inv.id,
                    inv.code_hint,
                    inv.role,
                    uses,
                    inv.state,
                    if inv.require_approval { "  [approval]" } else { "" }
                );
            }
            Ok(())
        }
        TeamCommand::RevokeInvite {
            org_id,
            invite_id,
            edge,
        } => {
            auth.revoke_invite_link(&org_id, &invite_id, edge.as_deref())
                .await?;
            println!("Revoked invite {invite_id} in {org_id}.");
            Ok(())
        }
        TeamCommand::Requests { org_id, edge, json } => {
            let requests = auth.list_join_requests(&org_id, edge.as_deref()).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&requests)?);
                return Ok(());
            }
            if requests.is_empty() {
                println!("No pending join requests for {org_id}.");
                return Ok(());
            }
            for req in requests {
                let who = req
                    .display_name
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(|n| format!("{n} ({})", req.user_id))
                    .unwrap_or(req.user_id);
                println!("{}  {}  role={}  status={}", req.id, who, req.role, req.status);
            }
            Ok(())
        }
        TeamCommand::Approve {
            org_id,
            request_id,
            edge,
        } => {
            auth.resolve_join_request(&org_id, &request_id, true, edge.as_deref())
                .await?;
            println!("Approved join request {request_id} for {org_id}.");
            Ok(())
        }
        TeamCommand::Deny {
            org_id,
            request_id,
            edge,
        } => {
            auth.resolve_join_request(&org_id, &request_id, false, edge.as_deref())
                .await?;
            println!("Denied join request {request_id} for {org_id}.");
            Ok(())
        }
        TeamCommand::Remove { org_id } => {
            auth.remove_local_team(&org_id)?;
            println!("Removed {org_id} from this device's local team registry.");
            Ok(())
        }
    }
}

pub async fn run_identity(command: IdentityCommand, config: EngineConfig) -> anyhow::Result<()> {
    let auth = build_native_auth(config).await;
    match command {
        IdentityCommand::Show { json } => {
            let snap = auth.native_identity_snapshot()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&snap)?);
                return Ok(());
            }
            println!("Identity ID:   {}", snap.user_id);
            println!("Device ID:     {}", snap.device_id);
            println!(
                "Key Tier:      {} ({})",
                snap.tier,
                if snap.has_root_key {
                    "holds root key"
                } else {
                    "delegated device"
                }
            );
            println!(
                "Display Name:  {}",
                snap.display_name.as_deref().unwrap_or("(not set)")
            );
            if let Some(title) = snap.title {
                println!("Title:         {title}");
            }
            println!("Default Edge:  {}", snap.default_edge_url);
            println!("Saved Teams:   {}", snap.teams.len());
            Ok(())
        }
        IdentityCommand::SetName { name, title } => {
            let profile = auth.update_local_profile(Some(name), title).await?;
            println!(
                "Updated profile: name={}{}",
                profile.display_name.as_deref().unwrap_or("(cleared)"),
                profile
                    .title
                    .as_deref()
                    .map(|t| format!(", title={t}"))
                    .unwrap_or_default()
            );
            Ok(())
        }
        IdentityCommand::RecoveryKey => {
            let key = auth.export_recovery_key()?;
            eprintln!("Keep this Recovery Key secret (e.g. in a password manager). Anyone with it controls your Cielon identity:");
            println!("{key}");
            Ok(())
        }
        IdentityCommand::Restore { recovery_key } => {
            let snap = auth.restore_recovery_key(&recovery_key)?;
            println!("Restored Cielon identity: {}", snap.user_id);
            println!("  Device ID: {}", snap.device_id);
            println!("  Key Tier:  {} (holds root key)", snap.tier);
            Ok(())
        }
        IdentityCommand::Devices { edge, json } => {
            let res = auth.list_native_devices(edge.as_deref()).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&res)?);
                return Ok(());
            }
            if res.devices.is_empty() {
                println!("No devices registered on that Edge yet.");
                return Ok(());
            }
            for dev in res.devices {
                let current = if res.current_device_id.as_deref() == Some(dev.device_id.as_str()) {
                    " (this device)"
                } else {
                    ""
                };
                let status = if dev.revoked_at.is_some() { "revoked" } else { "active" };
                let label = dev.device_name.as_deref().unwrap_or("Unnamed device");
                let plat = dev.platform.as_deref().unwrap_or("unknown");
                println!(
                    "{}  {} [{}]  tier={}  status={}{}",
                    dev.device_id, label, plat, dev.tier, status, current
                );
            }
            Ok(())
        }
        IdentityCommand::RevokeDevice { device_id, edge } => {
            let revoked = auth.revoke_native_device(&device_id, edge.as_deref()).await?;
            println!("Revoked device {revoked}.");
            Ok(())
        }
    }
}

pub async fn run_pair(command: PairCommand, config: EngineConfig) -> anyhow::Result<()> {
    let auth = build_native_auth(config).await;
    match command {
        PairCommand::Start {
            edge,
            full,
            yes,
            json,
        } => {
            let started = auth.start_device_pairing(edge.as_deref()).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&started)?);
            } else {
                println!("Device pairing started (valid for 5 minutes):");
                println!("  Code: {}", started.short_code);
                println!("  Link: {}", started.pair_url);
                println!("  Edge: {}", started.edge_url);
                println!(
                    "\nOn the new device, run:\n  cielon pair join {}",
                    started.short_code
                );
                println!("\nWaiting for the new device to connect...");
            }
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let status = auth.poll_device_pairing(&started.session_id).await?;
                match status.status.as_str() {
                    "waiting" => continue,
                    "requested" => {
                        let req_name = status
                            .requester_name
                            .as_deref()
                            .unwrap_or("Unnamed device");
                        let req_plat = status.requester_platform.as_deref().unwrap_or("unknown");
                        let req_id = status.requester_device_id.as_deref().unwrap_or("unknown");
                        let sas = status.sas.as_deref().unwrap_or("------");
                        let approved = if yes {
                            true
                        } else {
                            eprintln!("\nIncoming pairing request:");
                            eprintln!("  Device:            {req_name} [{req_plat}] ({req_id})");
                            eprintln!("  Verification code: {sas}");
                            eprintln!(
                                "  Grant tier:        {}",
                                if full {
                                    "full (copies root key)"
                                } else {
                                    "delegate (safe everyday device)"
                                }
                            );
                            eprint!("Confirm the verification code matches on the new device. Approve? [y/N]: ");
                            let _ = io::stderr().flush();
                            let mut line = String::new();
                            io::stdin().read_line(&mut line)?;
                            matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
                        };
                        if approved {
                            auth.approve_device_pairing(&started.session_id, full).await?;
                            if json {
                                println!(
                                    "{}",
                                    serde_json::to_string_pretty(&serde_json::json!({
                                        "status": "approved",
                                        "sessionId": started.session_id,
                                        "requesterDeviceId": req_id,
                                        "sas": sas,
                                    }))?
                                );
                            } else {
                                println!("Approved device {req_name}. Encrypted credentials sent.");
                            }
                        } else {
                            auth.deny_device_pairing(&started.session_id).await?;
                            if json {
                                println!(
                                    "{}",
                                    serde_json::to_string_pretty(&serde_json::json!({
                                        "status": "denied",
                                        "sessionId": started.session_id,
                                    }))?
                                );
                            } else {
                                println!("Denied pairing request.");
                            }
                        }
                        return Ok(());
                    }
                    "expired" => anyhow::bail!("pairing session expired before a device connected"),
                    "denied" => anyhow::bail!("pairing session was denied"),
                    other => anyhow::bail!("pairing session ended unexpectedly ({other})"),
                }
            }
        }
        PairCommand::Join {
            code,
            edge,
            name,
            json,
        } => {
            let pending = auth
                .request_device_pairing(&code, edge.as_deref(), name.as_deref())
                .await?;
            if !json {
                println!("Connected to pairing session on {}.", pending.edge_url);
                println!("  Verification code: {}", pending.sas);
                println!("Confirm this 6-digit code matches on your existing device and approve it...");
            }
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let res = auth.complete_device_pairing(&pending.session_id).await?;
                match res.status.as_str() {
                    "pending" => continue,
                    "completed" => {
                        if json {
                            println!("{}", serde_json::to_string_pretty(&res)?);
                        } else {
                            println!(
                                "Device paired to Cielon identity {}!",
                                res.user_id.as_deref().unwrap_or("unknown")
                            );
                            if let Some(dev_id) = res.device_id {
                                println!("  Device ID:      {dev_id}");
                            }
                            println!("  Teams imported: {}", res.teams_imported);
                        }
                        return Ok(());
                    }
                    "denied" => anyhow::bail!("pairing request was denied on the existing device"),
                    "expired" => anyhow::bail!("pairing session expired before approval"),
                    other => anyhow::bail!("pairing ended unexpectedly ({other})"),
                }
            }
        }
        PairCommand::SyncTeams { edge, json } => {
            let res = auth.sync_team_bookmarks(edge.as_deref()).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                println!(
                    "Synced encrypted team bookmarks (version {}, {} total teams, {} newly imported).",
                    res.version, res.teams_count, res.imported_from_remote
                );
            }
            Ok(())
        }
    }
}
