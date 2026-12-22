use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use serde::Deserialize;
use cielon_proto::providers::{
    CloudCredential, cloud_credentials, cloud_login_options, cloud_login_vault, groups_by_provider,
    provider_name, runs_on_cloud,
};
use cielon_proto::{
    AgentAccount, AgentAccountsSnapshot, AgentAuthKind, AgentUsageWindow, CLOUD_ACCOUNTS_DEVICE,
    CloudScope, HarnessId, VaultAccount, VaultConnectionStatus, VaultProvider,
};
use cielon_rpc::{RpcError, RpcReply, methods, parse_params};

use crate::agent_accounts::AgentAccounts;
use crate::cloud_client::CloudClient;

const USAGE_TTL: Duration = Duration::from_secs(5 * 60);

const ORG_CLOUD_NO_SIGN_IN: &str = "Organization Cloud only supports team API keys — add an API key in Settings → Providers → Org Cloud instead of signing in with an individual account.";

const ORIGINAL_PROVIDERS: [VaultProvider; 5] = [
    VaultProvider::Codex,
    VaultProvider::Claude,
    VaultProvider::Github,
    VaultProvider::AnthropicKey,
    VaultProvider::OpenaiKey,
];

pub(crate) fn handles(method: &str) -> bool {
    matches!(
        method,
        methods::LIST_AGENT_ACCOUNTS
            | methods::ACTIVATE_AGENT_ACCOUNT
            | methods::FORGET_AGENT_ACCOUNT
            | methods::RENAME_AGENT_ACCOUNT
            | methods::START_AGENT_LOGIN
            | methods::COMPLETE_AGENT_LOGIN
            | methods::POLL_AGENT_LOGIN
            | methods::CANCEL_AGENT_LOGIN
    )
}

fn cloud_harnesses() -> impl Iterator<Item = HarnessId> {
    HarnessId::ALL.into_iter().filter(|h| runs_on_cloud(*h))
}

fn cloud_vault_providers() -> Vec<VaultProvider> {
    let mut out: Vec<VaultProvider> = Vec::new();
    for credential in cloud_harnesses().flat_map(cloud_credentials) {
        if !out.contains(&credential.vault) {
            out.push(credential.vault);
        }
    }
    out
}

fn credential_of(harness: HarnessId, provider: VaultProvider) -> Option<&'static CloudCredential> {
    cloud_credentials(harness)
        .iter()
        .find(|c| c.vault == provider)
}

