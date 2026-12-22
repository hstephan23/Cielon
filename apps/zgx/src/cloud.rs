use std::cell::Cell;
use std::future::Future;
use std::rc::Rc;

use serde_json::{Value as Json, json};
use zgx_desktop::WindowContext;
use zgx_script::{ScriptHost, Value};

use crate::auth::text;
use crate::engine;

const MAX_PACKS: u64 = 20;
pub(crate) const ORG_CLOUD_DEVICE_PREFIX: &str = "org-cloud-";

pub(crate) fn is_org_cloud_device(device_id: &str) -> bool {
    device_id.starts_with(ORG_CLOUD_DEVICE_PREFIX)
}

pub(crate) fn is_cloud_device_id(device_id: &str) -> bool {
    device_id.starts_with("cloud-") || is_org_cloud_device(device_id)
}

pub(crate) fn is_cloud_device(device_id: &str, platform: &str) -> bool {
    cielon_proto::is_cloud_device(device_id, platform) || is_org_cloud_device(device_id)
}

pub fn install(_cx: &mut WindowContext, host: &ScriptHost) {
    let epoch = Rc::new(Cell::new(0u64));
    let on_epoch = epoch.clone();
    engine::get().on_connect(move |_| {
        on_epoch.set(on_epoch.get().wrapping_add(1));
    });

    let ep = epoch.clone();
    host.async_action("cloud.status", move |args| {
        let ep = ep.clone();
        let scope = scope_arg(&args);
        async move {
            let is_org = scope == Some("org");
            run_in_scope(ep, is_org, || status(!is_org, scope)).await
        }
    });
    let ep = epoch.clone();
    host.async_action("cloud.org_status", move |_| {
        let ep = ep.clone();
        async move { run_in_scope(ep, true, || status(false, Some("org"))).await }
    });
    let ep = epoch.clone();
    host.async_action("cloud.enable", move |args| {
        let ep = ep.clone();
        let scope = scope_arg(&args);
        let allowed = crate::plugins::preview::refuse("cloud.enable");
        async move {
            allowed?;
            run_in_scope(ep, scope == Some("org"), || enable_cloud(scope)).await
        }
    });
    let ep = epoch.clone();
    host.async_action("cloud.org_enable", move |_| {
        let ep = ep.clone();
        let allowed = crate::plugins::preview::refuse("cloud.org_enable");
        async move {
            allowed?;
            run_in_scope(ep, true, || enable_cloud(Some("org"))).await
        }
    });
    let ep = epoch.clone();
    host.async_action("cloud.delete", move |args| {
        let ep = ep.clone();
        let scope = scope_arg(&args);
        let allowed = crate::plugins::preview::refuse("cloud.delete");
        async move {
            allowed?;
            run_in_scope(ep, scope == Some("org"), || delete_cloud(scope)).await
        }
    });
    let ep = epoch.clone();
    host.async_action("cloud.org_delete", move |_| {
        let ep = ep.clone();
        let allowed = crate::plugins::preview::refuse("cloud.org_delete");
        async move {
            allowed?;
            run_in_scope(ep, true, || delete_cloud(Some("org"))).await
        }
    });
    let ep = epoch.clone();
    host.async_action("cloud.sessions", move |args| {
        let ep = ep.clone();
        let scope = scope_arg(&args);
        async move { run_in_scope(ep, scope == Some("org"), || list_sessions(scope)).await }
    });
    let ep = epoch.clone();
    host.async_action("cloud.org_sessions", move |_| {
        let ep = ep.clone();
        async move { run_in_scope(ep, true, || list_sessions(Some("org"))).await }
    });
    let ep = epoch.clone();
    host.async_action("cloud.wake", move |args| {
        let ep = ep.clone();
        let chat = args.field("chat").map(text).filter(|c| !c.is_empty());
        let machine = args.field("machine").map(text).filter(|m| !m.is_empty());
        let scope = scope_arg(&args);
        { let allowed = crate::plugins::preview::refuse("cloud.wake"); async move {
            allowed?;
            run_in_scope(ep, scope == Some("org"), || on_machine("CloudSessionWake", chat, machine, scope)).await
        } }
    });
    let ep = epoch.clone();
    host.async_action("cloud.speculative_wake", move |args| {
        let ep = ep.clone();
        let chat = args.field("chat").map(text).filter(|c| !c.is_empty());
        let scope = scope_arg(&args);
        { let allowed = crate::plugins::preview::refuse("cloud.wake"); async move {
            if !speculative_wake_enabled() {
                return Ok(Value::Nil);
            }
            allowed?;
            run_in_scope(ep, scope == Some("org"), || on_machine("CloudSessionWake", chat, None, scope)).await
        } }
    });
    let ep = epoch.clone();
    host.async_action("cloud.sleep", move |args| {
        let ep = ep.clone();
        let chat = args.field("chat").map(text).filter(|c| !c.is_empty());
        let scope = scope_arg(&args);
        { let allowed = crate::plugins::preview::refuse("cloud.sleep"); async move {
            allowed?;
            run_in_scope(ep, scope == Some("org"), || on_machine("CloudSessionSleep", chat, None, scope)).await
        } }
    });
    let ep = epoch.clone();
    host.async_action("cloud.retry", move |args| {
        let ep = ep.clone();
        let chat = args.field("chat").map(text).filter(|c| !c.is_empty());
        let machine = args.field("machine").map(text).filter(|m| !m.is_empty());
        let scope = scope_arg(&args);
        { let allowed = crate::plugins::preview::refuse("cloud.retry"); async move {
            allowed?;
            run_in_scope(ep, scope == Some("org"), || on_machine("CloudSessionRetry", chat, machine, scope)).await
        } }
    });
    let ep = epoch.clone();
    host.async_action("cloud.set_machine", move |args| {
        let ep = ep.clone();
        let scope = scope_arg(&args);
        let machine = args.field("machine").map(text).filter(|m| !m.is_empty());
        { let allowed = crate::plugins::preview::refuse("cloud.set_machine"); async move {
            allowed?;
            run_in_scope(ep, scope == Some("org"), || set_machine(machine, scope)).await
        } }
    });
    let ep = epoch.clone();
    host.async_action("cloud.org_set_machine", move |args| {
        let ep = ep.clone();
        let machine = args.field("machine").map(text).filter(|m| !m.is_empty());
        { let allowed = crate::plugins::preview::refuse("cloud.org_set_machine"); async move {
            allowed?;
            run_in_scope(ep, true, || set_machine(machine, Some("org"))).await
        } }
    });
    let ep = epoch.clone();
    host.async_action("cloud.set_reach", move |args| {
        let ep = ep.clone();
        let scope = scope_arg(&args);
        let reach = args.field("reach").map(text).filter(|r| is_reach(r));
        { let allowed = crate::plugins::preview::refuse("cloud.set_reach"); async move {
            allowed?;
            run_in_scope(ep, scope == Some("org"), || set_reach(reach, scope)).await
        } }
    });
    let ep = epoch.clone();
    host.async_action("cloud.org_set_reach", move |args| {
        let ep = ep.clone();
        let reach = args.field("reach").map(text).filter(|r| is_reach(r));
        { let allowed = crate::plugins::preview::refuse("cloud.org_set_reach"); async move {
            allowed?;
            run_in_scope(ep, true, || set_reach(reach, Some("org"))).await
        } }
    });
    let ep = epoch.clone();
    host.async_action("cloud.set_session_reach", move |args| {
        let ep = ep.clone();
        let chat = args.field("chat").map(text).filter(|c| !c.is_empty());
        let reach = args.field("reach").map(text).filter(|r| is_reach(r));
        let scope = scope_arg(&args);
        { let allowed = crate::plugins::preview::refuse("cloud.set_session_reach"); async move {
            allowed?;
            run_in_scope(ep, scope == Some("org"), || async move {
                let mut params = json!({ "chatId": chat.ok_or("invalid")?, "reach": reach.ok_or("invalid")? });
                apply_scope(&mut params, scope);
                let session = call("CloudSessionSetReach", params).await?;
                Ok(session_value(&session))
            }).await
        } }
    });
    let ep = epoch.clone();
    host.async_action("cloud.usage", move |args| {
        let ep = ep.clone();
        let scope = scope_arg(&args);
        let day = |key: &str| args.field(key).map(text).filter(|d| is_day(d));
        let range = day("from").zip(day("to"));
        async move { run_in_scope(ep, scope == Some("org"), || usage_range(range, scope)).await }
    });
    let ep = epoch.clone();
    host.async_action("cloud.org_usage", move |args| {
        let ep = ep.clone();
        let day = |key: &str| args.field(key).map(text).filter(|d| is_day(d));
        let range = day("from").zip(day("to"));
        async move { run_in_scope(ep, true, || usage_range(range, Some("org"))).await }
    });
    let ep = epoch.clone();
    host.async_action("cloud.org_member_usage", move |args| {
        let ep = ep.clone();
        let month = args.field("month").map(text).filter(|m| !m.is_empty());
        async move { run_in_scope(ep, true, || org_member_usage(month)).await }
    });
    let ep = epoch.clone();
    host.async_action("cloud.org_set_member_cap", move |args| {
        let ep = ep.clone();
        let user_id = args
            .field("user_id")
            .or_else(|| args.field("userId"))
            .map(text)
            .filter(|u| !u.is_empty());
        let cap = parse_optional_cap(
            args.field("monthly_credit_cap")
                .or_else(|| args.field("monthlyCreditCap"))
                .or_else(|| args.field("cap")),
        );
        let allowed = crate::plugins::preview::refuse("cloud.org_set_member_cap");
        async move {
            allowed?;
            run_in_scope(ep, true, || org_set_member_cap(user_id, cap)).await
        }
    });
    let ep = epoch.clone();
    host.async_action("cloud.repos", move |args| {
        let ep = ep.clone();
        let scope = scope_arg(&args);
        async move { run_in_scope(ep, scope == Some("org"), || list_repos(scope)).await }
    });
    let ep = epoch.clone();
    host.async_action("cloud.org_repos", move |_| {
        let ep = ep.clone();
        async move { run_in_scope(ep, true, || list_repos(Some("org"))).await }
    });
    let ep = epoch.clone();
    host.async_action("cloud.branches", move |args| {
        let ep = ep.clone();
        let scope = scope_arg(&args);
        let repo = args.field("repo").map(text).filter(|r| r.contains('/'));
        let default = args.field("default").map(text).filter(|b| !b.is_empty());
        async move { run_in_scope(ep, scope == Some("org"), || list_branches(repo, default, scope)).await }
    });
    let ep = epoch.clone();
    host.async_action("cloud.org_branches", move |args| {
        let ep = ep.clone();
        let repo = args.field("repo").map(text).filter(|r| r.contains('/'));
        let default = args.field("default").map(text).filter(|b| !b.is_empty());
        async move { run_in_scope(ep, true, || list_branches(repo, default, Some("org"))).await }
    });
    let ep = epoch.clone();
    host.async_action("billing.status", move |args| {
        let ep = ep.clone();
        let scope = scope_arg(&args);
        async move { run_in_scope(ep, scope == Some("org"), || billing_status(scope)).await }
    });
    let ep = epoch.clone();
    host.async_action("cloud.org_billing_status", move |_| {
        let ep = ep.clone();
        async move { run_in_scope(ep, true, || billing_status(Some("org"))).await }
    });
    let ep = epoch.clone();
    host.async_action("billing.checkout", move |args| {
        let ep = ep.clone();
        let scope = scope_arg(&args);
        let params = checkout_params(&args, scope);
        { let allowed = crate::plugins::preview::refuse("billing.checkout"); async move {
            allowed?;
            run_in_scope(ep, scope == Some("org"), || async move {
                open_link("BillingCheckout", params.ok_or("invalid")?).await
            }).await
        } }
    });
    let ep = epoch.clone();
    host.async_action("cloud.org_billing_checkout", move |args| {
        let ep = ep.clone();
        let params = checkout_params(&args, Some("org"));
        { let allowed = crate::plugins::preview::refuse("cloud.org_billing_checkout"); async move {
            allowed?;
            run_in_scope(ep, true, || async move {
                open_link("BillingCheckout", params.ok_or("invalid")?).await
            }).await
        } }
    });
    let ep = epoch.clone();
    host.async_action("billing.portal", move |args| {
        let ep = ep.clone();
        let scope = scope_arg(&args);
        async move {
            run_in_scope(ep, scope == Some("org"), || async move {
                let mut params = json!({});
                apply_scope(&mut params, scope);
                open_link("BillingPortal", params).await
            }).await
        }
    });
    let ep = epoch.clone();
    host.async_action("cloud.org_billing_portal", move |_| {
        let ep = ep.clone();
        async move {
            run_in_scope(ep, true, || async move {
                open_link("BillingPortal", json!({ "scope": "org" })).await
            }).await
        }
    });
    let ep = epoch.clone();
    host.async_action("vault.org_status", move |_| {
        let ep = ep.clone();
        async move { run_in_scope(ep, true, || vault_status(Some("org"))).await }
    });
    let ep = epoch.clone();
    host.async_action("vault.org_put_api_key", move |args| {
        let ep = ep.clone();
        let provider = args.field("provider").map(text).filter(|p| !p.is_empty());
        let key = args.field("key").map(text).filter(|k| !k.is_empty());
        let base_url = args
            .field("base_url")
            .or_else(|| args.field("baseUrl"))
            .map(text)
            .filter(|u| !u.is_empty());
        let name = args.field("name").map(text).filter(|n| !n.is_empty());
        let authorized_devices = string_list(
            args.field("authorized_devices")
                .or_else(|| args.field("authorizedDevices")),
        );
        let allowed = crate::plugins::preview::refuse("vault.org_put_api_key");
        async move {
            allowed?;
            run_in_scope(ep, true, || {
                vault_put_api_key(provider, key, base_url, name, authorized_devices, Some("org"))
            })
            .await
        }
    });
    let ep = epoch.clone();
    host.async_action("vault.org_disconnect", move |args| {
        let ep = ep.clone();
        let provider = args.field("provider").map(text).filter(|p| !p.is_empty());
        let allowed = crate::plugins::preview::refuse("vault.org_disconnect");
        async move {
            allowed?;
            run_in_scope(ep, true, || vault_disconnect(provider, Some("org"))).await
        }
    });
    let ep = epoch.clone();
    host.async_action("vault.org_github_start", move |args| {
        let ep = ep.clone();
        let authorized_devices = string_list(
            args.field("authorized_devices")
                .or_else(|| args.field("authorizedDevices")),
        );
        let allowed = crate::plugins::preview::refuse("vault.org_github_start");
        async move {
            allowed?;
            run_in_scope(ep, true, || vault_github_start(authorized_devices, Some("org"))).await
        }
    });
    let ep = epoch.clone();
    host.async_action("vault.org_github_poll", move |args| {
        let ep = ep.clone();
        let flow_id = args
            .field("flow_id")
            .or_else(|| args.field("flowId"))
            .map(text)
            .filter(|f| !f.is_empty());
        async move { run_in_scope(ep, true, || vault_github_poll(flow_id, Some("org"))).await }
    });
    let ep = epoch.clone();
    host.async_action("vault.org_enroll_device", move |_| {
        let ep = ep.clone();
        let allowed = crate::plugins::preview::refuse("vault.org_enroll_device");
        async move {
            allowed?;
            run_in_scope(ep, true, || async move {
                let status = call("OrgVaultEnrollDevice", json!({})).await?;
                Ok(vault_status_value(&status))
            })
            .await
        }
    });
    host.action("vault.org_github_open", |args| {
        if let Some(url) = args
            .field("url")
            .map(text)
            .filter(|u| u.starts_with("https://"))
        {
            crate::github::open_page(&url);
        }
    });
}

