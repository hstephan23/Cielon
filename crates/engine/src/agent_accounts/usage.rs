use super::stores::{
    DEVIN_SERVERS, GROK_ISSUERS, NOUS_PORTALS, Upstream, copilot_api_base, devin_api_key,
    trusted_base, upstream_of,
};
use super::*;

pub(super) const GROK_USAGE_URL: &str = "https://cli-chat-proxy.grok.com/v1/billing?format=credits";
pub(super) const NOUS_PORTAL: &str = "https://portal.nousresearch.com";
const DEVIN_STATUS_RPC: &str = "exa.seat_management_pb.SeatManagementService/GetUserStatus";
const DEVIN_DEFAULT_API_SERVER: &str = "https://server.codeium.com";
const DEVIN_CLI_VERSION: &str = "3000.11.3";

impl AgentAccounts {
    pub(super) async fn grok_usage(
        &self,
        slot: &Slot,
        is_active: bool,
    ) -> Result<UsageSnapshot, ProbeError> {
        let missing = ProbeError::NoCredentials {
            why: NoCredentials::Missing,
        };
        let access_token = str_field(&slot.credentials, "key").ok_or(missing)?;
        match self.grok_usage_request(&access_token).await {
            Err(ProbeError::Unauthorized { status })
                if !is_active && self.inner.endpoints.allow_slot_refresh =>
            {
                match self.refresh_grok_slot(slot).await? {
                    Some(fresh) => self.grok_usage_request(&fresh).await,
                    None => Err(ProbeError::Unauthorized { status }),
                }
            }
            result => result,
        }
    }

    async fn grok_usage_request(&self, access_token: &str) -> Result<UsageSnapshot, ProbeError> {
        let body = probe_json(
            "grok",
            "usage",
            self.inner
                .http
                .get(&self.inner.endpoints.grok_usage)
                .bearer_auth(access_token)
                .header("X-XAI-Token-Auth", "xai-grok-cli"),
        )
        .await?;
        grok_usage_snapshot(&body).ok_or_else(|| schema_error("grok", &body))
    }

    async fn refresh_grok_slot(&self, slot: &Slot) -> Result<Option<String>, ProbeError> {
        if !lock(&self.inner.inflight_refreshes).insert(slot.id.clone()) {
            return Ok(None);
        }
        let _release = InflightGuard {
            set: &self.inner.inflight_refreshes,
            keys: vec![slot.id.clone()],
        };
        let missing = ProbeError::NoCredentials {
            why: NoCredentials::Missing,
        };
        let entry = &slot.credentials;
        let refresh_token = str_field(entry, "refresh_token").ok_or(missing.clone())?;
        let client_id = str_field(entry, "oidc_client_id").ok_or(missing)?;
        let issuer = trusted_base(
            &str_field(entry, "oidc_issuer").unwrap_or_else(|| "https://auth.x.ai".to_string()),
            GROK_ISSUERS,
            self.inner.endpoints.allow_loopback_http,
        )
        .ok_or(ProbeError::UntrustedEndpoint)?;
        let body = probe_json(
            "grok",
            "refresh",
            self.inner
                .http
                .post(format!(
                    "{}/oauth2/token",
                    issuer.as_str().trim_end_matches('/')
                ))
                .form(&[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", refresh_token.as_str()),
                    ("client_id", client_id.as_str()),
                ]),
        )
        .await
        .map_err(|error| match error {
            ProbeError::Http { status: 400, .. } => ProbeError::Unauthorized { status: 400 },
            other => other,
        })?;
        let access_token =
            str_field(&body, "access_token").ok_or_else(|| schema_error("grok", &body))?;
        let expires_in = body
            .get("expires_in")
            .and_then(|v| v.as_i64())
            .unwrap_or(3600);
        let mut credentials = slot.credentials.clone();
        if let Some(entry) = credentials.as_object_mut() {
            entry.insert("key".into(), serde_json::json!(access_token));
            if let Some(rotated) = str_field(&body, "refresh_token") {
                entry.insert("refresh_token".into(), serde_json::json!(rotated));
            }
            entry.insert(
                "expires_at".into(),
                serde_json::json!(
                    (Utc::now() + chrono::TimeDelta::seconds(expires_in)).to_rfc3339()
                ),
            );
        }
        let mut refreshed = slot.clone();
        refreshed.credentials = credentials;
        refreshed.saved_at = now_ms();
        if let Err(err) = self.write_slot(&refreshed) {
            tracing::warn!(slot = %slot.id, error = %err, "refreshed grok slot write failed");
        }
        Ok(Some(access_token))
    }