fn failed(error: impl std::fmt::Display) -> RpcError {
    RpcError::Failed(error.to_string())
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ListParams {
    #[serde(default)]
    force_usage: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AccountParams {
    harness: HarnessId,
    account_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenameParams {
    harness: HarnessId,
    account_id: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartParams {
    harness: HarnessId,
    #[serde(default)]
    provider: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CompleteParams {
    login_id: String,
    code: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoginParams {
    login_id: String,
}

pub(crate) async fn dispatch(
    cloud: CloudClient,
    accounts: AgentAccounts,
    method: &str,
    params: serde_json::Value,
) -> Result<RpcReply, RpcError> {
    forget_active_accounts();
    match method {
        methods::LIST_AGENT_ACCOUNTS => {
            let p: ListParams = parse_params(params).unwrap_or_default();
            RpcReply::value(&snapshot(&cloud, p.force_usage.unwrap_or(false)).await?)
        }
        methods::ACTIVATE_AGENT_ACCOUNT => {
            let p: AccountParams = parse_params(params)?;
            let (provider, slot) = account_ref(p.harness, &p.account_id)?;
            if cloud.scope() == CloudScope::Org && !provider.is_api_key() {
                return Err(RpcError::Failed(ORG_CLOUD_NO_SIGN_IN.into()));
            }
            cloud
                .vault_activate(provider, Some(slot))
                .await
                .map_err(failed)?;
            if cloud.scope() != CloudScope::Org
                && let Some(login) = login_stepping_aside(p.harness, provider)
            {
                cloud.vault_activate(login, None).await.map_err(failed)?;
            }
            RpcReply::value(&snapshot(&cloud, false).await?)
        }
        methods::FORGET_AGENT_ACCOUNT => {
            let p: AccountParams = parse_params(params)?;
            let (provider, slot) = forget_account_ref(p.harness, &p.account_id)?;
            cloud.vault_forget(provider, slot).await.map_err(failed)?;
            forget_usage(cloud.scope(), provider, slot);
            RpcReply::value(&snapshot(&cloud, false).await?)
        }
        methods::RENAME_AGENT_ACCOUNT => {
            let p: RenameParams = parse_params(params)?;
            let (provider, slot) = account_ref(p.harness, &p.account_id)?;
            if !provider.is_api_key() {
                return Err(RpcError::Failed("Only an API key takes a name here.".into()));
            }
            let renamed = cloud.vault_rename(provider, slot, &p.name).await.map_err(failed)?;
            match snapshot_knowing(&cloud, false, Some((provider, renamed))).await {
                Ok(snapshot) => RpcReply::value(&snapshot),
                Err(error) => {
                    tracing::warn!(%error, "Cloud accounts: renamed, but the list didn't refresh");
                    RpcReply::value(&serde_json::json!({ "renamed": true }))
                }
            }
        }
        methods::START_AGENT_LOGIN => {
            let p: StartParams = parse_params(params)?;
            if cloud.scope() == CloudScope::Org {
                return Err(RpcError::Failed(ORG_CLOUD_NO_SIGN_IN.into()));
            }
            let provider = p.provider.as_deref().filter(|p| !p.is_empty());
            let vault = cloud_login_vault(p.harness, provider)
                .ok_or_else(|| no_cloud_sign_in(p.harness, provider))?;
            if !cloud.is_available() {
                return Err(RpcError::Failed(crate::cloud_client::UNAVAILABLE.into()));
            }
            let device = cloud
                .status()
                .await
                .map_err(failed)?
                .device_id
                .ok_or_else(|| {
                    RpcError::Failed("Turn Cloud on in Settings → Cloud first.".into())
                })?;
            let catalog = catalog_publisher(cloud.clone());
            let sink = crate::cloud_client::vault_upload_sink(cloud, vault, vec![device]);
            let start = accounts
                .start_capture_login_with(p.harness, provider, sink, Some(catalog))
                .await
                .map_err(failed)?;
            RpcReply::value(&start)
        }
        methods::POLL_AGENT_LOGIN => {
            let p: LoginParams = parse_params(params)?;
            RpcReply::value(&accounts.poll_login(&p.login_id).await.map_err(failed)?)
        }
        methods::CANCEL_AGENT_LOGIN => {
            let p: LoginParams = parse_params(params)?;
            accounts.cancel_login(&p.login_id);
            RpcReply::value(&serde_json::json!({ "ok": true }))
        }
        methods::COMPLETE_AGENT_LOGIN => {
            let p: CompleteParams = parse_params(params)?;
            accounts
                .complete_login(&p.login_id, &p.code)
                .await
                .map_err(failed)?;
            RpcReply::value(&snapshot(&cloud, false).await?)
        }
        other => Err(RpcError::UnknownMethod(other.to_string())),
    }
}

fn not_cloud(harness: HarnessId) -> RpcError {
    RpcError::Failed(format!("{} doesn't run on Cloud", provider_name(harness)))
}

fn no_cloud_sign_in(harness: HarnessId, provider: Option<&str>) -> RpcError {
    if !runs_on_cloud(harness) {
        return not_cloud(harness);
    }
    let name = provider_name(harness);
    if cloud_login_options(harness).is_empty() {
        return RpcError::Failed(format!(
            "{name} on Cloud uses API keys — add one in Settings → Providers → Cloud."
        ));
    }
    let what = provider
        .map(|p| cielon_proto::providers::account_group_label(harness, p))
        .unwrap_or_else(|| name.to_string());
    RpcError::Failed(format!("{name} on Cloud can't sign in to {what}."))
}

fn login_stepping_aside(harness: HarnessId, provider: VaultProvider) -> Option<VaultProvider> {
    let login = provider.login_it_replaces()?;
    let key = credential_of(harness, provider)?;
    let login_credential = credential_of(harness, login)?;
    (login_credential.group == key.group).then_some(login)
}

fn account_ref(harness: HarnessId, account_id: &str) -> Result<(VaultProvider, &str), RpcError> {
    parse_account_ref(harness, account_id, false)
}

fn forget_account_ref(
    harness: HarnessId,
    account_id: &str,
) -> Result<(VaultProvider, &str), RpcError> {
    parse_account_ref(harness, account_id, true)
}

fn is_legacy_provider(harness: HarnessId, provider: VaultProvider) -> bool {
    matches!(
        (harness, provider),
        (HarnessId::Antigravity, VaultProvider::Antigravity)
            | (
                HarnessId::Pi,
                VaultProvider::Codex | VaultProvider::Claude | VaultProvider::Copilot
            )
            | (
                HarnessId::Opencode,
                VaultProvider::Codex | VaultProvider::Copilot
            )
            | (
                HarnessId::Hermes,
                VaultProvider::Codex | VaultProvider::XaiOauth
            )
    )
}

fn parse_account_ref(
    harness: HarnessId,
    account_id: &str,
    allow_legacy: bool,
) -> Result<(VaultProvider, &str), RpcError> {
    if !runs_on_cloud(harness) {
        return Err(not_cloud(harness));
    }
    let (provider, slot) = account_id
        .split_once(':')
        .and_then(|(p, slot)| Some((VaultProvider::parse(p)?, slot)))
        .filter(|(p, slot)| {
            !slot.is_empty()
                && (credential_of(harness, *p).is_some()
                    || (allow_legacy && is_legacy_provider(harness, *p)))
        })
        .ok_or_else(|| RpcError::Failed(format!("Unknown Cloud account {account_id}")))?;
    Ok((provider, slot))
}

async fn snapshot(
    cloud: &CloudClient,
    force_usage: bool,
) -> Result<AgentAccountsSnapshot, RpcError> {
    snapshot_knowing(cloud, force_usage, None).await
}

async fn snapshot_knowing(
    cloud: &CloudClient,
    force_usage: bool,
    known: Option<(VaultProvider, Vec<VaultAccount>)>,
) -> Result<AgentAccountsSnapshot, RpcError> {
    let scope = cloud.scope();
    let providers: Vec<VaultProvider> = cloud_vault_providers()
        .into_iter()
        .filter(|p| known.as_ref().is_none_or(|(k, _)| k != p))
        .collect();
    let fetched = futures::future::join_all(
        providers
            .iter()
            .map(|provider| async move { (*provider, cloud.vault_accounts(*provider).await) }),
    )
    .await;
    let mut by_provider: HashMap<VaultProvider, Vec<VaultAccount>> = known.into_iter().collect();
    for (provider, listed) in fetched {
        match listed {
            Ok(listed) => {
                by_provider.insert(provider, listed);
            }
            Err(error)
                if ORIGINAL_PROVIDERS.contains(&provider)
                    && (scope != CloudScope::Org || provider.is_api_key()) =>
            {
                return Err(failed(error));
            }
            Err(error) => {
                tracing::warn!(provider = provider.as_str(), %error, "Cloud accounts: provider unreadable");
            }
        }
    }
    let logins: Vec<(VaultProvider, String)> = by_provider
        .iter()
        .filter(|(provider, _)| usage_harness(**provider).is_some())
        .filter(|(provider, _)| scope != CloudScope::Org || provider.is_api_key())
        .flat_map(|(provider, accounts)| {
            accounts
                .iter()
                .filter(|a| (a.kind == "oauth" || *provider == VaultProvider::AnthropicKey) && a.status == VaultConnectionStatus::Connected)
                .map(move |a| (*provider, a.slot.clone()))
        })
        .collect();
    let read = futures::future::join_all(logins.iter().map(|(provider, slot)| async move {
        let harness = usage_harness(*provider).unwrap_or(HarnessId::Codex);
        (
            (*provider, slot.clone()),
            usage(cloud, harness, *provider, slot, force_usage).await,
        )
    }))
    .await;
    let usages: HashMap<(VaultProvider, String), CachedUsage> = read.into_iter().collect();
    let accounts = cloud_harnesses()
        .flat_map(|harness| card(harness, scope, &by_provider, &usages))
        .collect();
    Ok(AgentAccountsSnapshot {
        accounts,
        warnings: Vec::new(),
    })
}

fn usage_harness(provider: VaultProvider) -> Option<HarnessId> {
    match provider {
        VaultProvider::Claude | VaultProvider::AnthropicKey => Some(HarnessId::ClaudeCode),
        VaultProvider::Codex => Some(HarnessId::Codex),
        _ => None,
    }
}

fn card(
    harness: HarnessId,
    scope: CloudScope,
    by_provider: &HashMap<VaultProvider, Vec<VaultAccount>>,
    usages: &HashMap<(VaultProvider, String), CachedUsage>,
) -> Vec<AgentAccount> {
    let grouped = groups_by_provider(harness);
    let mut taken: HashSet<&str> = HashSet::new();
    let mut out = Vec::new();
    for credential in cloud_credentials(harness) {
        let Some(accounts) = by_provider.get(&credential.vault) else {
            continue;
        };
        let org_legacy_oauth = scope == CloudScope::Org && !credential.vault.is_api_key();
        let in_use = !org_legacy_oauth && !taken.contains(credential.group);
        for account in accounts {
            let mut row = to_agent_account(
                harness,
                credential.vault,
                account,
                account.active && account.status == VaultConnectionStatus::Connected && in_use,
                usages
                    .get(&(credential.vault, account.slot.clone()))
                    .cloned(),
                grouped.then(|| credential.group.to_string()),
            );
            if org_legacy_oauth {
                row.switchable = false;
                row.usage_error = Some(
                    "Organization Cloud uses API keys only — remove this legacy account and add a team API key.".into(),
                );
            }
            out.push(row);
        }
        if !org_legacy_oauth
            && accounts
                .iter()
                .any(|a| a.active && a.status == VaultConnectionStatus::Connected)
        {
            taken.insert(credential.group);
        }
    }
    out
}

fn to_agent_account(
    harness: HarnessId,
    provider: VaultProvider,
    account: &VaultAccount,
    active: bool,
    usage: Option<CachedUsage>,
    group: Option<String>,
) -> AgentAccount {
    let reconnect = account.status == VaultConnectionStatus::NeedsReconnect;
    let api_key = account.kind == "api-key";
    let (windows, plan, fetched_at, usage_error) = match usage {
        Some(usage) => (
            usage.windows,
            usage.plan,
            Some(usage.fetched_at),
            usage.error,
        ),
        None => (Vec::new(), None, None, None),
    };
    let label = account.account.as_deref();
    let label_is_email = label.is_some_and(|l| l.contains('@'));
    let vendor = provider.key_vendor();
    let names_plan = matches!(provider, VaultProvider::Claude | VaultProvider::Codex);
    let display_name = account.display_name.clone().or_else(|| {
        if api_key || names_plan || label_is_email {
            return None;
        }
        label
            .map(str::to_string)
            .or_else(|| login_name(provider).map(str::to_string))
    });
    AgentAccount {
        id: format!("{}:{}", provider.as_str(), account.slot),
        harness,
        email: if api_key {
            None
        } else {
            account
                .email
                .clone()
                .or_else(|| label.filter(|_| label_is_email).map(str::to_string))
        },
        plan_label: plan.or_else(|| account.plan.clone()).or_else(|| {
            if api_key {
                Some(match vendor {
                    Some(vendor)
                        if cloud_credentials(harness)
                            .iter()
                            .filter(|c| c.vault.is_api_key())
                            .count()
                            > 1 =>
                    {
                        format!("{vendor} API key {}", label.unwrap_or_default())
                    }
                    _ => format!("API key {}", label.unwrap_or_default()),
                })
            } else if names_plan {
                label.filter(|_| !label_is_email).map(plan_name)
            } else {
                None
            }
        }),
        active,
        usage_windows: windows,
        codex_reset_credits: None,
        usage_fetched_at: fetched_at,
        usage_error: if reconnect {
            Some("Sign in again — Cloud can no longer use this login".into())
        } else {
            usage_error
        },
        display_name,
        organization: account.organization.clone(),
        auth_kind: Some(if api_key {
            AgentAuthKind::ApiKey
        } else {
            AgentAuthKind::Oauth
        }),
        switchable: !reconnect,
        saved_at: Some(account.updated_at),
        provider: group,
    }
}

fn login_name(provider: VaultProvider) -> Option<&'static str> {
    Some(match provider {
        VaultProvider::Grok => "Grok account",
        VaultProvider::XaiOauth => "xAI account",
        VaultProvider::Nous => "Nous Portal account",
        VaultProvider::Antigravity => "Google account",
        VaultProvider::Muse => "Meta account",
        VaultProvider::Devin => "Devin account",
        VaultProvider::Copilot => "GitHub Copilot account",
        _ => return None,
    })
}

fn plan_name(subscription: &str) -> String {
    let mut chars = subscription.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

#[derive(Clone)]
struct CachedUsage {
    windows: Vec<AgentUsageWindow>,
    plan: Option<String>,
    error: Option<String>,
    fetched_at: i64,
    at: Instant,
}

fn usage_cache() -> &'static Mutex<HashMap<String, CachedUsage>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CachedUsage>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn usage_key(scope: CloudScope, provider: VaultProvider, slot: &str) -> String {
    format!("{}:{}:{slot}", scope.as_str(), provider.as_str())
}

fn forget_usage(scope: CloudScope, provider: VaultProvider, slot: &str) {
    usage_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&usage_key(scope, provider, slot));
}

async fn usage(
    cloud: &CloudClient,
    harness: HarnessId,
    provider: VaultProvider,
    slot: &str,
    force: bool,
) -> CachedUsage {
    let key = usage_key(cloud.scope(), provider, slot);
    let cached = usage_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
        .cloned();
    if let Some(cached) = &cached
        && !force
        && cached.at.elapsed() < USAGE_TTL
    {
        return cached.clone();
    }
    let fresh = match cloud.vault_usage(provider, slot).await {
        Ok(body) if provider == VaultProvider::AnthropicKey && body.get("supported").and_then(|v| v.as_bool()) == Some(false) => CachedUsage {
            windows: Vec::new(), plan: None, error: None, at: Instant::now(), fetched_at: crate::now_ms(),
        },
        Ok(body) => match crate::agent_accounts::usage_windows_from_reply(harness, &body) {
            Some((windows, plan)) => CachedUsage {
                windows,
                plan,
                error: None,
                fetched_at: crate::now_ms(),
                at: Instant::now(),
            },
            None => CachedUsage {
                error: Some("Usage unavailable".into()),
                ..stale(cached.as_ref())
            },
        },
        Err(error) if provider == VaultProvider::AnthropicKey => CachedUsage {
            error: Some(error.to_string()),
            ..stale(cached.as_ref())
        },
        Err(error) => match reported_usage(cloud, provider, slot).await {
            Some(reported) => reported,
            None => CachedUsage {
                error: Some(error.to_string()),
                ..stale(cached.as_ref())
            },
        },
    };
    usage_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key, fresh.clone());
    fresh
}

async fn reported_usage(cloud: &CloudClient, provider: VaultProvider, slot: &str) -> Option<CachedUsage> {
    let reports = cloud.reported_usage().await.ok()?;
    reported_for(&reports, provider, slot)
}

fn reported_for(
    reports: &HashMap<String, crate::cloud_client::ReportedUsage>,
    provider: VaultProvider,
    slot: &str,
) -> Option<CachedUsage> {
    let report = reports.get(&format!("{}@{slot}", provider.as_str()))?;
    (!report.windows.is_empty()).then(|| CachedUsage {
        windows: report.windows.clone(),
        plan: report.plan_label.clone(),
        error: None,
        fetched_at: report.at,
        at: Instant::now(),
    })
}

fn stale(previous: Option<&CachedUsage>) -> CachedUsage {
    match previous {
        Some(previous) => CachedUsage {
            at: Instant::now(),
            ..previous.clone()
        },
        None => CachedUsage {
            windows: Vec::new(),
            plan: None,
            error: None,
            fetched_at: crate::now_ms(),
            at: Instant::now(),
        },
    }
}

pub(crate) async fn ready_harnesses(cloud: &CloudClient) -> Option<Vec<HarnessId>> {
    let vault = cloud.vault_status().await.ok().filter(|v| v.available)?;
    Some(ready_from(&vault, cloud.scope()))
}

fn vault_provider_connected(
    vault: &cielon_proto::VaultStatus,
    provider: VaultProvider,
) -> bool {
    vault.connections.iter().any(|c| {
        c.provider == provider
            && c.status == VaultConnectionStatus::Connected
            && (c.has_active || c.accounts == 0)
    })
}

fn ready_from(vault: &cielon_proto::VaultStatus, scope: CloudScope) -> Vec<HarnessId> {
    let org = scope == CloudScope::Org || vault.scope == Some(CloudScope::Org);
    let ready = |provider: VaultProvider| {
        (!org || provider.is_api_key()) && vault_provider_connected(vault, provider)
    };
    cloud_harnesses()
        .filter(|harness| cloud_credentials(*harness).iter().any(|c| ready(c.vault)))
        .collect()
}

/// Computes `ownerDrivenReason` for a Personal Cloud chat running `harness`
/// from an available Personal Vault status, matching the exact credential
/// precedence rules in `CredentialBroker::has_cloud_vault_credential`.
pub(crate) fn personal_cloud_owner_driven_reason_from_vault(
    vault: &cielon_proto::VaultStatus,
    harness: HarnessId,
) -> Option<&'static str> {
    match harness {
        HarnessId::Antigravity => (!vault_provider_connected(vault, VaultProvider::GeminiKey))
            .then_some(crate::doc_host::OWNER_DRIVEN_REASON_ANTIGRAVITY_CONSUMER_OAUTH),
        HarnessId::Codex => {
            let non_consumer = vault_provider_connected(vault, VaultProvider::OpenaiKey)
                && !vault_provider_connected(vault, VaultProvider::Codex);
            (!non_consumer).then_some(crate::doc_host::OWNER_DRIVEN_REASON_CODEX_CONSUMER_OAUTH)
        }
        HarnessId::ClaudeCode => {
            let non_consumer = vault_provider_connected(vault, VaultProvider::AnthropicKey)
                && !vault_provider_connected(vault, VaultProvider::Claude);
            (!non_consumer).then_some(crate::doc_host::OWNER_DRIVEN_REASON_CLAUDE_CONSUMER_OAUTH)
        }
        _ => None,
    }
}

/// Computes `ownerDrivenReason` for a Personal Cloud chat using live Personal
/// Vault status.
///
/// Returns:
/// - `Some(Some(reason))` when consumer OAuth applies and should be stamped.
/// - `Some(None)` when the harness is non-gated or backed by a non-consumer
///   Personal Vault API key (clears `ownerDrivenReason` to `null`).
/// - `None` when the harness is gated but Personal Vault status is temporarily
///   unavailable or unreachable (fail-safe omit without crashing callers).
pub(crate) async fn personal_cloud_owner_driven_reason(
    cloud: &CloudClient,
    harness: HarnessId,
) -> Option<Option<&'static str>> {
    if !matches!(
        harness,
        HarnessId::Antigravity | HarnessId::Codex | HarnessId::ClaudeCode
    ) {
        return Some(None);
    }
    let vault = match cloud.vault_status().await {
        Ok(vault) if vault.available && vault.scope != Some(CloudScope::Org) => vault,
        Ok(_) => return None,
        Err(error) => {
            tracing::debug!(
                harness = harness.as_str(),
                %error,
                "Personal Cloud vault status unavailable while computing ownerDrivenReason"
            );
            return None;
        }
    };
    Some(personal_cloud_owner_driven_reason_from_vault(
        &vault, harness,
    ))
}

pub(crate) fn catalog_publisher(cloud: CloudClient) -> crate::sign_in_catalog::CatalogPublisher {
    std::sync::Arc::new(move |harness, models| {
        let cloud = cloud.clone();
        Box::pin(async move {
            let Some(accounts) = active_accounts(&cloud, harness).await else {
                tracing::info!(harness = harness.as_str(), "sign-in catalog: no active account to keep it for");
                return;
            };
            match cloud.publish_account_models(harness, &models, &accounts).await {
                Ok(()) => tracing::info!(harness = harness.as_str(), models = models.len(), "sign-in catalog: kept"),
                Err(error) => tracing::warn!(harness = harness.as_str(), %error, "sign-in catalog: not kept"),
            }
        })
    })
}

const ACTIVE_ACCOUNTS_TTL: Duration = Duration::from_secs(15);

fn active_accounts_cache() -> &'static Mutex<HashMap<(CloudScope, HarnessId), (Instant, Option<String>)>> {
    static CACHE: OnceLock<Mutex<HashMap<(CloudScope, HarnessId), (Instant, Option<String>)>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

pub(crate) fn forget_active_accounts() {
    active_accounts_cache().lock().unwrap_or_else(PoisonError::into_inner).clear();
}

pub(crate) async fn active_accounts(cloud: &CloudClient, harness: HarnessId) -> Option<String> {
    let key = (cloud.scope(), harness);
    if let Some((at, accounts)) = active_accounts_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
        && at.elapsed() < ACTIVE_ACCOUNTS_TTL
    {
        return accounts.clone();
    }
    let scope = cloud.scope();
    let mut providers: Vec<VaultProvider> = cloud_credentials(harness)
        .iter()
        .map(|c| c.vault)
        .filter(|v| scope != CloudScope::Org || v.is_api_key())
        .collect();
    providers.dedup();
    let listed = futures::future::join_all(
        providers
            .iter()
            .map(|provider| async move { (*provider, cloud.vault_accounts(*provider).await) }),
    )
    .await;
    let mut by_provider = HashMap::new();
    for (provider, accounts) in listed {
        by_provider.insert(provider, accounts.ok()?);
    }
    let accounts = accounts_key(harness, scope, &by_provider);
    active_accounts_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key, (Instant::now(), accounts.clone()));
    accounts
}