fn scope_arg(args: &Value) -> Option<&'static str> {
    match args.field("scope").map(text).as_deref() {
        Some("org") => Some("org"),
        Some("personal") => Some("personal"),
        _ => None,
    }
}

fn apply_scope(params: &mut Json, scope: Option<&str>) {
    if scope == Some("org") {
        params["scope"] = Json::from("org");
    }
}

fn check_org_scope(
    current_epoch: u64,
    req_org: &Option<String>,
    req_epoch: u64,
    current_org: Option<&str>,
) -> Result<(), String> {
    if current_epoch != req_epoch || req_org.as_deref() != current_org {
        return Err("stale".to_string());
    }
    Ok(())
}

async fn run_in_scope<F, Fut>(epoch: Rc<Cell<u64>>, is_org: bool, f: F) -> Result<Value, String>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    if !is_org {
        return f().await;
    }
    let req_epoch = epoch.get();
    let req_org = engine::get().active_org();
    let res = f().await;
    check_org_scope(
        epoch.get(),
        &req_org,
        req_epoch,
        engine::get().active_org().as_deref(),
    )?;
    res
}

fn map_cloud_error(error: &str) -> String {
    let lower = error.to_ascii_lowercase();
    if lower.contains("unknown method") {
        return "outdated".to_string();
    }
    for code in [
        "member_spend_cap_exceeded",
        "org_cloud_disabled",
        "local_vault_leases_disabled",
        "membership_revoked",
        "github_not_connected",
        "step_up_required",
        "disk_too_small",
    ] {
        if lower.contains(code) {
            return code.to_string();
        }
    }
    if lower.contains("forbidden") || lower.contains("not_allowed") {
        return "forbidden".to_string();
    }
    engine::outcome(error).to_string()
}