    pub(super) async fn devin_usage(&self, slot: &Slot) -> Result<UsageSnapshot, ProbeError> {
        let api_key = devin_api_key(&slot.credentials).ok_or(ProbeError::NoCredentials {
            why: NoCredentials::Missing,
        })?;
        let server = trusted_base(
            &str_field(&slot.credentials, "api_server_url")
                .unwrap_or_else(|| DEVIN_DEFAULT_API_SERVER.to_string()),
            DEVIN_SERVERS,
            self.inner.endpoints.allow_loopback_http,
        )
        .ok_or(ProbeError::UntrustedEndpoint)?;
        let server = server.as_str();
        let body = probe_json(
            "devin",
            "usage",
            self.inner
                .http
                .post(format!(
                    "{}/{DEVIN_STATUS_RPC}",
                    server.trim_end_matches('/')
                ))
                .header("Connect-Protocol-Version", "1")
                .json(&serde_json::json!({
                    "metadata": {
                        "apiKey": api_key,
                        "ideName": "devin-cli",
                        "ideVersion": DEVIN_CLI_VERSION,
                        "extensionName": "devin-cli",
                        "extensionVersion": DEVIN_CLI_VERSION,
                        "locale": "en_US",
                        "os": std::env::consts::OS,
                        "sessionId": "cielon-accounts",
                        "requestId": "1",
                    }
                })),
        )
        .await?;
        let (snapshot, identity) =
            devin_usage_snapshot(&body).ok_or_else(|| schema_error("devin", &body))?;
        let mut updated = slot.clone();
        if let Some(email) = identity.email {
            updated.profile.email = email;
        }
        if identity.name.is_some() {
            updated.profile.display_name = identity.name;
        }
        if snapshot.plan_label.is_some() {
            updated.profile.plan = snapshot.plan_label.clone();
        }
        if updated.profile.email != slot.profile.email
            || updated.profile.display_name != slot.profile.display_name
            || updated.profile.plan != slot.profile.plan
        {
            updated.saved_at = now_ms();
            if let Err(err) = self.write_slot(&updated) {
                tracing::warn!(slot = %slot.id, error = %err, "devin identity write-back failed");
            }
        }
        Ok(snapshot)
    }

    pub(super) async fn antigravity_usage(&self) -> Result<UsageSnapshot, ProbeError> {
        self.antigravity_usage_probe()
            .await
            .map(|(snapshot, _)| snapshot)
    }

    pub(super) async fn antigravity_usage_probe(
        &self,
    ) -> Result<(UsageSnapshot, Option<String>), ProbeError> {
        let Some(acp) = self.acp_harness(HarnessId::Antigravity) else {
            return Err(ProbeError::NoCredentials {
                why: NoCredentials::Missing,
            });
        };
        let body = acp
            .antigravity_usage_json()
            .await
            .map_err(|err| classify_antigravity_usage_error(&err))?;
        let email = antigravity_usage_email(&body);
        let snapshot = antigravity_cli_usage_snapshot(&body)
            .ok_or_else(|| schema_error("antigravity", &body))?;
        Ok((snapshot, email))
    }

    pub(super) async fn keyed_usage(
        &self,
        harness: HarnessId,
        slot: &Slot,
    ) -> Result<UsageSnapshot, ProbeError> {
        let missing = ProbeError::NoCredentials {
            why: NoCredentials::Missing,
        };
        let key = slot.store_key.as_deref().ok_or(missing.clone())?;
        let creds = &slot.credentials;
        if harness == HarnessId::Hermes {
            if str_field(creds, "auth_type").as_deref() == Some("api_key") {
                return Err(ProbeError::NoCredentials {
                    why: NoCredentials::ApiKey,
                });
            }
            let access = str_field(creds, "access_token").ok_or(missing)?;
            return match key {
                "openai-codex" => {
                    let account = jwt_claims(&access)
                        .and_then(|c| {
                            c.get("https://api.openai.com/auth")
                                .and_then(|a| str_field(a, "chatgpt_account_id"))
                        })
                        .unwrap_or_default();
                    self.openai_usage("hermes", &access, &account).await
                }
                "nous" => {
                    let portal = match str_field(creds, "portal_base_url") {
                        Some(raw) => trusted_base(
                            &raw,
                            NOUS_PORTALS,
                            self.inner.endpoints.allow_loopback_http,
                        )
                        .ok_or(ProbeError::UntrustedEndpoint)?
                        .as_str()
                        .to_string(),
                        None => self.inner.endpoints.nous_portal.clone(),
                    };
                    self.nous_usage(&portal, &access).await
                }
                _ => Err(ProbeError::NoCredentials {
                    why: NoCredentials::Unsupported,
                }),
            };
        }
        if api_keys::key_entry_secret(harness, creds).is_some() {
            return Err(ProbeError::NoCredentials {
                why: NoCredentials::ApiKey,
            });
        }
        match upstream_of(harness, key) {
            Some(Upstream::OpenAi) => {
                let access = str_field(creds, "access").ok_or(missing)?;
                let account = str_field(creds, "accountId").unwrap_or_default();
                self.openai_usage(stores::cli_name(harness), &access, &account)
                    .await
            }
            Some(Upstream::Anthropic) => {
                let access = str_field(creds, "access").ok_or(missing)?;
                self.claude_usage_request(&access).await
            }
            Some(Upstream::Copilot) => {
                let token = str_field(creds, "refresh").ok_or(missing)?;
                let api = copilot_api_base(
                    creds,
                    &self.inner.endpoints.github_api,
                    self.inner.endpoints.allow_loopback_http,
                )
                .ok_or(ProbeError::UntrustedEndpoint)?;
                self.copilot_usage(&api, &token).await
            }
            None => Err(ProbeError::NoCredentials {
                why: NoCredentials::Unsupported,
            }),
        }
    }