fn accounts_key(
    harness: HarnessId,
    scope: CloudScope,
    by_provider: &HashMap<VaultProvider, Vec<VaultAccount>>,
) -> Option<String> {
    let mut taken: HashSet<&str> = HashSet::new();
    let mut accounts = Vec::new();
    for credential in cloud_credentials(harness) {
        if scope == CloudScope::Org && !credential.vault.is_api_key() {
            continue;
        }
        if taken.contains(credential.group) {
            continue;
        }
        let active = by_provider.get(&credential.vault).and_then(|accounts| {
            accounts
                .iter()
                .find(|a| a.active && a.status == VaultConnectionStatus::Connected)
        });
        if let Some(account) = active {
            taken.insert(credential.group);
            accounts.push(format!("{}@{}", credential.vault.as_str(), account.slot));
        }
    }
    accounts.sort_unstable();
    (!accounts.is_empty()).then(|| accounts.join(","))
}

pub(crate) fn is_cloud_accounts_target(target: &str) -> bool {
    target == CLOUD_ACCOUNTS_DEVICE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault(slot: &str, kind: &str, active: bool) -> VaultAccount {
        VaultAccount {
            slot: slot.into(),
            status: VaultConnectionStatus::Connected,
            active,
            kind: kind.into(),
            account: Some(
                if kind == "api-key" {
                    "…abcd"
                } else {
                    "me@x.com"
                }
                .into(),
            ),
            email: (kind != "api-key").then(|| "me@x.com".into()),
            display_name: None,
            organization: None,
            plan: (kind != "api-key").then(|| "Max".into()),
            avatar_url: None,
            authorized_devices: vec!["cloud-1".into()],
            created_at: 1,
            updated_at: 2,
        }
    }

    #[test]
    fn active_accounts_are_the_ones_a_machine_runs_on() {
        let by = |entries: &[(VaultProvider, VaultAccount)]| {
            let mut map: HashMap<VaultProvider, Vec<VaultAccount>> = HashMap::new();
            for (provider, account) in entries {
                map.entry(*provider).or_default().push(account.clone());
            }
            map
        };
        let grok_login = vault("g1", "oauth", true);
        let xai_key = vault("k1", "api-key", true);
        assert_eq!(
            accounts_key(
                HarnessId::Grok,
                CloudScope::Personal,
                &by(&[
                    (VaultProvider::Grok, grok_login.clone()),
                    (VaultProvider::XaiKey, xai_key.clone())
                ])
            )
            .as_deref(),
            Some("grok@g1"),
            "the login, not the key behind it"
        );
        assert_eq!(
            accounts_key(
                HarnessId::Grok,
                CloudScope::Org,
                &by(&[
                    (VaultProvider::Grok, grok_login.clone()),
                    (VaultProvider::XaiKey, xai_key.clone())
                ])
            )
            .as_deref(),
            Some("xai-key@k1"),
            "Org Cloud ignores legacy OAuth logins and uses API keys only"
        );
        let mut broken = grok_login.clone();
        broken.status = VaultConnectionStatus::NeedsReconnect;
        assert_eq!(
            accounts_key(
                HarnessId::Grok,
                CloudScope::Personal,
                &by(&[
                    (VaultProvider::Grok, broken),
                    (VaultProvider::XaiKey, xai_key.clone())
                ])
            )
            .as_deref(),
            Some("xai-key@k1"),
            "a login that no longer works gives way to the key"
        );
        assert_eq!(
            accounts_key(
                HarnessId::Grok,
                CloudScope::Personal,
                &by(&[(VaultProvider::Grok, vault("g2", "oauth", false))])
            ),
            None
        );
        let pi = accounts_key(
            HarnessId::Pi,
            CloudScope::Personal,
            &by(&[
                (VaultProvider::Codex, vault("c1", "oauth", true)),
                (VaultProvider::Claude, vault("a1", "oauth", true)),
                (VaultProvider::Copilot, vault("p1", "oauth", true)),
                (VaultProvider::AnthropicKey, vault("ak1", "api-key", true)),
                (VaultProvider::OpenrouterKey, vault("o1", "api-key", true)),
            ]),
        );
        assert_eq!(pi.as_deref(), Some("anthropic-key@ak1,openrouter-key@o1"));
        assert_eq!(
            pi,
            crate::credentials::credential_accounts("openrouter-key@o1:2,anthropic-key@ak1:4"),
            "the same key a machine's catalog carries"
        );
    }

    #[test]
    fn reported_usage_is_the_accounts_own() {
        let reports: HashMap<String, crate::cloud_client::ReportedUsage> = serde_json::from_value(serde_json::json!({
            "codex@c1": { "windows": [{ "label": "5h", "usedFraction": 0.4, "resetsAt": null }], "planLabel": "ChatGPT Pro", "at": 5 },
            "codex@c2": { "windows": [], "at": 6 }
        }))
        .unwrap();
        let found = reported_for(&reports, VaultProvider::Codex, "c1").unwrap();
        assert_eq!((found.windows.len(), found.plan.as_deref(), found.fetched_at), (1, Some("ChatGPT Pro"), 5));
        assert!(found.error.is_none());
        assert!(reported_for(&reports, VaultProvider::Codex, "c2").is_none(), "nothing in it");
        assert!(reported_for(&reports, VaultProvider::Claude, "c1").is_none(), "another provider's");
    }

    #[test]
    fn a_harness_is_ready_with_an_active_working_login_or_key() {
        let connection = |provider, status, has_active| cielon_proto::VaultConnection {
            provider,
            status,
            authorized_devices: vec![],
            account: None,
            updated_at: 0,
            accounts: 1,
            has_active,
        };
        let vault = |connections| cielon_proto::VaultStatus {
            available: true,
            connections,
            ..Default::default()
        };
        assert_eq!(
            ready_from(&vault(vec![]), CloudScope::Personal),
            Vec::<HarnessId>::new()
        );
        assert_eq!(
            ready_from(
                &vault(vec![
                    connection(
                        VaultProvider::Claude,
                        VaultConnectionStatus::Connected,
                        false
                    ),
                    connection(
                        VaultProvider::Codex,
                        VaultConnectionStatus::NeedsReconnect,
                        true
                    ),
                    connection(
                        VaultProvider::MetaKey,
                        VaultConnectionStatus::Connected,
                        true
                    ),
                ]),
                CloudScope::Personal
            ),
            vec![HarnessId::Muse]
        );
        assert_eq!(
            ready_from(
                &vault(vec![connection(
                    VaultProvider::AnthropicKey,
                    VaultConnectionStatus::Connected,
                    true
                )]),
                CloudScope::Personal
            ),
            vec![
                HarnessId::ClaudeCode,
                HarnessId::Hermes,
                HarnessId::Fx,
                HarnessId::Pi,
                HarnessId::Opencode
            ]
        );
        assert_eq!(
            ready_from(
                &vault(vec![connection(
                    VaultProvider::Codex,
                    VaultConnectionStatus::Connected,
                    true
                )]),
                CloudScope::Personal
            ),
            vec![HarnessId::Codex],
            "ChatGPT OAuth only readies official Codex on Cloud"
        );
        assert_eq!(
            ready_from(
                &vault(vec![connection(
                    VaultProvider::Claude,
                    VaultConnectionStatus::Connected,
                    true
                )]),
                CloudScope::Personal
            ),
            vec![HarnessId::ClaudeCode],
            "Claude OAuth only readies official Claude Code on Cloud"
        );
        assert_eq!(
            ready_from(
                &vault(vec![
                    connection(
                        VaultProvider::Copilot,
                        VaultConnectionStatus::Connected,
                        true
                    ),
                    connection(
                        VaultProvider::XaiOauth,
                        VaultConnectionStatus::Connected,
                        true
                    ),
                ]),
                CloudScope::Personal
            ),
            Vec::<HarnessId>::new(),
            "third-party Copilot and xAI OAuth do not ready Pi, OpenCode, or Hermes on Cloud"
        );
        assert_eq!(
            ready_from(
                &vault(vec![connection(
                    VaultProvider::Nous,
                    VaultConnectionStatus::Connected,
                    true
                )]),
                CloudScope::Personal
            ),
            vec![HarnessId::Hermes]
        );
        assert_eq!(
            ready_from(
                &vault(vec![connection(
                    VaultProvider::Antigravity,
                    VaultConnectionStatus::Connected,
                    true
                )]),
                CloudScope::Personal
            ),
            Vec::<HarnessId>::new(),
            "legacy Antigravity OAuth does not ready Cloud Antigravity"
        );
        assert_eq!(
            ready_from(
                &vault(vec![connection(
                    VaultProvider::GeminiKey,
                    VaultConnectionStatus::Connected,
                    true
                )]),
                CloudScope::Personal
            ),
            vec![
                HarnessId::Hermes,
                HarnessId::Pi,
                HarnessId::Opencode,
                HarnessId::Antigravity,
            ]
        );
        assert_eq!(
            ready_from(
                &vault(vec![
                    connection(
                        VaultProvider::Claude,
                        VaultConnectionStatus::Connected,
                        true
                    ),
                    connection(
                        VaultProvider::Codex,
                        VaultConnectionStatus::Connected,
                        true
                    ),
                    connection(
                        VaultProvider::Grok,
                        VaultConnectionStatus::Connected,
                        true
                    ),
                    connection(
                        VaultProvider::Devin,
                        VaultConnectionStatus::Connected,
                        true
                    ),
                    connection(
                        VaultProvider::Muse,
                        VaultConnectionStatus::Connected,
                        true
                    ),
                    connection(
                        VaultProvider::Nous,
                        VaultConnectionStatus::Connected,
                        true
                    ),
                ]),
                CloudScope::Org
            ),
            Vec::<HarnessId>::new(),
            "Org Cloud ignores legacy OAuth connections for readiness"
        );
        assert_eq!(
            ready_from(
                &vault(vec![
                    connection(
                        VaultProvider::Claude,
                        VaultConnectionStatus::Connected,
                        true
                    ),
                    connection(
                        VaultProvider::AnthropicKey,
                        VaultConnectionStatus::Connected,
                        true
                    ),
                    connection(
                        VaultProvider::CursorKey,
                        VaultConnectionStatus::Connected,
                        true
                    ),
                ]),
                CloudScope::Org
            ),
            vec![
                HarnessId::ClaudeCode,
                HarnessId::Cursor,
                HarnessId::Hermes,
                HarnessId::Fx,
                HarnessId::Pi,
                HarnessId::Opencode,
            ]
        );
    }

    #[test]
    fn account_ids_name_one_of_the_cards_providers() {
        assert_eq!(
            account_ref(HarnessId::ClaudeCode, "anthropic-key:a1").unwrap(),
            (VaultProvider::AnthropicKey, "a1")
        );
        assert!(account_ref(HarnessId::ClaudeCode, "codex:a1").is_err());
        assert!(account_ref(HarnessId::Codex, "openai-key:").is_err());
        assert!(account_ref(HarnessId::Cursor, "codex:a1").is_err());
        assert_eq!(
            account_ref(HarnessId::Antigravity, "gemini-key:g1").unwrap(),
            (VaultProvider::GeminiKey, "g1")
        );
        assert!(account_ref(HarnessId::Antigravity, "antigravity:g1").is_err());
        assert_eq!(
            forget_account_ref(HarnessId::Antigravity, "antigravity:g1").unwrap(),
            (VaultProvider::Antigravity, "g1")
        );
        assert!(account_ref(HarnessId::Pi, "codex:a1").is_err());
        assert!(account_ref(HarnessId::Pi, "claude:a1").is_err());
        assert!(account_ref(HarnessId::Pi, "copilot:a1").is_err());
        assert!(account_ref(HarnessId::Opencode, "codex:a1").is_err());
        assert!(account_ref(HarnessId::Opencode, "copilot:a1").is_err());
        assert!(account_ref(HarnessId::Hermes, "codex:a1").is_err());
        assert!(account_ref(HarnessId::Hermes, "xai-oauth:a1").is_err());
        assert_eq!(
            forget_account_ref(HarnessId::Pi, "codex:a1").unwrap(),
            (VaultProvider::Codex, "a1")
        );
        assert_eq!(
            forget_account_ref(HarnessId::Pi, "claude:a1").unwrap(),
            (VaultProvider::Claude, "a1")
        );
        assert_eq!(
            forget_account_ref(HarnessId::Opencode, "copilot:a1").unwrap(),
            (VaultProvider::Copilot, "a1")
        );
        assert_eq!(
            forget_account_ref(HarnessId::Hermes, "xai-oauth:x1").unwrap(),
            (VaultProvider::XaiOauth, "x1")
        );
        assert_eq!(
            account_ref(HarnessId::Hermes, "nous:n1").unwrap(),
            (VaultProvider::Nous, "n1")
        );
        assert!(account_ref(HarnessId::Opencode, "claude:a1").is_err());
        assert!(account_ref(HarnessId::Mock, "codex:a1").is_err());
    }

    #[test]
    fn a_key_clears_only_the_sign_in_it_stands_behind() {
        assert_eq!(
            login_stepping_aside(HarnessId::Codex, VaultProvider::OpenaiKey),
            Some(VaultProvider::Codex)
        );
        assert_eq!(
            login_stepping_aside(HarnessId::Grok, VaultProvider::XaiKey),
            Some(VaultProvider::Grok)
        );
        assert_eq!(
            login_stepping_aside(HarnessId::Pi, VaultProvider::OpenaiKey),
            None
        );
        assert_eq!(
            login_stepping_aside(HarnessId::Fx, VaultProvider::AnthropicKey),
            None
        );
        assert_eq!(
            login_stepping_aside(HarnessId::Antigravity, VaultProvider::GeminiKey),
            None
        );
        assert_eq!(
            login_stepping_aside(HarnessId::Muse, VaultProvider::MetaKey),
            Some(VaultProvider::Muse)
        );
        assert_eq!(
            login_stepping_aside(HarnessId::Pi, VaultProvider::AnthropicKey),
            None
        );
    }

    #[test]
    fn sign_ins_cloud_cannot_take_say_what_to_do_instead() {
        let message = |harness, provider| match no_cloud_sign_in(harness, provider) {
            RpcError::Failed(message) => message,
            other => panic!("{other:?}"),
        };
        assert!(message(HarnessId::Fx, None).contains("uses API keys"));
        assert!(message(HarnessId::Antigravity, None).contains("uses API keys"));
        assert!(message(HarnessId::Pi, Some("anthropic")).contains("uses API keys"));
        assert!(message(HarnessId::Opencode, Some("openai")).contains("uses API keys"));
        assert!(message(HarnessId::Hermes, Some("openai-codex")).contains("can't sign in to ChatGPT"));
        assert!(message(HarnessId::Hermes, Some("xai-oauth")).contains("can't sign in to xAI"));
        assert!(message(HarnessId::Mock, None).contains("doesn't run on Cloud"));
    }

    #[test]
    fn every_local_sign_in_has_a_cloud_card_row() {
        let mut by: HashMap<VaultProvider, Vec<VaultAccount>> = HashMap::new();
        let login = |slot: &str, label: Option<&str>| {
            let mut account = vault(slot, "oauth", true);
            account.email = None;
            account.plan = None;
            account.account = label.map(str::to_string);
            account
        };
        by.insert(VaultProvider::Nous, vec![login("n1", None)]);
        by.insert(VaultProvider::XaiOauth, vec![vault("x1", "oauth", true)]);
        by.insert(VaultProvider::Codex, vec![vault("c1", "oauth", true)]);
        by.insert(VaultProvider::Copilot, vec![vault("p1", "oauth", true)]);
        by.insert(VaultProvider::Antigravity, vec![login("g1", None)]);
        by.insert(VaultProvider::GeminiKey, vec![vault("gk1", "api-key", true)]);
        by.insert(VaultProvider::Muse, vec![login("m1", Some("Meta account"))]);
        by.insert(VaultProvider::Claude, vec![vault("a1", "oauth", true)]);
        let usages = HashMap::new();
        let hermes = card(HarnessId::Hermes, CloudScope::Personal, &by, &usages);
        let rows: Vec<_> = hermes
            .iter()
            .map(|a| (a.id.as_str(), a.provider.as_deref(), a.active))
            .collect();
        assert_eq!(
            rows,
            [
                ("nous:n1", Some("nous"), true),
                ("gemini-key:gk1", Some("gemini"), true),
            ]
        );
        let nous = &hermes[0];
        assert_eq!(nous.display_name.as_deref(), Some("Nous Portal account"));
        assert_eq!(nous.plan_label, None);
        assert_eq!(nous.auth_kind, Some(AgentAuthKind::Oauth));
        let antigravity = card(HarnessId::Antigravity, CloudScope::Personal, &by, &usages);
        assert_eq!(antigravity.len(), 1);
        assert_eq!(antigravity[0].id, "gemini-key:gk1");
        assert_eq!(antigravity[0].auth_kind, Some(AgentAuthKind::ApiKey));
        assert!(antigravity[0].active);
        assert_eq!(usage_harness(VaultProvider::Antigravity), None);
        let meta = &card(HarnessId::Muse, CloudScope::Personal, &by, &usages)[0];
        assert_eq!(meta.display_name.as_deref(), Some("Meta account"));
        let pi = card(HarnessId::Pi, CloudScope::Personal, &by, &usages);
        assert_eq!(
            pi.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            vec!["gemini-key:gk1"],
            "Pi on Cloud never shows Claude, Codex, or Copilot OAuth rows"
        );
        let opencode = card(HarnessId::Opencode, CloudScope::Personal, &by, &usages);
        assert_eq!(
            opencode.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            vec!["gemini-key:gk1"],
            "OpenCode on Cloud never shows Codex or Copilot OAuth rows"
        );
    }

    #[test]
    fn cards_show_what_machines_run_on() {
        let mut by: HashMap<VaultProvider, Vec<VaultAccount>> = HashMap::new();
        by.insert(VaultProvider::Codex, vec![vault("c1", "oauth", true)]);
        by.insert(VaultProvider::OpenaiKey, vec![vault("k1", "api-key", true)]);
        by.insert(
            VaultProvider::OpenrouterKey,
            vec![vault("r1", "api-key", true)],
        );
        let usages = HashMap::new();
        let codex = card(HarnessId::Codex, CloudScope::Personal, &by, &usages);
        let active: Vec<_> = codex
            .iter()
            .filter(|a| a.active)
            .map(|a| a.id.as_str())
            .collect();
        assert_eq!(active, ["codex:c1"]);
        assert!(codex.iter().all(|a| a.provider.is_none()));
        let pi = card(HarnessId::Pi, CloudScope::Personal, &by, &usages);
        let groups: Vec<_> = pi
            .iter()
            .map(|a| (a.id.as_str(), a.provider.as_deref(), a.active))
            .collect();
        assert_eq!(
            groups,
            [
                ("openai-key:k1", Some("openai"), true),
                ("openrouter-key:r1", Some("openrouter"), true),
            ]
        );
        assert_eq!(
            pi[1].plan_label.as_deref(),
            Some("OpenRouter API key …abcd")
        );
        assert_eq!(codex[1].plan_label.as_deref(), Some("API key …abcd"));
        by.get_mut(&VaultProvider::Codex).unwrap()[0].status =
            VaultConnectionStatus::NeedsReconnect;
        let codex = card(HarnessId::Codex, CloudScope::Personal, &by, &usages);
        let active: Vec<_> = codex
            .iter()
            .filter(|a| a.active)
            .map(|a| a.id.as_str())
            .collect();
        assert_eq!(active, ["openai-key:k1"]);

        // On Org Cloud, a legacy OAuth row is never active/switchable and never blocks an API key.
        by.get_mut(&VaultProvider::Codex).unwrap()[0].status = VaultConnectionStatus::Connected;
        let org_codex = card(HarnessId::Codex, CloudScope::Org, &by, &usages);
        assert_eq!(org_codex.len(), 2);
        assert_eq!(org_codex[0].id, "codex:c1");
        assert!(!org_codex[0].active);
        assert!(!org_codex[0].switchable);
        assert!(org_codex[0].usage_error.as_deref().is_some_and(|e| e.contains("API keys only")));
        assert_eq!(org_codex[1].id, "openai-key:k1");
        assert!(org_codex[1].active);
        assert!(org_codex[1].switchable);
    }

    #[tokio::test]
    async fn org_cloud_rejects_start_login_and_oauth_activation_but_allows_forgetting_legacy() {
        use std::sync::Arc;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        struct DummyToken;
        #[async_trait::async_trait]
        impl cielon_rpc::TokenSource for DummyToken {
            async fn token(&self) -> Result<String, cielon_rpc::TokenError> {
                Ok("user-jwt".into())
            }
        }

        let seen: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
        let seen_srv = seen.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let seen_srv = seen_srv.clone();
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut buf = [0u8; 4096];
                    let header_end = loop {
                        let n = sock.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        raw.extend_from_slice(&buf[..n]);
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
                    let mut parts = head.lines().next().unwrap_or("").split_whitespace();
                    let method = parts.next().unwrap_or("").to_owned();
                    let path = parts.next().unwrap_or("/").to_owned();
                    seen_srv.lock().unwrap().push((method.clone(), path.clone()));
                    let (status, payload) = if method == "DELETE"
                        && path == "/vault/org/org_1/accounts/claude/legacy1"
                    {
                        ("200 OK", r#"{"ok":true}"#.to_string())
                    } else if method == "GET" && path.contains("/accounts/anthropic-key") {
                        ("200 OK", r#"{"accounts":[]}"#.to_string())
                    } else if method == "GET" && path.contains("/accounts/openai-key") {
                        ("200 OK", r#"{"accounts":[]}"#.to_string())
                    } else if method == "GET" && path.contains("/accounts/claude") {
                        (
                            "403 Forbidden",
                            r#"{"error":"forbidden","message":"org vault accepts API keys only"}"#
                                .to_string(),
                        )
                    } else {
                        ("200 OK", r#"{"accounts":[]}"#.to_string())
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        payload.len(),
                        payload
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });

        let tmp = tempfile::tempdir().unwrap();
        let accounts = AgentAccounts::new(crate::agent_accounts::AgentAccountsConfig::detect(
            tmp.path(),
        ));
        let org_cloud = CloudClient::new(format!("http://{addr}"), "org_1", Arc::new(DummyToken))
            .with_scope(CloudScope::Org);

        for params in [
            serde_json::json!({"harness": "claude-code"}),
            serde_json::json!({"harness": "codex"}),
            serde_json::json!({"harness": "hermes", "provider": "nous"}),
            serde_json::json!({"harness": "cursor"}),
            serde_json::json!({"harness": "pi"}),
        ] {
            let err = dispatch(
                org_cloud.clone(),
                accounts.clone(),
                methods::START_AGENT_LOGIN,
                params,
            )
            .await
            .err()
            .expect("Org Cloud must reject START_AGENT_LOGIN");
            assert_eq!(err.to_string(), ORG_CLOUD_NO_SIGN_IN);
        }

        for params in [
            serde_json::json!({"harness": "claude-code", "accountId": "claude:legacy1"}),
            serde_json::json!({"harness": "codex", "accountId": "codex:legacy1"}),
            serde_json::json!({"harness": "hermes", "accountId": "nous:legacy1"}),
            serde_json::json!({"harness": "grok", "accountId": "grok:legacy1"}),
        ] {
            let err = dispatch(
                org_cloud.clone(),
                accounts.clone(),
                methods::ACTIVATE_AGENT_ACCOUNT,
                params,
            )
            .await
            .err()
            .expect("Org Cloud must reject activating legacy OAuth slots");
            assert_eq!(err.to_string(), ORG_CLOUD_NO_SIGN_IN);
        }

        assert!(
            seen.lock().unwrap().is_empty(),
            "rejected Org Cloud login/activate calls must not hit the edge"
        );

        let reply = dispatch(
            org_cloud.clone(),
            accounts.clone(),
            methods::FORGET_AGENT_ACCOUNT,
            serde_json::json!({"harness": "claude-code", "accountId": "claude:legacy1"}),
        )
        .await
        .expect("admins must be able to forget legacy org OAuth rows even if OAuth listing is 403");
        let _ = reply;
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .any(|(m, p)| m == "DELETE" && p == "/vault/org/org_1/accounts/claude/legacy1")
        );

        server.abort();
    }

    #[test]
    fn keys_read_as_api_key_accounts_and_logins_carry_their_identity() {
        let login = to_agent_account(
            HarnessId::ClaudeCode,
            VaultProvider::Claude,
            &vault("a1", "oauth", true),
            true,
            None,
            None,
        );
        assert_eq!(login.id, "claude:a1");
        assert_eq!(login.email.as_deref(), Some("me@x.com"));
        assert_eq!(login.auth_kind, Some(AgentAuthKind::Oauth));
        assert!(login.active && login.switchable);
        let key = to_agent_account(
            HarnessId::ClaudeCode,
            VaultProvider::AnthropicKey,
            &vault("k1", "api-key", false),
            false,
            None,
            None,
        );
        assert_eq!(key.email, None);
        assert_eq!(key.auth_kind, Some(AgentAuthKind::ApiKey));
        let mut bare = vault("a3", "oauth", true);
        bare.email = None;
        bare.plan = None;
        bare.account = Some("max".into());
        let bare = to_agent_account(
            HarnessId::ClaudeCode,
            VaultProvider::Claude,
            &bare,
            true,
            None,
            None,
        );
        assert_eq!(bare.email, None);
        assert_eq!(bare.plan_label.as_deref(), Some("Max"));
        let mut gone = vault("a2", "oauth", false);
        gone.status = VaultConnectionStatus::NeedsReconnect;
        let gone = to_agent_account(
            HarnessId::Codex,
            VaultProvider::Codex,
            &gone,
            false,
            None,
            None,
        );
        assert!(!gone.switchable);
        assert!(gone.usage_error.unwrap().contains("Sign in again"));
    }

    #[test]
    fn personal_cloud_owner_driven_reason_matches_vault_precedence() {
        let conn = |provider, status, accounts, has_active| cielon_proto::VaultConnection {
            provider,
            status,
            authorized_devices: vec!["cloud-1".into()],
            account: None,
            updated_at: 0,
            accounts,
            has_active,
        };
        let vault = |connections| cielon_proto::VaultStatus {
            available: true,
            connections,
            ..Default::default()
        };

        // Empty vault -> consumer OAuth fail-closed for all three gated harnesses, None for non-gated.
        let empty = vault(vec![]);
        assert_eq!(
            personal_cloud_owner_driven_reason_from_vault(&empty, HarnessId::Antigravity),
            Some(crate::doc_host::OWNER_DRIVEN_REASON_ANTIGRAVITY_CONSUMER_OAUTH)
        );
        assert_eq!(
            personal_cloud_owner_driven_reason_from_vault(&empty, HarnessId::Codex),
            Some(crate::doc_host::OWNER_DRIVEN_REASON_CODEX_CONSUMER_OAUTH)
        );
        assert_eq!(
            personal_cloud_owner_driven_reason_from_vault(&empty, HarnessId::ClaudeCode),
            Some(crate::doc_host::OWNER_DRIVEN_REASON_CLAUDE_CONSUMER_OAUTH)
        );
        assert_eq!(
            personal_cloud_owner_driven_reason_from_vault(&empty, HarnessId::Mock),
            None
        );

        // Antigravity: GeminiKey clears; legacy Antigravity OAuth or inactive GeminiKey does not.
        assert_eq!(
            personal_cloud_owner_driven_reason_from_vault(
                &vault(vec![conn(
                    VaultProvider::GeminiKey,
                    VaultConnectionStatus::Connected,
                    1,
                    true,
                )]),
                HarnessId::Antigravity,
            ),
            None
        );
        assert_eq!(
            personal_cloud_owner_driven_reason_from_vault(
                &vault(vec![
                    conn(
                        VaultProvider::Antigravity,
                        VaultConnectionStatus::Connected,
                        1,
                        true,
                    ),
                    conn(
                        VaultProvider::GeminiKey,
                        VaultConnectionStatus::Connected,
                        1,
                        false,
                    ),
                ]),
                HarnessId::Antigravity,
            ),
            Some(crate::doc_host::OWNER_DRIVEN_REASON_ANTIGRAVITY_CONSUMER_OAUTH)
        );

        // Codex: OpenaiKey clears ONLY when Codex OAuth is not actively connected.
        assert_eq!(
            personal_cloud_owner_driven_reason_from_vault(
                &vault(vec![conn(
                    VaultProvider::OpenaiKey,
                    VaultConnectionStatus::Connected,
                    1,
                    true,
                )]),
                HarnessId::Codex,
            ),
            None
        );
        assert_eq!(
            personal_cloud_owner_driven_reason_from_vault(
                &vault(vec![
                    conn(
                        VaultProvider::OpenaiKey,
                        VaultConnectionStatus::Connected,
                        1,
                        true,
                    ),
                    conn(
                        VaultProvider::Codex,
                        VaultConnectionStatus::Connected,
                        1,
                        false,
                    ),
                ]),
                HarnessId::Codex,
            ),
            None,
            "deactivated Codex OAuth must not block OpenAI API key"
        );
        assert_eq!(
            personal_cloud_owner_driven_reason_from_vault(
                &vault(vec![
                    conn(
                        VaultProvider::OpenaiKey,
                        VaultConnectionStatus::Connected,
                        1,
                        true,
                    ),
                    conn(
                        VaultProvider::Codex,
                        VaultConnectionStatus::NeedsReconnect,
                        1,
                        true,
                    ),
                ]),
                HarnessId::Codex,
            ),
            None,
            "NeedsReconnect Codex OAuth cannot grant; OpenAI API key applies"
        );
        assert_eq!(
            personal_cloud_owner_driven_reason_from_vault(
                &vault(vec![
                    conn(
                        VaultProvider::OpenaiKey,
                        VaultConnectionStatus::Connected,
                        1,
                        true,
                    ),
                    conn(
                        VaultProvider::Codex,
                        VaultConnectionStatus::Connected,
                        1,
                        true,
                    ),
                ]),
                HarnessId::Codex,
            ),
            Some(crate::doc_host::OWNER_DRIVEN_REASON_CODEX_CONSUMER_OAUTH),
            "active Codex OAuth takes precedence over OpenAI API key"
        );
        assert_eq!(
            personal_cloud_owner_driven_reason_from_vault(
                &vault(vec![
                    conn(
                        VaultProvider::OpenaiKey,
                        VaultConnectionStatus::Connected,
                        0,
                        false,
                    ),
                    conn(
                        VaultProvider::Codex,
                        VaultConnectionStatus::Connected,
                        0,
                        false,
                    ),
                ]),
                HarnessId::Codex,
            ),
            Some(crate::doc_host::OWNER_DRIVEN_REASON_CODEX_CONSUMER_OAUTH),
            "legacy single-account connection (accounts == 0) counts as active"
        );

        // ClaudeCode: AnthropicKey clears ONLY when Claude OAuth is not actively connected.
        assert_eq!(
            personal_cloud_owner_driven_reason_from_vault(
                &vault(vec![
                    conn(
                        VaultProvider::AnthropicKey,
                        VaultConnectionStatus::Connected,
                        1,
                        true,
                    ),
                    conn(
                        VaultProvider::Claude,
                        VaultConnectionStatus::Connected,
                        1,
                        false,
                    ),
                ]),
                HarnessId::ClaudeCode,
            ),
            None
        );
        assert_eq!(
            personal_cloud_owner_driven_reason_from_vault(
                &vault(vec![
                    conn(
                        VaultProvider::AnthropicKey,
                        VaultConnectionStatus::Connected,
                        1,
                        true,
                    ),
                    conn(
                        VaultProvider::Claude,
                        VaultConnectionStatus::Connected,
                        1,
                        true,
                    ),
                ]),
                HarnessId::ClaudeCode,
            ),
            Some(crate::doc_host::OWNER_DRIVEN_REASON_CLAUDE_CONSUMER_OAUTH)
        );
    }
}