async fn call(method: &str, params: Json) -> Result<Json, String> {
    engine::get().call(method, params).await.map_err(|error| {
        eprintln!("zeron-zgx: cloud: {method} failed: {error}");
        map_cloud_error(&error)
    })
}

async fn status(set_up: bool, scope: Option<&str>) -> Result<Value, String> {
    let mut params = json!({});
    apply_scope(&mut params, scope);
    let mut status = call("CloudStatus", params).await?;
    if scope != Some("org")
        && set_up
        && status["available"].as_bool() == Some(true)
        && status["state"].as_str() == Some("off")
    {
        eprintln!("zeron-zgx: cloud: setting up Cloud for the account");
        if let Ok(on) = call("CloudEnable", json!({})).await {
            status = on;
        }
    }
    Ok(status_value(&status))
}

async fn enable_cloud(scope: Option<&str>) -> Result<Value, String> {
    let mut params = json!({});
    apply_scope(&mut params, scope);
    let status = call("CloudEnable", params).await?;
    Ok(status_value(&status))
}

async fn delete_cloud(scope: Option<&str>) -> Result<Value, String> {
    let mut params = json!({});
    apply_scope(&mut params, scope);
    let status = call("CloudDelete", params).await?;
    Ok(status_value(&status))
}

async fn list_sessions(scope: Option<&str>) -> Result<Value, String> {
    let mut params = json!({});
    apply_scope(&mut params, scope);
    let listed = call("CloudSessions", params).await?;
    Ok(sessions_value(&listed))
}

