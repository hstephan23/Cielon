use serde::{Deserialize, Serialize};

use crate::EngineError;
use crate::http_error::describe_http_error;
use crate::identity::{
    DEFAULT_CIELON_EDGE_URL, LocalProfile, NativeIdentity, TeamEntry, load_local_profile,
    load_team_registry, parse_join_input, upsert_team, validate_edge_url,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeTokenResponse {
    pub access_token: String,
    pub expires_at: i64,
    #[serde(default)]
    pub org_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeStepUpResponse {
    pub token: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamInvitePreview {
    pub edge_url: String,
    pub is_custom_edge: bool,
    pub code: String,
    pub org_id: String,
    pub org_name: String,
    pub member_count: u64,
    pub role: String,
    pub require_approval: bool,
    #[serde(default)]
    pub expires_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RedeemTeamInviteResult {
    pub status: String,
    pub edge_url: String,
    pub organization_id: String,
    pub name: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateInviteLinkParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in_hours: Option<Option<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_uses: Option<Option<u32>>,
    #[serde(default)]
    pub require_approval: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamInviteInfo {
    pub id: String,
    pub org_id: String,
    pub code_hint: String,
    pub role: String,
    pub created_by: String,
    pub created_at: i64,
    #[serde(default)]
    pub expires_at: Option<i64>,
    #[serde(default)]
    pub max_uses: Option<u32>,
    pub use_count: u32,
    pub require_approval: bool,
    #[serde(default)]
    pub revoked_at: Option<i64>,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedInviteLink {
    pub invite: TeamInviteInfo,
    pub code: String,
    pub invite_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamJoinRequestInfo {
    pub id: String,
    pub org_id: String,
    pub invite_id: String,
    pub user_id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    pub role: String,
    pub status: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeDeviceInfo {
    pub device_id: String,
    pub device_pub_key: String,
    #[serde(default)]
    pub device_name: Option<String>,
    #[serde(default)]
    pub platform: Option<String>,
    pub tier: String,
    pub issued_at: i64,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
    #[serde(default)]
    pub revoked_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeDevicesResponse {
    pub devices: Vec<NativeDeviceInfo>,
    #[serde(default)]
    pub current_device_id: Option<String>,
}

async fn request_challenge(
    http: &reqwest::Client,
    edge_url: &str,
    purpose: &str,
) -> Result<String, EngineError> {
    #[derive(Deserialize)]
    struct Challenge {
        nonce: String,
    }
    let url = format!("{}/auth/native/challenge", edge_url.trim_end_matches('/'));
    let res = http
        .post(&url)
        .json(&serde_json::json!({ "purpose": purpose }))
        .send()
        .await
        .map_err(|e| EngineError::Other(format!("edge unreachable ({url}): {}", describe_http_error(e))))?;
    if !res.status().is_success() {
        return Err(error_from_response(res, "challenge").await);
    }
    let body: Challenge = res
        .json()
        .await
        .map_err(|e| EngineError::Other(format!("malformed challenge response: {}", describe_http_error(e))))?;
    Ok(body.nonce)
}

async fn error_from_response(res: reqwest::Response, label: &str) -> EngineError {
    let status = res.status().as_u16();
    let body: serde_json::Value = res.json().await.unwrap_or_default();
    let code = body["error"].as_str().unwrap_or_default();
    let message = body["message"].as_str().unwrap_or_default();
    if !code.is_empty() && !message.is_empty() {
        EngineError::Other(format!("{code}: {message}"))
    } else if !code.is_empty() {
        EngineError::Other(code.to_string())
    } else if !message.is_empty() {
        EngineError::Other(message.to_string())
    } else {
        EngineError::Other(format!("{label} failed ({status})"))
    }
}

pub async fn mint_native_token(
    http: &reqwest::Client,
    identity: &NativeIdentity,
    profile: &LocalProfile,
    edge_url: &str,
    org_id: Option<&str>,
) -> Result<NativeTokenResponse, EngineError> {
    let base = edge_url.trim_end_matches('/');
    let nonce = request_challenge(http, base, "token").await?;
    let proof = identity.sign_token_proof(org_id, &nonce)?;
    let mut payload = serde_json::json!({
        "cert": identity.cert(),
        "certSig": identity.cert_sig(),
        "nonce": nonce,
        "proof": proof,
    });
    if let Some(org) = org_id.filter(|s| !s.trim().is_empty()) {
        payload["orgId"] = serde_json::json!(org);
    }
    if profile.display_name.is_some() || profile.title.is_some() {
        let mut p = serde_json::Map::new();
        if let Some(name) = profile.display_name.as_deref().filter(|s| !s.trim().is_empty()) {
            p.insert("name".into(), serde_json::json!(name));
        }
        if let Some(title) = profile.title.as_deref().filter(|s| !s.trim().is_empty()) {
            p.insert("title".into(), serde_json::json!(title));
        }
        if !p.is_empty() {
            payload["profile"] = serde_json::Value::Object(p);
        }
    }
    let url = format!("{base}/auth/native/token");
    let res = http
        .post(&url)
        .json(&payload)
        .send()
        .await
        .map_err(|e| EngineError::Other(format!("edge unreachable ({url}): {}", describe_http_error(e))))?;
    if !res.status().is_success() {
        return Err(error_from_response(res, "native token").await);
    }
    res.json::<NativeTokenResponse>()
        .await
        .map_err(|e| EngineError::Other(format!("malformed native token response: {}", describe_http_error(e))))
}

pub async fn mint_native_step_up(
    http: &reqwest::Client,
    identity: &NativeIdentity,
    edge_url: &str,
    bearer: &str,
) -> Result<NativeStepUpResponse, EngineError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Wire {
        step_up: NativeStepUpResponse,
    }
    let base = edge_url.trim_end_matches('/');
    let nonce = request_challenge(http, base, "step_up").await?;
    let proof = identity.sign_step_up_proof(&nonce)?;
    let url = format!("{base}/auth/native/step-up");
    let res = http
        .post(&url)
        .bearer_auth(bearer)
        .json(&serde_json::json!({ "nonce": nonce, "proof": proof }))
        .send()
        .await
        .map_err(|e| EngineError::Other(format!("edge unreachable ({url}): {}", describe_http_error(e))))?;
    if !res.status().is_success() {
        return Err(error_from_response(res, "native step-up").await);
    }
    let wire: Wire = res
        .json()
        .await
        .map_err(|e| EngineError::Other(format!("malformed step-up response: {}", describe_http_error(e))))?;
    Ok(wire.step_up)
}

pub async fn create_native_team(
    http: &reqwest::Client,
    data_dir: &std::path::Path,
    identity: &NativeIdentity,
    name: &str,
    edge_url: Option<&str>,
    server_secret: Option<&str>,
    fallback_default_edge: &str,
) -> Result<TeamEntry, EngineError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 80 {
        return Err(EngineError::Other("team name must be 1-80 characters".into()));
    }
    let reg = load_team_registry(data_dir, Some(fallback_default_edge));
    let target_edge = match edge_url.map(str::trim).filter(|s| !s.is_empty()) {
        Some(custom) => validate_edge_url(custom)?,
        None => validate_edge_url(&reg.default_edge_url)?,
    };
    let profile = load_local_profile(data_dir);
    let token = mint_native_token(http, identity, &profile, &target_edge, None).await?;
    let mut req = http
        .post(format!("{target_edge}/auth/orgs"))
        .bearer_auth(&token.access_token)
        .json(&serde_json::json!({ "name": trimmed }));
    if let Some(secret) = server_secret.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.header("x-cielon-server-secret", secret);
    }
    let res = req
        .send()
        .await
        .map_err(|e| EngineError::Other(format!("edge unreachable: {}", describe_http_error(e))))?;
    if !res.status().is_success() {
        return Err(error_from_response(res, "create team").await);
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Created {
        organization_id: String,
        #[serde(default)]
        name: Option<String>,
    }
    let created: Created = res
        .json()
        .await
        .map_err(|e| EngineError::Other(format!("malformed create team response: {}", describe_http_error(e))))?;
    let entry = TeamEntry {
        org_id: created.organization_id,
        name: created.name.unwrap_or_else(|| trimmed.to_string()),
        edge_url: target_edge,
        role: Some("admin".to_string()),
        joined_at_ms: crate::now_ms(),
    };
    upsert_team(data_dir, entry.clone(), Some(fallback_default_edge))?;
    Ok(entry)
}

pub async fn preview_team_invite(
    http: &reqwest::Client,
    data_dir: &std::path::Path,
    identity: &NativeIdentity,
    input: &str,
    explicit_edge_url: Option<&str>,
    fallback_default_edge: &str,
) -> Result<TeamInvitePreview, EngineError> {
    let reg = load_team_registry(data_dir, Some(fallback_default_edge));
    let default_edge = if reg.default_edge_url.is_empty() {
        DEFAULT_CIELON_EDGE_URL
    } else {
        &reg.default_edge_url
    };
    let parsed = match explicit_edge_url.map(str::trim).filter(|s| !s.is_empty()) {
        Some(edge) => {
            let clean = validate_edge_url(edge)?;
            let mut p = parse_join_input(input, &clean)?;
            p.edge_url = clean;
            p.is_custom_edge = !p.edge_url.eq_ignore_ascii_case(default_edge);
            p
        }
        None => parse_join_input(input, default_edge)?,
    };
    let profile = load_local_profile(data_dir);
    let token = mint_native_token(http, identity, &profile, &parsed.edge_url, None).await?;
    let res = http
        .post(format!("{}/auth/invites/preview", parsed.edge_url))
        .bearer_auth(&token.access_token)
        .json(&serde_json::json!({ "code": parsed.code }))
        .send()
        .await
        .map_err(|e| EngineError::Other(format!("edge unreachable: {}", describe_http_error(e))))?;
    if !res.status().is_success() {
        return Err(error_from_response(res, "preview invite").await);
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Wire {
        org_id: String,
        org_name: String,
        member_count: u64,
        role: String,
        require_approval: bool,
        #[serde(default)]
        expires_at: Option<i64>,
    }
    let wire: Wire = res
        .json()
        .await
        .map_err(|e| EngineError::Other(format!("malformed preview response: {}", describe_http_error(e))))?;
    Ok(TeamInvitePreview {
        edge_url: parsed.edge_url,
        is_custom_edge: parsed.is_custom_edge,
        code: parsed.code,
        org_id: wire.org_id,
        org_name: wire.org_name,
        member_count: wire.member_count,
        role: wire.role,
        require_approval: wire.require_approval,
        expires_at: wire.expires_at,
    })
}

pub async fn redeem_team_invite(
    http: &reqwest::Client,
    data_dir: &std::path::Path,
    identity: &NativeIdentity,
    input: &str,
    explicit_edge_url: Option<&str>,
    display_name: Option<&str>,
    fallback_default_edge: &str,
) -> Result<RedeemTeamInviteResult, EngineError> {
    let reg = load_team_registry(data_dir, Some(fallback_default_edge));
    let default_edge = if reg.default_edge_url.is_empty() {
        DEFAULT_CIELON_EDGE_URL
    } else {
        &reg.default_edge_url
    };
    let parsed = match explicit_edge_url.map(str::trim).filter(|s| !s.is_empty()) {
        Some(edge) => {
            let clean = validate_edge_url(edge)?;
            let mut p = parse_join_input(input, &clean)?;
            p.edge_url = clean;
            p
        }
        None => parse_join_input(input, default_edge)?,
    };
    let profile = load_local_profile(data_dir);
    let token = mint_native_token(http, identity, &profile, &parsed.edge_url, None).await?;
    let mut body = serde_json::json!({ "code": parsed.code });
    if let Some(name) = display_name
        .or(profile.display_name.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        body["displayName"] = serde_json::json!(name);
    }
    let res = http
        .post(format!("{}/auth/invites/redeem", parsed.edge_url))
        .bearer_auth(&token.access_token)
        .json(&body)
        .send()
        .await
        .map_err(|e| EngineError::Other(format!("edge unreachable: {}", describe_http_error(e))))?;
    if !res.status().is_success() {
        return Err(error_from_response(res, "redeem invite").await);
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Wire {
        status: String,
        organization_id: String,
        name: String,
        role: String,
        #[serde(default)]
        request_id: Option<String>,
    }
    let wire: Wire = res
        .json()
        .await
        .map_err(|e| EngineError::Other(format!("malformed redeem response: {}", describe_http_error(e))))?;
    if wire.status == "joined" || wire.status == "already_member" {
        upsert_team(
            data_dir,
            TeamEntry {
                org_id: wire.organization_id.clone(),
                name: wire.name.clone(),
                edge_url: parsed.edge_url.clone(),
                role: Some(wire.role.clone()),
                joined_at_ms: crate::now_ms(),
            },
            Some(fallback_default_edge),
        )?;
    }
    Ok(RedeemTeamInviteResult {
        status: wire.status,
        edge_url: parsed.edge_url,
        organization_id: wire.organization_id,
        name: wire.name,
        role: wire.role,
        request_id: wire.request_id,
    })
}

pub async fn create_invite_link(
    http: &reqwest::Client,
    edge_url: &str,
    bearer: &str,
    org_id: &str,
    params: CreateInviteLinkParams,
) -> Result<CreatedInviteLink, EngineError> {
    let mut body = serde_json::Map::new();
    if let Some(role) = params.role {
        body.insert("role".into(), serde_json::json!(role));
    }
    if let Some(exp) = params.expires_in_hours {
        body.insert("expiresInHours".into(), serde_json::json!(exp));
    }
    if let Some(max) = params.max_uses {
        body.insert("maxUses".into(), serde_json::json!(max));
    }
    body.insert("requireApproval".into(), serde_json::json!(params.require_approval));

    let url = format!(
        "{}/auth/orgs/{}/invite-links",
        edge_url.trim_end_matches('/'),
        org_id
    );
    let res = http
        .post(&url)
        .bearer_auth(bearer)
        .json(&serde_json::Value::Object(body))
        .send()
        .await
        .map_err(|e| EngineError::Other(format!("edge unreachable: {}", describe_http_error(e))))?;
    if !res.status().is_success() {
        return Err(error_from_response(res, "create invite link").await);
    }
    res.json::<CreatedInviteLink>()
        .await
        .map_err(|e| EngineError::Other(format!("malformed invite link response: {}", describe_http_error(e))))
}

pub async fn list_invite_links(
    http: &reqwest::Client,
    edge_url: &str,
    bearer: &str,
    org_id: &str,
) -> Result<Vec<TeamInviteInfo>, EngineError> {
    #[derive(Deserialize)]
    struct Wire {
        invites: Vec<TeamInviteInfo>,
    }
    let url = format!(
        "{}/auth/orgs/{}/invite-links",
        edge_url.trim_end_matches('/'),
        org_id
    );
    let res = http
        .get(&url)
        .bearer_auth(bearer)
        .send()
        .await
        .map_err(|e| EngineError::Other(format!("edge unreachable: {}", describe_http_error(e))))?;
    if !res.status().is_success() {
        return Err(error_from_response(res, "list invite links").await);
    }
    Ok(res
        .json::<Wire>()
        .await
        .map_err(|e| EngineError::Other(format!("malformed invite list response: {}", describe_http_error(e))))?
        .invites)
}

pub async fn revoke_invite_link(
    http: &reqwest::Client,
    edge_url: &str,
    bearer: &str,
    org_id: &str,
    invite_id: &str,
) -> Result<(), EngineError> {
    let url = format!(
        "{}/auth/orgs/{}/invite-links/{}",
        edge_url.trim_end_matches('/'),
        org_id,
        invite_id
    );
    let res = http
        .delete(&url)
        .bearer_auth(bearer)
        .send()
        .await
        .map_err(|e| EngineError::Other(format!("edge unreachable: {}", describe_http_error(e))))?;
    if !res.status().is_success() {
        return Err(error_from_response(res, "revoke invite link").await);
    }
    Ok(())
}

pub async fn list_join_requests(
    http: &reqwest::Client,
    edge_url: &str,
    bearer: &str,
    org_id: &str,
) -> Result<Vec<TeamJoinRequestInfo>, EngineError> {
    #[derive(Deserialize)]
    struct Wire {
        requests: Vec<TeamJoinRequestInfo>,
    }
    let url = format!(
        "{}/auth/orgs/{}/join-requests",
        edge_url.trim_end_matches('/'),
        org_id
    );
    let res = http
        .get(&url)
        .bearer_auth(bearer)
        .send()
        .await
        .map_err(|e| EngineError::Other(format!("edge unreachable: {}", describe_http_error(e))))?;
    if !res.status().is_success() {
        return Err(error_from_response(res, "list join requests").await);
    }
    Ok(res
        .json::<Wire>()
        .await
        .map_err(|e| EngineError::Other(format!("malformed join requests response: {}", describe_http_error(e))))?
        .requests)
}

pub async fn resolve_join_request(
    http: &reqwest::Client,
    edge_url: &str,
    bearer: &str,
    org_id: &str,
    request_id: &str,
    approve: bool,
) -> Result<serde_json::Value, EngineError> {
    let action = if approve { "approve" } else { "deny" };
    let url = format!(
        "{}/auth/orgs/{}/join-requests/{}/{}",
        edge_url.trim_end_matches('/'),
        org_id,
        request_id,
        action
    );
    let res = http
        .post(&url)
        .bearer_auth(bearer)
        .send()
        .await
        .map_err(|e| EngineError::Other(format!("edge unreachable: {}", describe_http_error(e))))?;
    if !res.status().is_success() {
        return Err(error_from_response(res, "resolve join request").await);
    }
    res.json::<serde_json::Value>()
        .await
        .map_err(|e| EngineError::Other(format!("malformed join request response: {}", describe_http_error(e))))
}

pub async fn list_native_devices(
    http: &reqwest::Client,
    edge_url: &str,
    bearer: &str,
) -> Result<NativeDevicesResponse, EngineError> {
    let url = format!("{}/auth/native/devices", edge_url.trim_end_matches('/'));
    let res = http
        .get(&url)
        .bearer_auth(bearer)
        .send()
        .await
        .map_err(|e| EngineError::Other(format!("edge unreachable: {}", describe_http_error(e))))?;
    if !res.status().is_success() {
        return Err(error_from_response(res, "list devices").await);
    }
    res.json::<NativeDevicesResponse>()
        .await
        .map_err(|e| EngineError::Other(format!("malformed devices response: {}", describe_http_error(e))))
}

pub async fn revoke_native_device(
    http: &reqwest::Client,
    identity: &NativeIdentity,
    edge_url: &str,
    bearer: &str,
    target_device_id: &str,
) -> Result<String, EngineError> {
    #[derive(Deserialize)]
    struct Wire {
        status: String,
    }
    let base = edge_url.trim_end_matches('/');
    let nonce = request_challenge(http, base, "revoke_device").await?;
    let proof = identity.sign_device_revoke_proof(target_device_id, &nonce)?;
    let url = format!("{base}/auth/native/devices/{target_device_id}/revoke");
    let res = http
        .post(&url)
        .bearer_auth(bearer)
        .json(&serde_json::json!({ "nonce": nonce, "proof": proof }))
        .send()
        .await
        .map_err(|e| EngineError::Other(format!("edge unreachable: {}", describe_http_error(e))))?;
    if !res.status().is_success() {
        return Err(error_from_response(res, "revoke device").await);
    }
    Ok(res
        .json::<Wire>()
        .await
        .map_err(|e| EngineError::Other(format!("malformed revoke response: {}", describe_http_error(e))))?
        .status)
}
