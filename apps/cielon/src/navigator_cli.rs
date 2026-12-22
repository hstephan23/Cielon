use serde_json::json;
use cielon_cli::NavigatorCommand;
use cielon_rpc::methods;

pub async fn run(
    command: NavigatorCommand,
    ipc_port: u16,
    data_dir: &std::path::Path,
) -> anyhow::Result<()> {
    let client = crate::connect_configured_ipc(ipc_port, data_dir)
        .await
        .map_err(|e| anyhow::anyhow!("{e} — is cielon engine running?"))?;
    match command {
        NavigatorCommand::Fleet { chat, json: as_json } => {
            let reply = client
                .call(methods::LIST_CREW, json!({ "chatId": chat }))
                .await
                .map_err(|e| anyhow::anyhow!("ListCrew failed: {e}"))?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&reply)?);
                return Ok(());
            }
            println!(
                "Fleet:     {} ({})",
                reply["preset"]["name"].as_str().unwrap_or("?"),
                reply["preset"]["id"].as_str().unwrap_or("?")
            );
            println!(
                "Workers:   access={}  reviewer={}  maxConcurrent={}  maxRetries={}  maxDepth={}",
                reply["workerAccess"].as_str().unwrap_or("?"),
                reply["requireReviewer"].as_bool().unwrap_or(false),
                reply["maxConcurrentWorkers"].as_u64().unwrap_or(4),
                reply["maxRetriesPerTask"].as_u64().unwrap_or(3),
                reply["maxDepth"].as_u64().unwrap_or(1),
            );
            if let Some(harnesses) = reply["harnesses"].as_array() {
                println!("Harnesses:");
                for h in harnesses {
                    if h["installed"].as_bool() != Some(true) {
                        continue;
                    }
                    println!(
                        "  - {} ({}, headroom={})",
                        h["harness"].as_str().unwrap_or("?"),
                        if h["connected"].as_bool() == Some(true) {
                            "connected"
                        } else {
                            "not-signed-in"
                        },
                        h["headroom"].as_str().unwrap_or("unknown"),
                    );
                }
            }
            Ok(())
        }
        NavigatorCommand::Status { chat, json: as_json } => {
            let reply = client
                .call(methods::GET_MISSION_BOARD, json!({ "chatId": chat }))
                .await
                .map_err(|e| anyhow::anyhow!("GetMissionBoard failed: {e}"))?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&reply)?);
                return Ok(());
            }
            let board = &reply["board"];
            if board.is_null() {
                println!("No Mission Board recorded yet for chat {chat}.");
                return Ok(());
            }
            println!(
                "Mission {} · Wave {} · {}",
                board["missionId"].as_str().unwrap_or("?"),
                board["wave"].as_u64().unwrap_or(1),
                board["status"].as_str().unwrap_or("?")
            );
            println!("Goal: {}", board["goal"].as_str().unwrap_or(""));
            if !board["pauseReason"].is_null() {
                println!("Paused: {}", board["pauseReason"]);
            }
            if let Some(tasks) = board["tasks"].as_array() {
                for t in tasks {
                    println!(
                        "  [{}] {} ({}, {}, harness={}, branch={})",
                        t["id"].as_str().unwrap_or("?"),
                        t["title"].as_str().unwrap_or(""),
                        t["role"].as_str().unwrap_or("?"),
                        t["status"].as_str().unwrap_or("?"),
                        t["harness"].as_str().unwrap_or("-"),
                        t["branch"].as_str().unwrap_or("-"),
                    );
                }
            }
            Ok(())
        }
        NavigatorCommand::Start {
            project,
            cwd,
            fleet,
            worker_access,
            reviewer,
            harness,
            model,
            goal,
            json: as_json,
        } => {
            let info = client
                .call(methods::ENGINE_INFO, json!({}))
                .await
                .map_err(|e| anyhow::anyhow!("EngineInfo failed: {e}"))?;
            let device_id = info["deviceId"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("EngineInfo missing deviceId"))?
                .to_string();
            let chat_id = uuid::Uuid::new_v4().to_string();
            let mut nav_cfg = json!({
                "crewPresetId": fleet,
                "readOnlyNavigator": true,
            });
            if reviewer {
                nav_cfg["requireReviewer"] = json!(true);
            }
            if let Some(access) = worker_access {
                nav_cfg["workerAccess"] = json!(access);
            }
            let resolved_cwd = cwd.or_else(|| {
                std::env::current_dir()
                    .ok()
                    .map(|p| p.to_string_lossy().to_string())
            });
            let mut create_params = json!({
                "op": "createChat",
                "chatId": chat_id,
                "deviceId": device_id,
                "kind": "navigator",
                "navigator": nav_cfg,
            });
            if let Some(p) = &project {
                create_params["spaceId"] = json!(p);
            }
            if let Some(dir) = &resolved_cwd {
                create_params["cwd"] = json!(dir);
            }
            let created = client
                .call(methods::MUTATE, create_params)
                .await
                .map_err(|e| anyhow::anyhow!("createChat failed: {e}"))?;
            let message_id = uuid::Uuid::new_v4().to_string();
            let run_cwd = created["cwd"]
                .as_str()
                .map(str::to_owned)
                .or(resolved_cwd)
                .unwrap_or_else(|| "~".into());
            let mut req = json!({
                "prompt": goal,
                "cwd": run_cwd,
                "sandbox": "read-only",
                "access": "full-access",
            });
            if let Some(h) = harness {
                req["harness"] = json!(h);
            }
            if let Some(m) = model {
                req["model"] = json!(m);
            }
            client
                .call(
                    methods::QUEUE_COMMAND,
                    json!({
                        "chatId": chat_id,
                        "command": {
                            "kind": "run",
                            "request": req,
                            "messageId": message_id,
                        }
                    }),
                )
                .await
                .map_err(|e| anyhow::anyhow!("QueueCommand failed: {e}"))?;
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "chatId": chat_id,
                        "messageId": message_id,
                        "deviceId": device_id,
                    }))?
                );
            } else {
                println!("Started Navigator chat {chat_id}");
            }
            Ok(())
        }
        NavigatorCommand::Continue {
            chat,
            extra_retries,
            extra_budget,
            note,
        } => {
            let reply = client
                .call(
                    methods::CONTINUE_NAVIGATOR,
                    json!({
                        "chatId": chat,
                        "extraRetries": extra_retries,
                        "extraBudgetUsd": extra_budget,
                        "note": note,
                    }),
                )
                .await
                .map_err(|e| anyhow::anyhow!("ContinueNavigator failed: {e}"))?;
            println!("{}", serde_json::to_string_pretty(&reply)?);
            Ok(())
        }
        NavigatorCommand::Stop { chat } => {
            client
                .call(
                    methods::QUEUE_COMMAND,
                    json!({
                        "chatId": chat,
                        "command": { "kind": "interrupt" }
                    }),
                )
                .await
                .map_err(|e| anyhow::anyhow!("Interrupt failed: {e}"))?;
            println!("Stopped Navigator chat {chat} (and open worker fleet).");
            Ok(())
        }
    }
}