async fn set_machine(machine: Option<String>, scope: Option<&str>) -> Result<Value, String> {
    let mut params = json!({ "machine": machine.ok_or("invalid")? });
    apply_scope(&mut params, scope);
    let status = call("CloudSetMachine", params).await?;
    Ok(status_value(&status))
}

async fn set_reach(reach: Option<String>, scope: Option<&str>) -> Result<Value, String> {
    let mut params = json!({ "reach": reach.ok_or("invalid")? });
    apply_scope(&mut params, scope);
    let status = call("CloudSetReach", params).await?;
    Ok(status_value(&status))
}

async fn usage_range(range: Option<(String, String)>, scope: Option<&str>) -> Result<Value, String> {
    let (from, to) = range.ok_or("invalid")?;
    let mut params = json!({ "from": from, "to": to });
    apply_scope(&mut params, scope);
    let usage = call("CloudUsage", params).await?;
    Ok(usage_value(&usage))
}

async fn org_member_usage(month: Option<String>) -> Result<Value, String> {
    let mut params = json!({});
    if let Some(month) = month {
        params["month"] = Json::from(month);
    }
    let usage = call("OrgCloudMemberUsage", params).await?;
    Ok(member_usage_value(&usage))
}

fn parse_optional_cap(value: Option<&Value>) -> Result<Option<f64>, String> {
    match value {
        None | Some(Value::Nil) => Ok(None),
        Some(v) => v
            .as_f64()
            .filter(|n| n.is_finite() && *n >= 0.0)
            .map(Some)
            .ok_or_else(|| "invalid".to_string()),
    }
}

async fn org_set_member_cap(
    user_id: Option<String>,
    cap: Result<Option<f64>, String>,
) -> Result<Value, String> {
    let user_id = user_id.ok_or("invalid")?;
    let cap = cap?;
    let cap_json = match cap {
        Some(value) => Json::from(value),
        None => Json::Null,
    };
    let params = json!({ "userId": user_id, "monthlyCreditCap": cap_json });
    let usage = call("OrgCloudSetMemberCap", params).await?;
    Ok(member_usage_value(&usage))
}

async fn list_repos(scope: Option<&str>) -> Result<Value, String> {
    let mut params = json!({});
    apply_scope(&mut params, scope);
    let listed = call("ListGithubRepos", params).await?;
    Ok(repos_value(&listed))
}

async fn list_branches(
    repo: Option<String>,
    default: Option<String>,
    scope: Option<&str>,
) -> Result<Value, String> {
    let repo = repo.ok_or("invalid")?;
    let mut params = json!({ "repo": repo });
    if let Some(default) = &default {
        params["defaultBranch"] = Json::from(default.as_str());
    }
    apply_scope(&mut params, scope);
    let found = call("ListCloudBranches", params).await?;
    Ok(branches_value(&found, default.as_deref()))
}

async fn billing_status(scope: Option<&str>) -> Result<Value, String> {
    let mut params = json!({});
    apply_scope(&mut params, scope);
    let status = call("BillingStatus", params).await?;
    Ok(billing_value(&status))
}

fn checkout_params(args: &Value, scope: Option<&str>) -> Option<Json> {
    let kind = args.field("kind").map(text).unwrap_or_default();
    let mut params = match kind.as_str() {
        "subscription" => args
            .field("plan")
            .map(text)
            .filter(|p| !p.is_empty())
            .map(|plan| json!({ "kind": "subscription", "plan": plan })),
        "credits" => {
            let packs = args.field("packs").and_then(Value::as_f64).unwrap_or(1.0);
            let packs = (packs.max(1.0) as u64).min(MAX_PACKS);
            Some(json!({ "kind": "credits", "packs": packs }))
        }
        _ => None,
    }?;
    apply_scope(&mut params, scope);
    Some(params)
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::List(items)) => items
            .iter()
            .map(text)
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

async fn vault_status(scope: Option<&str>) -> Result<Value, String> {
    let mut params = json!({});
    apply_scope(&mut params, scope);
    let status = call("VaultStatus", params).await?;
    Ok(vault_status_value(&status))
}

async fn vault_put_api_key(
    provider: Option<String>,
    key: Option<String>,
    base_url: Option<String>,
    name: Option<String>,
    authorized_devices: Vec<String>,
    scope: Option<&str>,
) -> Result<Value, String> {
    let mut params = json!({
        "provider": provider.ok_or("invalid")?,
        "key": key.ok_or("invalid")?,
        "authorizedDevices": authorized_devices,
    });
    if let Some(base_url) = base_url {
        params["baseUrl"] = Json::from(base_url);
    }
    if let Some(name) = name {
        params["name"] = Json::from(name);
    }
    apply_scope(&mut params, scope);
    let status = call("VaultPutApiKey", params).await?;
    Ok(vault_status_value(&status))
}

async fn vault_disconnect(provider: Option<String>, scope: Option<&str>) -> Result<Value, String> {
    let mut params = json!({ "provider": provider.ok_or("invalid")? });
    apply_scope(&mut params, scope);
    let status = call("VaultDisconnect", params).await?;
    Ok(vault_status_value(&status))
}

async fn vault_github_start(
    authorized_devices: Vec<String>,
    scope: Option<&str>,
) -> Result<Value, String> {
    let mut params = json!({ "authorizedDevices": authorized_devices });
    apply_scope(&mut params, scope);
    let flow = call("GithubConnectStart", params).await?;
    Ok(github_flow_value(&flow))
}

async fn vault_github_poll(flow_id: Option<String>, scope: Option<&str>) -> Result<Value, String> {
    let mut params = json!({ "flowId": flow_id.ok_or("invalid")? });
    apply_scope(&mut params, scope);
    let progress = call("GithubConnectPoll", params).await?;
    Ok(github_poll_value(&progress))
}