    async fn openai_usage(
        &self,
        provider: &'static str,
        access_token: &str,
        account_id: &str,
    ) -> Result<UsageSnapshot, ProbeError> {
        let body = probe_json(
            provider,
            "usage",
            self.inner
                .http
                .get(&self.inner.endpoints.codex_usage)
                .bearer_auth(access_token)
                .header("chatgpt-account-id", account_id),
        )
        .await?;
        codex_usage_snapshot(&body).ok_or_else(|| schema_error(provider, &body))
    }

    async fn copilot_usage(&self, api: &str, token: &str) -> Result<UsageSnapshot, ProbeError> {
        let body = probe_json(
            "copilot",
            "usage",
            self.inner
                .http
                .get(format!(
                    "{}/copilot_internal/user",
                    api.trim_end_matches('/')
                ))
                .header("Authorization", format!("token {token}"))
                .header("Accept", "application/json")
                .header("User-Agent", "cielon"),
        )
        .await?;
        copilot_usage_snapshot(&body).ok_or_else(|| schema_error("copilot", &body))
    }

    async fn nous_usage(
        &self,
        portal: &str,
        access_token: &str,
    ) -> Result<UsageSnapshot, ProbeError> {
        let body = probe_json(
            "nous",
            "usage",
            self.inner
                .http
                .get(format!(
                    "{}/api/oauth/account",
                    portal.trim_end_matches('/')
                ))
                .bearer_auth(access_token)
                .header("Accept", "application/json"),
        )
        .await?;
        nous_usage_snapshot(&body).ok_or_else(|| schema_error("nous", &body))
    }
}

pub(super) fn grok_usage_snapshot(body: &serde_json::Value) -> Option<UsageSnapshot> {
    let config = body.get("config")?;
    let period = config.get("currentPeriod");
    let used_percent = config
        .get("productUsage")
        .and_then(|u| u.as_array())
        .and_then(|products| {
            products.iter().find_map(|p| {
                (p.get("product").and_then(|v| v.as_str()) == Some("GrokBuild"))
                    .then(|| p.get("usagePercent").and_then(|v| v.as_f64()).unwrap_or(0.0))
            })
        })
        .or_else(|| config.get("creditUsagePercent").and_then(|v| v.as_f64()))
        .or_else(|| (period.is_some() || config.get("billingPeriodEnd").is_some()).then_some(0.0))?;
    let label = match period.and_then(|p| p.get("type")).and_then(|v| v.as_str()) {
        Some("USAGE_PERIOD_TYPE_DAILY") => "Day",
        Some("USAGE_PERIOD_TYPE_WEEKLY") => "Week",
        Some("USAGE_PERIOD_TYPE_MONTHLY") => "Month",
        _ => "Period",
    };
    Some(UsageSnapshot {
        windows: vec![AgentUsageWindow {
            label: label.to_string(),
            used_fraction: (used_percent / 100.0) as f32,
            resets_at: parse_when(
                period
                    .and_then(|p| p.get("end"))
                    .or_else(|| config.get("billingPeriodEnd")),
            ),
        }],
        plan_label: None,
        codex_reset_credits: None,
    })
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct DevinIdentity {
    pub(super) email: Option<String>,
    pub(super) name: Option<String>,
}

pub(super) fn devin_usage_snapshot(
    body: &serde_json::Value,
) -> Option<(UsageSnapshot, DevinIdentity)> {
    let status = body.get("userStatus")?;
    let identity = DevinIdentity {
        email: str_field(status, "email"),
        name: str_field(status, "name").or_else(|| str_field(status, "displayName")),
    };
    let plan = status.get("planStatus");
    let mut windows = Vec::new();
    if let Some(plan) = plan {
        for (percent_key, reset_key, label) in [
            ("dailyQuotaRemainingPercent", "dailyQuotaResetAtUnix", "Day"),
            (
                "weeklyQuotaRemainingPercent",
                "weeklyQuotaResetAtUnix",
                "Week",
            ),
        ] {
            if let Some(remaining) = plan.get(percent_key).and_then(json_f64) {
                windows.push(AgentUsageWindow {
                    label: label.to_string(),
                    used_fraction: ((100.0 - remaining) / 100.0).clamp(0.0, 1.0) as f32,
                    resets_at: json_secs(plan.get(reset_key)),
                });
            }
        }
    }
    let info = plan.and_then(|p| p.get("planInfo"));
    let plan_label = devin_plan_label(
        info.and_then(|i| str_field(i, "teamsTier")).as_deref(),
        info.and_then(|i| str_field(i, "planName")).as_deref(),
    );
    (identity.email.is_some() || !windows.is_empty()).then_some((
        UsageSnapshot {
            windows,
            plan_label,
            codex_reset_credits: None,
        },
        identity,
    ))
}

pub(super) fn devin_plan_label(tier: Option<&str>, plan_name: Option<&str>) -> Option<String> {
    if let Some(rest) = tier.and_then(|t| t.strip_prefix("TEAMS_TIER_"))
        && !matches!(rest, "" | "UNSPECIFIED")
    {
        let words: Vec<String> = rest
            .split('_')
            .filter(|w| !w.is_empty())
            .map(|w| {
                let mut chars = w.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first, chars.as_str().to_lowercase()),
                    None => String::new(),
                }
            })
            .collect();
        let label = words.join(" ");
        return Some(if label.starts_with("Devin") {
            label
        } else {
            format!("Devin {label}")
        });
    }
    plan_name.map(|name| {
        if name.starts_with("Devin") {
            name.to_string()
        } else {
            format!("Devin {name}")
        }
    })
}