async fn on_machine(
    method: &str,
    chat: Option<String>,
    machine: Option<String>,
    scope: Option<&str>,
) -> Result<Value, String> {
    let mut params = json!({ "chatId": chat.ok_or("invalid")? });
    if let Some(machine) = machine {
        params["machine"] = Json::from(machine);
    }
    apply_scope(&mut params, scope);
    let session = engine::get().call(method, params).await.map_err(|error| wake_failure(&error))?;
    Ok(session_value(&session))
}

fn wake_failure(error: &str) -> String {
    eprintln!("zeron-zgx: cloud: a machine's action failed: {error}");
    let mapped = map_cloud_error(error);
    if mapped != "failed" {
        return mapped;
    }
    crate::sessions::cloud_words(error)
}

async fn open_link(method: &str, params: Json) -> Result<Value, String> {
    let link = call(method, params).await?;
    let url = link["url"].as_str().ok_or("failed")?;
    if !url.starts_with("https://") {
        return Err("failed".into());
    }
    crate::github::open_page(url);
    Ok(Value::Bool(true))
}

fn is_day(day: &str) -> bool {
    let b = day.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

fn num(v: &Json) -> Value {
    v.as_f64().map_or(Value::Nil, Value::from)
}

fn str_or_nil(v: &Json) -> Value {
    v.as_str().filter(|s| !s.is_empty()).map_or(Value::Nil, Value::from)
}

fn opt_bool(v: &Json) -> Value {
    v.as_bool().map_or(Value::Nil, Value::Bool)
}

fn status_value(s: &Json) -> Value {
    Value::record([
        ("state", Value::from(s["state"].as_str().unwrap_or("off"))),
        ("available", Value::Bool(s["available"].as_bool() == Some(true))),
        ("device", str_or_nil(&s["deviceId"])),
        ("credits", num(&s["credits"])),
        ("error", str_or_nil(&s["error"])),
        ("failed_action", str_or_nil(&s["failedAction"])),
        ("awake", num(&s["awakeSessions"])),
        ("max_awake", num(&s["maxAwakeSessions"])),
        ("machines", machines_value(&s["machines"])),
        ("machine", str_or_nil(&s["machine"])),
        ("reach", str_or_nil(&s["reach"])),
        ("scope", str_or_nil(&s["scope"])),
        ("org_cloud_enabled", opt_bool(&s["orgCloudEnabled"])),
        ("is_admin", opt_bool(&s["isAdmin"])),
        ("member_monthly_credits", num(&s["memberMonthlyCredits"])),
        ("member_monthly_cap", num(&s["memberMonthlyCap"])),
    ])
}

fn is_reach(reach: &str) -> bool {
    matches!(reach, "devices" | "isolated")
}

fn machines_value(list: &Json) -> Value {
    let machines: Vec<Value> = list
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["id"].is_string())
        .map(|m| {
            Value::record([
                ("id", Value::from(m["id"].as_str().unwrap_or_default())),
                ("name", str_or_nil(&m["name"])),
                ("vcpu", Value::from(m["vcpu"].as_f64().unwrap_or(0.0))),
                ("memory_gb", Value::from(m["memoryGB"].as_f64().unwrap_or(0.0))),
                ("disk_gb", Value::from(m["diskGiB"].as_f64().unwrap_or(0.0))),
                ("rate", Value::from(m["creditMultiplier"].as_f64().unwrap_or(1.0))),
            ])
        })
        .collect();
    Value::List(machines.into())
}

fn sessions_value(listed: &Json) -> Value {
    Value::List(listed["sessions"].as_array().into_iter().flatten().map(session_value).collect::<Vec<_>>().into())
}

fn session_value(s: &Json) -> Value {
    let disk = if s["disk"].is_object() {
        Value::record([
            ("used", Value::from(s["disk"]["usedGiB"].as_f64().unwrap_or(0.0))),
            ("capacity", Value::from(s["disk"]["capacityGiB"].as_f64().unwrap_or(0.0))),
            ("level", Value::from(s["disk"]["level"].as_str().unwrap_or("ok"))),
        ])
    } else {
        Value::Nil
    };
    let blocked = if s["wakeBlocked"].is_object() {
        Value::record([("reason", str_or_nil(&s["wakeBlocked"]["reason"])), ("needed", num(&s["wakeBlocked"]["neededGiB"]))])
    } else {
        Value::Nil
    };
    Value::record([
        ("chat", Value::from(s["chatId"].as_str().unwrap_or_default())),
        ("device", Value::from(s["deviceId"].as_str().unwrap_or_default())),
        ("state", Value::from(s["state"].as_str().unwrap_or("off"))),
        ("space", Value::from(s["spaceId"].as_str().unwrap_or_default())),
        ("repo", str_or_nil(&s["repo"])),
        ("error", str_or_nil(&s["error"])),
        ("failed_action", str_or_nil(&s["failedAction"])),
        ("machine", str_or_nil(&s["machine"])),
        ("reach", str_or_nil(&s["reach"])),
        ("stage", str_or_nil(&s["stage"])),
        ("disk", disk),
        ("wake_blocked", blocked),
        ("expires", s["expiresAt"].as_f64().map_or(Value::Nil, |ms| Value::from(ms / 1000.0))),
        ("restored", s["storeRecoveredAt"].as_f64().map_or(Value::Nil, |ms| Value::from(ms / 1000.0))),
        ("created_by_user_id", str_or_nil(&s["createdByUserId"])),
        ("scope", str_or_nil(&s["scope"])),
    ])
}

fn usage_value(u: &Json) -> Value {
    let days: Vec<Value> = u["days"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| {
            Some(Value::record([
                ("day", Value::from(d["day"].as_str()?)),
                ("credits", Value::from(d["credits"].as_f64().unwrap_or(0.0))),
            ]))
        })
        .collect();
    Value::record([
        ("days", Value::List(days.into())),
        ("credits", Value::from(u["credits"].as_f64().unwrap_or(0.0))),
        ("balance", Value::from(u["balance"].as_f64().unwrap_or(0.0))),
        ("available", Value::Bool(u["available"].as_bool() == Some(true))),
    ])
}

fn repos_value(listed: &Json) -> Value {
    let mut repos: Vec<&Json> = listed["repos"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["fullName"].is_string())
        .collect();
    repos.sort_by(|a, b| {
        let pushed = |r: &Json| r["pushedAt"].as_i64().unwrap_or(0);
        let name = |r: &Json| r["fullName"].as_str().unwrap_or_default().to_ascii_lowercase();
        pushed(b).cmp(&pushed(a)).then_with(|| name(a).cmp(&name(b)))
    });
    Value::List(
        repos
            .into_iter()
            .map(|r| {
                Value::record([
                    ("name", Value::from(r["fullName"].as_str().unwrap_or_default())),
                    ("private", Value::Bool(r["private"].as_bool() == Some(true))),
                    ("branch", str_or_nil(&r["defaultBranch"])),
                    ("clone_url", str_or_nil(&r["cloneUrl"])),
                    ("pushed", Value::from(r["pushedAt"].as_f64().unwrap_or(0.0) / 1000.0)),
                    ("account", str_or_nil(&r["account"])),
                    ("accounts", accounts_value(&r["accounts"])),
                    ("installation", num(&r["installationId"])),
                ])
            })
            .collect::<Vec<_>>()
            .into(),
    )
}

fn accounts_value(accounts: &Json) -> Value {
    let Some(list) = accounts.as_array() else {
        return Value::Nil;
    };
    Value::List(list.iter().filter_map(|a| a.as_str().map(Value::from)).collect::<Vec<_>>().into())
}

fn branches_value(found: &Json, default: Option<&str>) -> Value {
    let mut names: Vec<&str> = found.as_array().into_iter().flatten().filter_map(|r| r["name"].as_str()).collect();
    if let Some(default) = default
        && let Some(at) = names.iter().position(|n| *n == default)
    {
        let d = names.remove(at);
        names.insert(0, d);
    }
    let first = names.first().copied();
    Value::List(
        names
            .into_iter()
            .map(|name| {
                let current = default.map_or(Some(name) == first, |d| d == name);
                Value::record([("name", Value::from(name)), ("current", Value::Bool(current))])
            })
            .collect::<Vec<_>>()
            .into(),
    )
}

fn plan_value(p: &Json) -> Value {
    Value::record([
        ("id", Value::from(p["id"].as_str().unwrap_or_default())),
        ("name", Value::from(p["name"].as_str().unwrap_or_default())),
        ("price_cents", Value::from(p["priceCents"].as_f64().unwrap_or(0.0))),
        ("monthly_credits", Value::from(p["monthlyCredits"].as_f64().unwrap_or(0.0))),
    ])
}

fn billing_value(b: &Json) -> Value {
    let credits = &b["credits"];
    let secs = |v: &Json| v.as_f64().map_or(Value::Nil, |ms| Value::from(ms / 1000.0));
    let plan = if b["plan"].is_object() {
        let p = &b["plan"];
        Value::record([
            ("id", Value::from(p["id"].as_str().unwrap_or_default())),
            ("name", Value::from(p["name"].as_str().unwrap_or_default())),
            ("price_cents", Value::from(p["priceCents"].as_f64().unwrap_or(0.0))),
            ("monthly_credits", Value::from(p["monthlyCredits"].as_f64().unwrap_or(0.0))),
            ("status", Value::from(p["status"].as_str().unwrap_or("active"))),
            ("period_end", secs(&p["periodEnd"])),
            ("cancel_at_period_end", Value::Bool(p["cancelAtPeriodEnd"].as_bool() == Some(true))),
        ])
    } else {
        Value::Nil
    };
    let plans: Vec<Value> = b["plans"].as_array().into_iter().flatten().map(plan_value).collect();
    Value::record([
        ("available", Value::Bool(b["available"].as_bool() == Some(true))),
        ("plan", plan),
        (
            "credits",
            Value::record([
                ("monthly", Value::from(credits["monthly"].as_f64().unwrap_or(0.0))),
                ("monthly_total", Value::from(credits["monthlyTotal"].as_f64().unwrap_or(0.0))),
                ("monthly_ends", secs(&credits["monthlyEndsAt"])),
                ("extra", Value::from(credits["extra"].as_f64().unwrap_or(0.0))),
                ("total", Value::from(credits["total"].as_f64().unwrap_or(0.0))),
            ]),
        ),
        ("plans", Value::List(plans.into())),
        (
            "pack",
            Value::record([
                ("price_cents", Value::from(b["pack"]["priceCents"].as_f64().unwrap_or(0.0))),
                ("credits", Value::from(b["pack"]["credits"].as_f64().unwrap_or(0.0))),
            ]),
        ),
        ("has_customer", Value::Bool(b["hasCustomer"].as_bool() == Some(true))),
        ("scope", str_or_nil(&b["scope"])),
        ("is_admin", opt_bool(&b["isAdmin"])),
    ])
}

fn member_usage_value(v: &Json) -> Value {
    let members: Vec<Value> = v["members"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| {
            Value::record([
                ("user_id", Value::from(m["userId"].as_str().unwrap_or_default())),
                ("credits", Value::from(m["credits"].as_f64().unwrap_or(0.0))),
                ("seconds", Value::from(m["seconds"].as_f64().unwrap_or(0.0))),
                ("dollars", Value::from(m["dollars"].as_f64().unwrap_or(0.0))),
                ("sessions", Value::from(m["sessions"].as_f64().unwrap_or(0.0))),
                ("cap", num(&m["cap"])),
                ("remaining_cap", num(&m["remainingCap"])),
                ("cap_exceeded", Value::Bool(m["capExceeded"].as_bool() == Some(true))),
            ])
        })
        .collect();
    Value::record([
        ("month", str_or_nil(&v["month"])),
        ("org_cap", num(&v["orgCap"])),
        ("total_credits", Value::from(v["totalCredits"].as_f64().unwrap_or(0.0))),
        ("members", Value::List(members.into())),
    ])
}