pub(super) fn copilot_usage_snapshot(body: &serde_json::Value) -> Option<UsageSnapshot> {
    let resets_at = parse_when(body.get("quota_reset_date_utc"))
        .or_else(|| day_start(body.get("quota_reset_date")))
        .or_else(|| day_start(body.get("limited_user_reset_date")));
    let mut windows = Vec::new();
    if let Some(snapshots) = body.get("quota_snapshots").and_then(|s| s.as_object()) {
        for (key, label) in [
            ("premium_interactions", "Premium"),
            ("chat", "Chat"),
            ("completions", "Completions"),
        ] {
            let Some(snapshot) = snapshots.get(key) else {
                continue;
            };
            if snapshot.get("unlimited").and_then(|v| v.as_bool()) == Some(true) {
                continue;
            }
            let used = match snapshot.get("percent_remaining").and_then(json_f64) {
                Some(remaining) => (100.0 - remaining) / 100.0,
                None => {
                    let entitlement = snapshot.get("entitlement").and_then(json_f64)?;
                    let remaining = snapshot.get("remaining").and_then(json_f64)?;
                    if entitlement <= 0.0 {
                        continue;
                    }
                    1.0 - remaining / entitlement
                }
            };
            windows.push(AgentUsageWindow {
                label: label.to_string(),
                used_fraction: used.clamp(0.0, 1.0) as f32,
                resets_at,
            });
        }
    } else if let (Some(monthly), Some(left)) = (
        body.get("monthly_quotas").and_then(|m| m.as_object()),
        body.get("limited_user_quotas").and_then(|m| m.as_object()),
    ) {
        for (key, label) in [("chat", "Chat"), ("completions", "Completions")] {
            if let (Some(total), Some(remaining)) = (
                monthly.get(key).and_then(json_f64),
                left.get(key).and_then(json_f64),
            ) && total > 0.0
            {
                windows.push(AgentUsageWindow {
                    label: label.to_string(),
                    used_fraction: (1.0 - remaining / total).clamp(0.0, 1.0) as f32,
                    resets_at,
                });
            }
        }
    }
    let plan_label = str_field(body, "copilot_plan").map(|plan| {
        let name = match plan.as_str() {
            "individual" => "Pro".to_string(),
            "individual_pro" => "Pro+".to_string(),
            other => other
                .split('_')
                .map(|w| {
                    let mut c = w.chars();
                    c.next()
                        .map(|f| format!("{}{}", f.to_uppercase(), c.as_str()))
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>()
                .join(" "),
        };
        format!("Copilot {name}")
    });
    (!windows.is_empty() || plan_label.is_some()).then_some(UsageSnapshot {
        windows,
        plan_label,
        codex_reset_credits: None,
    })
}

pub(super) fn nous_usage_snapshot(body: &serde_json::Value) -> Option<UsageSnapshot> {
    let subscription = body.get("subscription").filter(|s| s.is_object());
    let plan_label = subscription.and_then(|s| str_field(s, "plan")).map(|plan| {
        let mut chars = plan.chars();
        let plan = chars
            .next()
            .map(|f| format!("{}{}", f.to_uppercase(), chars.as_str()))
            .unwrap_or_default();
        format!("Nous {plan}")
    });
    let mut windows = Vec::new();
    if let Some(sub) = subscription
        && let Some(monthly) = sub.get("monthly_credits").and_then(json_f64)
        && let Some(remaining) = sub.get("credits_remaining").and_then(json_f64)
        && monthly > 0.0
    {
        windows.push(AgentUsageWindow {
            label: "Month".to_string(),
            used_fraction: (1.0 - remaining / monthly).clamp(0.0, 1.0) as f32,
            resets_at: parse_when(sub.get("current_period_end")),
        });
    }
    (body.get("user").is_some() || subscription.is_some()).then_some(UsageSnapshot {
        windows,
        plan_label,
        codex_reset_credits: None,
    })
}

fn json_f64(value: &serde_json::Value) -> Option<f64> {
    match value {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn json_secs(value: Option<&serde_json::Value>) -> Option<DateTime<Utc>> {
    DateTime::<Utc>::from_timestamp(json_f64(value?)? as i64, 0)
}

fn day_start(value: Option<&serde_json::Value>) -> Option<DateTime<Utc>> {
    let day = chrono::NaiveDate::parse_from_str(value?.as_str()?, "%Y-%m-%d").ok()?;
    Some(day.and_hms_opt(0, 0, 0)?.and_utc())
}

pub(super) fn classify_antigravity_usage_error(err: &cielon_harness::HarnessError) -> ProbeError {
    match err {
        cielon_harness::HarnessError::NotInstalled(_) => ProbeError::NoCredentials {
            why: NoCredentials::Missing,
        },
        cielon_harness::HarnessError::NotSignedIn(detail) => {
            let lower = detail.to_ascii_lowercase();
            let signed_out = [
                "not signed in",
                "not logged in",
                "please sign in",
                "please log in",
                "no credentials",
                "antigravity login",
            ]
            .iter()
            .any(|needle| lower.contains(needle));
            if !signed_out
                && ["expired", "invalid_grant", "unauthorized", "revoked", "401"]
                    .iter()
                    .any(|needle| lower.contains(needle))
            {
                ProbeError::Unauthorized { status: 401 }
            } else {
                ProbeError::NoCredentials {
                    why: NoCredentials::Missing,
                }
            }
        }
        cielon_harness::HarnessError::Protocol(msg) => {
            if msg.contains("does not support `usage --json`") {
                return ProbeError::NoCredentials {
                    why: NoCredentials::Unsupported,
                };
            }
            if msg.contains("invalid JSON") || msg.contains("returned empty output") {
                return ProbeError::Schema;
            }
            let lower = msg.to_ascii_lowercase();
            if lower.contains("rate limit")
                || lower.contains("too many requests")
                || lower.contains("429")
            {
                return ProbeError::RateLimited {
                    retry_after_secs: None,
                };
            }
            if lower.contains("did not finish within")
                || lower.contains("timed out")
                || lower.contains("timeout")
            {
                return ProbeError::Network { timeout: true };
            }
            match cielon_harness::CatalogFailure::classify(err) {
                cielon_harness::CatalogFailureCode::AuthRequired => {
                    ProbeError::Unauthorized { status: 401 }
                }
                cielon_harness::CatalogFailureCode::Timeout => ProbeError::Network { timeout: true },
                cielon_harness::CatalogFailureCode::MissingExecutable => ProbeError::NoCredentials {
                    why: NoCredentials::Missing,
                },
                cielon_harness::CatalogFailureCode::Failed => ProbeError::Network { timeout: false },
            }
        }
        other => match cielon_harness::CatalogFailure::classify(other) {
            cielon_harness::CatalogFailureCode::AuthRequired => {
                ProbeError::Unauthorized { status: 401 }
            }
            cielon_harness::CatalogFailureCode::Timeout => ProbeError::Network { timeout: true },
            cielon_harness::CatalogFailureCode::MissingExecutable => ProbeError::NoCredentials {
                why: NoCredentials::Missing,
            },
            cielon_harness::CatalogFailureCode::Failed => ProbeError::Network { timeout: false },
        },
    }
}

pub(super) fn antigravity_usage_email(body: &serde_json::Value) -> Option<String> {
    let extract = |obj: &serde_json::Value| {
        for key in [
            "email",
            "userEmail",
            "user_email",
            "accountEmail",
            "account_email",
        ] {
            if let Some(value) = str_field(obj, key) {
                let trimmed = value.trim();
                if trimmed.contains('@') {
                    return Some(trimmed.to_owned());
                }
            }
        }
        if let Some(account) = str_field(obj, "account") {
            let trimmed = account.trim();
            if trimmed.contains('@') {
                return Some(trimmed.to_owned());
            }
        }
        None
    };
    extract(body)
        .or_else(|| body.pointer("/command/data").and_then(extract))
        .or_else(|| {
            ["account", "user", "profile", "data", "command"]
                .iter()
                .filter_map(|key| body.get(*key))
                .find_map(extract)
        })
}

fn antigravity_plan_label(body: &serde_json::Value) -> Option<String> {
    let from_tier_obj = |tier: &serde_json::Value| -> Option<String> {
        if let Some(s) = tier.as_str() {
            let trimmed = s.trim();
            return (!trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("free-tier"))
                .then(|| trimmed.to_owned());
        }
        if tier
            .get("id")
            .and_then(|v| v.as_str())
            .is_some_and(|id| id == "free-tier")
        {
            return None;
        }
        for key in ["name", "displayName", "display_name", "label", "tier"] {
            if let Some(name) = str_field(tier, key) {
                let trimmed = name.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_owned());
                }
            }
        }
        None
    };
    let extract = |obj: &serde_json::Value| -> Option<String> {
        for key in ["paidTier", "currentTier", "tier"] {
            if let Some(tier) = obj.get(key)
                && let Some(label) = from_tier_obj(tier)
            {
                return Some(label);
            }
        }
        for key in [
            "planLabel",
            "plan_label",
            "planName",
            "plan_name",
            "plan",
            "subscriptionTier",
            "subscription_tier",
            "subscription",
        ] {
            if let Some(val) = obj.get(key)
                && let Some(label) = from_tier_obj(val)
            {
                return Some(label);
            }
        }
        None
    };
    extract(body)
        .or_else(|| body.pointer("/command/data").and_then(extract))
        .or_else(|| {
            ["account", "data", "usage", "user", "command"]
                .iter()
                .filter_map(|key| body.get(*key))
                .find_map(extract)
        })
}

fn antigravity_cli_group(name: &str) -> (u8, String) {
    let lower = name.to_ascii_lowercase();
    if lower.contains("gemini") {
        (0, cielon_proto::ANTIGRAVITY_USAGE_GEMINI.to_owned())
    } else if lower.contains("claude") || lower.contains("gpt") {
        (1, cielon_proto::ANTIGRAVITY_USAGE_OTHER.to_owned())
    } else {
        let short = name
            .trim()
            .trim_end_matches(" models")
            .trim_end_matches(" Models")
            .trim();
        (
            2,
            if short.is_empty() {
                "Models".to_owned()
            } else {
                short.to_owned()
            },
        )
    }
}

fn antigravity_cli_span(item: &serde_json::Value, group_raw: &str) -> (u8, String) {
    let window = ["window", "period", "interval", "span"]
        .iter()
        .find_map(|key| str_field(item, key))
        .unwrap_or_default();
    match window.trim().to_ascii_lowercase().as_str() {
        "5h" | "session" | "five_hour" | "five-hour" => (0, "Session".to_owned()),
        "daily" | "day" | "1d" | "24h" => (1, "Day".to_owned()),
        "weekly" | "week" | "7d" => (2, "Week".to_owned()),
        "monthly" | "month" | "30d" => (3, "Month".to_owned()),
        "" => {
            let name = ["displayName", "display_name", "label", "name"]
                .iter()
                .find_map(|key| str_field(item, key))
                .map(|n| {
                    n.trim_end_matches(" Remaining")
                        .trim_end_matches(" Limit")
                        .trim()
                        .to_owned()
                })
                .filter(|n| {
                    if n.is_empty() {
                        return false;
                    }
                    let lower = n.to_ascii_lowercase();
                    if lower.ends_with(" models") || lower == "gemini" || lower == "claude & gpt" {
                        return false;
                    }
                    !n.eq_ignore_ascii_case(group_raw.trim())
                        || n.contains(' ')
                });
            (4, name.unwrap_or_else(|| "Limit".to_owned()))
        }
        other => {
            let mut chars = other.chars();
            let titled = chars
                .next()
                .map(|f| format!("{}{}", f.to_uppercase(), chars.as_str()))
                .unwrap_or_else(|| "Limit".to_owned());
            (4, titled)
        }
    }
}

fn antigravity_item_used_fraction(item: &serde_json::Value) -> Option<f32> {
    if item.get("disabled").and_then(|v| v.as_bool()) == Some(true)
        || item.get("unlimited").and_then(|v| v.as_bool()) == Some(true)
    {
        return None;
    }
    for key in ["remainingFraction", "remaining_fraction"] {
        if let Some(remaining) = item.get(key).and_then(json_f64)
            && remaining.is_finite()
        {
            return Some((1.0 - remaining).clamp(0.0, 1.0) as f32);
        }
    }
    for key in ["usedFraction", "used_fraction"] {
        if let Some(used) = item.get(key).and_then(json_f64)
            && used.is_finite()
        {
            return Some(used.clamp(0.0, 1.0) as f32);
        }
    }
    for key in [
        "remainingPercent",
        "remaining_percent",
        "percentRemaining",
        "percent_remaining",
    ] {
        if let Some(remaining) = item.get(key).and_then(json_f64)
            && remaining.is_finite()
        {
            return Some(((100.0 - remaining) / 100.0).clamp(0.0, 1.0) as f32);
        }
    }
    for key in [
        "usedPercent",
        "used_percent",
        "percentUsed",
        "percent_used",
        "utilization",
        "usagePercent",
        "usage_percent",
    ] {
        if let Some(used) = item.get(key).and_then(json_f64)
            && used.is_finite()
        {
            return Some((used / 100.0).clamp(0.0, 1.0) as f32);
        }
    }
    let total = ["limit", "total", "quota", "entitlement", "max"]
        .iter()
        .find_map(|key| item.get(*key).and_then(json_f64))
        .filter(|total| total.is_finite() && *total > 0.0)?;
    for key in ["remaining", "remainingAmount", "remaining_amount"] {
        if let Some(remaining) = item.get(key).and_then(json_f64)
            && remaining.is_finite()
        {
            return Some((1.0 - remaining / total).clamp(0.0, 1.0) as f32);
        }
    }
    for key in ["used", "usedAmount", "used_amount"] {
        if let Some(used) = item.get(key).and_then(json_f64)
            && used.is_finite()
        {
            return Some((used / total).clamp(0.0, 1.0) as f32);
        }
    }
    None
}

fn antigravity_reset_when(item: &serde_json::Value) -> Option<DateTime<Utc>> {
    for key in [
        "resetTime",
        "reset_time",
        "resetsAt",
        "resets_at",
        "resetAt",
        "reset_at",
        "nextReset",
        "next_reset",
    ] {
        if let Some(value) = item.get(key) {
            if let Some(ts) = parse_when(Some(value)) {
                return Some(ts);
            }
            if let Some(n) = json_f64(value)
                && n.is_finite()
                && n > 10_000_000_000.0
                && let Some(ts) = DateTime::<Utc>::from_timestamp_millis(n as i64)
            {
                return Some(ts);
            }
        }
    }
    None
}

pub(super) fn antigravity_cli_usage_snapshot(body: &serde_json::Value) -> Option<UsageSnapshot> {
    let plan_label = antigravity_plan_label(body);
    let containers = [
        Some(body),
        body.pointer("/command/data"),
        body.get("command"),
        body.get("quota"),
        body.get("data"),
        body.get("usage"),
        body.get("account"),
    ];
    for container in containers.into_iter().flatten() {
        if let Some((windows, tier_plan)) = cielon_proto::plan_usage::antigravity(container) {
            return Some(UsageSnapshot {
                windows,
                plan_label: tier_plan.or(plan_label),
                codex_reset_credits: None,
            });
        }
    }

    const ARRAY_KEYS: &[&str] = &[
        "quotas",
        "limits",
        "models",
        "buckets",
        "quotaBuckets",
        "quota_buckets",
        "usage",
        "windows",
        "items",
        "entries",
    ];
    let items: Option<&Vec<serde_json::Value>> = body
        .as_array()
        .or_else(|| {
            containers.into_iter().flatten().find_map(|nested| {
                ARRAY_KEYS
                    .iter()
                    .find_map(|key| nested.get(*key).and_then(|v| v.as_array()))
            })
        });

    let Some(items) = items else {
        let has_identity_or_plan = plan_label.is_some() || antigravity_usage_email(body).is_some();
        return has_identity_or_plan.then_some(UsageSnapshot {
            windows: Vec::new(),
            plan_label,
            codex_reset_credits: None,
        });
    };

    let mut ranked = Vec::new();
    for item in items {
        let Some(used_fraction) = antigravity_item_used_fraction(item) else {
            continue;
        };
        let group_raw = [
            "group",
            "modelGroup",
            "model_group",
            "category",
            "model",
            "modelId",
            "model_id",
            "displayName",
            "display_name",
            "label",
            "name",
            "bucketId",
            "bucket_id",
        ]
        .iter()
        .find_map(|key| str_field(item, key))
        .unwrap_or_default();
        let (group_rank, group_label) = antigravity_cli_group(&group_raw);
        let (span_rank, span) = antigravity_cli_span(item, &group_raw);
        let label = if span
            .to_ascii_lowercase()
            .starts_with(&format!("{} ", group_label.to_ascii_lowercase()))
            || span.eq_ignore_ascii_case(&group_label)
        {
            span
        } else {
            format!("{group_label} {span}")
        };
        ranked.push((
            (group_rank, group_label, span_rank, label.clone()),
            AgentUsageWindow {
                label,
                used_fraction,
                resets_at: antigravity_reset_when(item),
            },
        ));
    }
    ranked.sort_by(|a, b| a.0.cmp(&b.0));
    Some(UsageSnapshot {
        windows: ranked.into_iter().map(|(_, window)| window).collect(),
        plan_label,
        codex_reset_credits: None,
    })
}

#[cfg(test)]
mod antigravity_tests {
    use super::*;

    #[test]
    fn antigravity_cli_usage_parses_groups_and_flexible_quota_shapes() {
        let grouped = serde_json::json!({
            "email": "ada@gmail.com",
            "groups": [{
                "displayName": "Gemini Models",
                "buckets": [
                    { "window": "5h", "remainingFraction": 0.75, "resetTime": "2026-11-26T21:17:50Z" },
                    { "window": "weekly", "remainingFraction": 0.4, "resetTime": "2026-11-30T00:00:00Z" }
                ]
            }],
            "paidTier": { "id": "g1-pro-tier", "name": "Google AI Pro" }
        });
        assert_eq!(
            antigravity_usage_email(&grouped).as_deref(),
            Some("ada@gmail.com")
        );
        let snap = antigravity_cli_usage_snapshot(&grouped).unwrap();
        assert_eq!(snap.plan_label.as_deref(), Some("Google AI Pro"));
        let labels: Vec<&str> = snap.windows.iter().map(|w| w.label.as_str()).collect();
        assert_eq!(labels, ["Gemini Session", "Gemini Week"]);
        assert!((snap.windows[0].used_fraction - 0.25).abs() < 1e-6);
        assert!((snap.windows[1].used_fraction - 0.6).abs() < 1e-6);

        let quotas = serde_json::json!({
            "account": { "email": "bea@example.com" },
            "plan": "Google AI Ultra",
            "quotas": [
                { "model": "claude-opus-4", "window": "weekly", "remainingPercent": 80, "resetAt": "2026-11-30T00:00:00Z" },
                { "model": "gemini-4-neon", "window": "5h", "remainingFraction": 0.6, "resetTime": "2026-11-26T21:17:50Z" },
                { "model": "gemini-flash", "window": "daily", "usedPercent": 15 },
                { "model": "disabled-model", "disabled": true, "remainingFraction": 0.0 }
            ]
        });
        assert_eq!(
            antigravity_usage_email(&quotas).as_deref(),
            Some("bea@example.com")
        );
        let snap = antigravity_cli_usage_snapshot(&quotas).unwrap();
        assert_eq!(snap.plan_label.as_deref(), Some("Google AI Ultra"));
        let labels: Vec<&str> = snap.windows.iter().map(|w| w.label.as_str()).collect();
        assert_eq!(labels, ["Gemini Session", "Gemini Day", "Claude & GPT Week"]);
        assert!((snap.windows[0].used_fraction - 0.4).abs() < 1e-6);
        assert!((snap.windows[1].used_fraction - 0.15).abs() < 1e-6);
        assert!((snap.windows[2].used_fraction - 0.2).abs() < 1e-6);

        let quota_buckets = serde_json::json!({
            "quotaBuckets": [
                { "label": "Gemini 3 Pro", "remaining": 25, "limit": 100 }
            ]
        });
        let snap = antigravity_cli_usage_snapshot(&quota_buckets).unwrap();
        assert_eq!(snap.windows.len(), 1);
        assert_eq!(snap.windows[0].label, "Gemini 3 Pro");
        assert!((snap.windows[0].used_fraction - 0.75).abs() < 1e-6);

        assert!(antigravity_cli_usage_snapshot(&serde_json::json!({ "quotas": [] })).is_some());
        assert!(antigravity_cli_usage_snapshot(&serde_json::json!({ "error": "nope" })).is_none());

        // Real `agy usage --json` 1.6.2 envelope wraps groups under `command.data` with `name`.
        let agy_1_6 = serde_json::json!({
            "conversation_id": "",
            "status": "SUCCESS",
            "response": "Gemini Models\tWeekly Limit Remaining\t57%\t2026-12-27T03:10:04Z\n",
            "duration_seconds": 0,
            "num_turns": 0,
            "usage": { "input_tokens": 0, "output_tokens": 0, "thinking_tokens": 0, "cache_read_tokens": 0, "total_tokens": 0 },
            "command": {
                "name": "usage",
                "data": {
                    "description": "Within each group, models share a weekly limit and a 5-hour limit.",
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                { "id": "gemini-weekly", "name": "Weekly Limit Remaining", "window": "weekly", "remaining_fraction": 0.56875, "reset_time": "2026-12-27T03:10:04Z" },
                                { "id": "gemini-5h", "name": "Five Hour Limit Remaining", "window": "5h", "remaining_fraction": 0.89135, "reset_time": "2026-12-23T01:10:35Z" }
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                { "id": "3p-weekly", "name": "Weekly Limit Remaining", "window": "weekly", "remaining_fraction": 1 },
                                { "id": "3p-5h", "name": "Five Hour Limit Remaining", "window": "5h", "remaining_fraction": 1 }
                            ]
                        }
                    ]
                }
            }
        });
        let snap = antigravity_cli_usage_snapshot(&agy_1_6).expect("agy 1.6 usage envelope parses");
        let labels: Vec<&str> = snap.windows.iter().map(|w| w.label.as_str()).collect();
        assert_eq!(
            labels,
            ["Gemini Session", "Gemini Week", "Claude & GPT Session", "Claude & GPT Week"]
        );
        assert!((snap.windows[0].used_fraction - (1.0 - 0.89135)).abs() < 1e-5);
        assert!((snap.windows[1].used_fraction - (1.0 - 0.56875)).abs() < 1e-5);
        assert_eq!(snap.windows[2].used_fraction, 0.0);
    }

    #[test]
    fn antigravity_cli_usage_errors_classify_cleanly() {
        use cielon_harness::HarnessError;
        assert_eq!(
            classify_antigravity_usage_error(&HarnessError::NotInstalled("missing".into())),
            ProbeError::NoCredentials {
                why: NoCredentials::Missing
            }
        );
        assert_eq!(
            classify_antigravity_usage_error(&HarnessError::NotSignedIn(
                "Please sign in to view account usage.".into()
            )),
            ProbeError::NoCredentials {
                why: NoCredentials::Missing
            }
        );
        assert_eq!(
            classify_antigravity_usage_error(&HarnessError::NotSignedIn(
                "OAuth session expired (401)".into()
            )),
            ProbeError::Unauthorized { status: 401 }
        );
        assert_eq!(
            classify_antigravity_usage_error(&HarnessError::Protocol(
                "Antigravity CLI does not support `usage --json`; update Antigravity to check quota"
                    .into()
            )),
            ProbeError::NoCredentials {
                why: NoCredentials::Unsupported
            }
        );
        assert_eq!(
            classify_antigravity_usage_error(&HarnessError::Protocol(
                "Antigravity usage did not finish within 20s".into()
            )),
            ProbeError::Network { timeout: true }
        );
    }
}