fn vault_status_value(v: &Json) -> Value {
    let secs = |x: &Json| x.as_f64().map_or(Value::Nil, |ms| Value::from(ms / 1000.0));
    let connections: Vec<Value> = v["connections"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            Value::record([
                ("provider", Value::from(c["provider"].as_str().unwrap_or_default())),
                ("status", Value::from(c["status"].as_str().unwrap_or("connected"))),
                ("authorized_devices", accounts_value(&c["authorizedDevices"])),
                ("account", str_or_nil(&c["account"])),
                ("updated_at", secs(&c["updatedAt"])),
                ("accounts", num(&c["accounts"])),
                ("has_active", Value::Bool(c["hasActive"].as_bool() == Some(true))),
            ])
        })
        .collect();
    let devices: Vec<Value> = v["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|d| {
            Value::record([
                ("device_id", Value::from(d["deviceId"].as_str().unwrap_or_default())),
                ("kind", Value::from(d["kind"].as_str().unwrap_or_default())),
                ("enrolled_at", secs(&d["enrolledAt"])),
                ("revoked_at", secs(&d["revokedAt"])),
                ("parent_id", str_or_nil(&d["parentId"])),
            ])
        })
        .collect();
    Value::record([
        ("available", Value::Bool(v["available"].as_bool() == Some(true))),
        ("scope", str_or_nil(&v["scope"])),
        ("allow_local_vault_leases", opt_bool(&v["allowLocalVaultLeases"])),
        ("is_admin", opt_bool(&v["isAdmin"])),
        ("github_install_url", str_or_nil(&v["githubInstallUrl"])),
        ("connections", Value::List(connections.into())),
        ("devices", Value::List(devices.into())),
    ])
}

fn github_flow_value(f: &Json) -> Value {
    Value::record([
        ("flow_id", Value::from(f["flowId"].as_str().unwrap_or_default())),
        ("user_code", Value::from(f["userCode"].as_str().unwrap_or_default())),
        ("verification_uri", Value::from(f["verificationUri"].as_str().unwrap_or_default())),
        ("interval_secs", Value::from(f["intervalSecs"].as_f64().unwrap_or(5.0))),
        ("expires_at", num(&f["expiresAt"])),
    ])
}

fn github_poll_value(p: &Json) -> Value {
    Value::record([
        ("state", Value::from(p["state"].as_str().unwrap_or("pending"))),
        ("account", str_or_nil(&p["account"])),
        ("already_connected", Value::Bool(p["alreadyConnected"].as_bool() == Some(true))),
        ("error", str_or_nil(&p["error"])),
    ])
}

fn speculative_wake_enabled_from(value: Option<&str>) -> bool {
    !value.is_some_and(|raw| matches!(raw.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off"))
}

fn speculative_wake_enabled() -> bool {
    speculative_wake_enabled_from(std::env::var("ZERON_SPECULATIVE_WAKE").ok().as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machines_and_a_session_read_as_the_scripts_expect() {
        let status = json!({ "state": "ready", "available": true, "deviceId": "cloud-1", "machine": "large", "reach": "isolated",
            "machines": [{ "id": "xlarge", "name": "Extra large", "vcpu": 8, "memoryGB": 32, "diskGiB": 400, "creditMultiplier": 5.56 }] });
        let out: Json = serde_json::from_str(&status_value(&status).to_json()).unwrap();
        assert_eq!(out["machine"], "large");
        assert_eq!(out["reach"], "isolated");
        assert_eq!(out["machines"][0]["disk_gb"], 400.0);
        assert_eq!(out["machines"][0]["memory_gb"], 32.0);
        assert_eq!(out["machines"][0]["rate"], 5.56);

        let session = json!({ "chatId": "c1", "deviceId": "cloud-s1", "state": "sleeping", "repo": "acme/atlas", "machine": "default", "reach": "devices",
            "disk": { "usedGiB": 41.5, "capacityGiB": 50, "level": "warn" },
            "wakeBlocked": { "reason": "disk_too_small", "neededGiB": 150 },
            "expiresAt": 1_800_000_000_000_i64, "storeRecoveredAt": 1_799_000_000_000_i64 });
        let out: Json = serde_json::from_str(&session_value(&session).to_json()).unwrap();
        assert_eq!(out["chat"], "c1");
        assert_eq!(out["reach"], "devices");
        assert_eq!(out["disk"]["used"], 41.5);
        assert_eq!(out["disk"]["level"], "warn");
        assert_eq!(out["wake_blocked"]["needed"], 150.0);
        assert_eq!(out["expires"], 1_800_000_000.0);
        assert_eq!(out["restored"], 1_799_000_000.0);
    }

    #[test]
    fn an_old_edge_s_answers_read_with_nothing_of_the_new_fields() {
        let out: Json = serde_json::from_str(&status_value(&json!({ "state": "ready", "available": true })).to_json()).unwrap();
        assert_eq!(out["machines"].as_array().map(Vec::len), Some(0));
        assert!(out["machine"].is_null());
        assert!(out["reach"].is_null());
        let out: Json = serde_json::from_str(&session_value(&json!({ "chatId": "c", "deviceId": "d", "state": "ready" })).to_json()).unwrap();
        assert!(out["disk"].is_null());
        assert!(out["wake_blocked"].is_null());
        assert!(out["expires"].is_null());
        assert!(out["restored"].is_null());
        assert!(out["machine"].is_null());
        assert!(out["reach"].is_null());
    }

    #[test]
    fn only_the_two_reaches_are_asked_for() {
        assert!(is_reach("devices"));
        assert!(is_reach("isolated"));
        assert!(!is_reach("everything"));
        assert!(!is_reach(""));
    }

    #[test]
    fn a_refused_wake_says_why() {
        assert_eq!(wake_failure("disk_too_small: That machine holds 20 GB."), "disk_too_small");
        assert_eq!(wake_failure("unknown method CloudSessionWake"), "outdated");
        assert_eq!(wake_failure("All 5 of your Cloud sessions that may run at once are busy."), "All 5 of your Cloud sessions that may run at once are busy.");
    }

    #[test]
    fn days_are_checked() {
        assert!(is_day("2026-11-01"));
        assert!(!is_day("2026-11-1"));
        assert!(!is_day("2026/11/01"));
        assert!(!is_day("x026-11-01"));
    }

    #[test]
    fn branches_put_the_default_first() {
        let found = json!([{ "name": "dev" }, { "name": "main" }, { "name": "fix" }]);
        let listed = branches_value(&found, Some("main")).to_json();
        let listed: Json = serde_json::from_str(&listed).unwrap();
        assert_eq!(listed[0]["name"], "main");
        assert_eq!(listed[0]["current"], true);
        assert_eq!(listed[1]["current"], false);
        let none = branches_value(&json!([{ "name": "a" }, { "name": "b" }]), None).to_json();
        let none: Json = serde_json::from_str(&none).unwrap();
        assert_eq!(none[0]["current"], true);
    }

    #[test]
    fn repos_sort_newest_first() {
        let listed = json!({ "repos": [
            { "fullName": "a/old", "pushedAt": 1000, "private": false },
            { "fullName": "a/new", "pushedAt": 5000, "private": true, "defaultBranch": "main" },
        ] });
        let out: Json = serde_json::from_str(&repos_value(&listed).to_json()).unwrap();
        assert_eq!(out[0]["name"], "a/new");
        assert_eq!(out[0]["private"], true);
        assert_eq!(out[0]["branch"], "main");
        assert_eq!(out[0]["pushed"], 5.0);
    }

    #[test]
    fn repos_name_who_reaches_them_when_the_vault_says() {
        let listed = json!({ "repos": [
            { "fullName": "a/both", "pushedAt": 2000, "account": "work-me",
              "accounts": ["work-me", "home-me"], "installationId": 100 },
            { "fullName": "a/old", "pushedAt": 1000 },
        ] });
        let out: Json = serde_json::from_str(&repos_value(&listed).to_json()).unwrap();
        assert_eq!(out[0]["account"], "work-me");
        assert_eq!(out[0]["accounts"], json!(["work-me", "home-me"]));
        assert_eq!(out[0]["installation"], 100.0);
        assert!(out[1]["account"].is_null());
        assert!(out[1]["accounts"].is_null());
        assert!(out[1]["installation"].is_null());
    }

    #[test]
    fn org_cloud_devices_status_sessions_vault_and_member_usage_map_cleanly() {
        assert!(is_org_cloud_device("org-cloud-1"));
        assert!(!is_org_cloud_device("cloud-1"));
        assert!(is_cloud_device_id("cloud-1"));
        assert!(is_cloud_device_id("org-cloud-1"));
        assert!(is_cloud_device("org-cloud-9", ""));
        assert!(is_cloud_device("cloud-9", ""));

        let status = json!({
            "state": "ready",
            "available": true,
            "deviceId": "org-cloud-1",
            "scope": "org",
            "orgCloudEnabled": true,
            "isAdmin": true,
            "memberMonthlyCredits": 120.0,
            "memberMonthlyCap": 500.0
        });
        let out: Json = serde_json::from_str(&status_value(&status).to_json()).unwrap();
        assert_eq!(out["scope"], "org");
        assert_eq!(out["org_cloud_enabled"], true);
        assert_eq!(out["is_admin"], true);
        assert_eq!(out["member_monthly_credits"], 120.0);
        assert_eq!(out["member_monthly_cap"], 500.0);

        let session = json!({
            "chatId": "c-org",
            "deviceId": "org-cloud-s1",
            "state": "ready",
            "createdByUserId": "user_2",
            "scope": "org"
        });
        let out: Json = serde_json::from_str(&session_value(&session).to_json()).unwrap();
        assert_eq!(out["created_by_user_id"], "user_2");
        assert_eq!(out["scope"], "org");

        let usage = json!({
            "month": "2026-12",
            "orgCap": 2000.0,
            "totalCredits": 450.5,
            "members": [{
                "userId": "user_1",
                "credits": 250.0,
                "seconds": 900.0,
                "dollars": 2.5,
                "sessions": 4,
                "cap": 200.0,
                "remainingCap": 0.0,
                "capExceeded": true
            }]
        });
        let out: Json = serde_json::from_str(&member_usage_value(&usage).to_json()).unwrap();
        assert_eq!(out["month"], "2026-12");
        assert_eq!(out["org_cap"], 2000.0);
        assert_eq!(out["total_credits"], 450.5);
        assert_eq!(out["members"][0]["user_id"], "user_1");
        assert_eq!(out["members"][0]["cap_exceeded"], true);

        let vault = json!({
            "available": true,
            "scope": "org",
            "allowLocalVaultLeases": true,
            "isAdmin": true,
            "connections": [{ "provider": "anthropic-key", "status": "connected", "updatedAt": 1_700_000_000_000_i64 }],
            "devices": [{ "deviceId": "dev-1", "kind": "local", "enrolledAt": 1_700_000_000_000_i64 }]
        });
        let out: Json = serde_json::from_str(&vault_status_value(&vault).to_json()).unwrap();
        assert_eq!(out["scope"], "org");
        assert_eq!(out["allow_local_vault_leases"], true);
        assert_eq!(out["is_admin"], true);
        assert_eq!(out["connections"][0]["provider"], "anthropic-key");
        assert_eq!(out["devices"][0]["device_id"], "dev-1");
    }

    #[test]
    fn org_scope_guard_and_error_codes_preserve_expected_outcomes() {
        let req_org = Some("org_a".to_string());
        assert!(check_org_scope(3, &req_org, 3, Some("org_a")).is_ok());
        assert_eq!(check_org_scope(4, &req_org, 3, Some("org_a")).unwrap_err(), "stale");
        assert_eq!(check_org_scope(3, &req_org, 3, Some("org_b")).unwrap_err(), "stale");
        assert_eq!(check_org_scope(3, &req_org, 3, None).unwrap_err(), "stale");

        assert_eq!(map_cloud_error("member_spend_cap_exceeded: Monthly limit reached"), "member_spend_cap_exceeded");
        assert_eq!(map_cloud_error("org_cloud_disabled"), "org_cloud_disabled");
        assert_eq!(map_cloud_error("local_vault_leases_disabled"), "local_vault_leases_disabled");
        assert_eq!(map_cloud_error("membership_revoked"), "membership_revoked");
        assert_eq!(map_cloud_error("unknown method OrgCloudMemberUsage"), "outdated");
    }

    #[test]
    fn speculative_wake_env_respects_kill_switch() {
        assert!(speculative_wake_enabled_from(None));
        assert!(speculative_wake_enabled_from(Some("1")));
        assert!(speculative_wake_enabled_from(Some("true")));
        assert!(!speculative_wake_enabled_from(Some("0")));
        assert!(!speculative_wake_enabled_from(Some(" false ")));
        assert!(!speculative_wake_enabled_from(Some("OFF")));
    }
}
