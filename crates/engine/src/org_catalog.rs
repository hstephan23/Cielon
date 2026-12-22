use std::collections::BTreeMap;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};
use cielon_proto::{
    McpAuthKind, McpChange, McpTransport, OrgCatalogInstallResult, OrgCatalogItem, OrgCatalogKind,
    OrgSigningKey, RequestMcpChangeParams, UpsertMcpServerRequest, is_org_cloud_device,
};
use cielon_rpc::{RpcError, RpcReply, methods, parse_params};

use crate::EngineError;
use crate::mcp_servers::McpServers;
use crate::org_sync::OrgSync;
use crate::plugins::install::{self, FORMAT as PLUGIN_FORMAT, Source};
use crate::plugins::manifest::{self, MANIFEST_FILE, Manifest};
use crate::plugins::package::{self, MAX_PACKAGE_BYTES, Words};
use crate::plugins::scan;
use crate::plugins::signing::{self, SigningKey};
use crate::plugins::template_packages;
use crate::plugins::{Plugins, TEMPLATES_DIR};

pub const ORG_SIGNING_KEY_PROOF_PREFIX: &str = "zeron-org-key:v1:";
pub const THEME_FORMAT: &str = "zeron-theme:v1";
pub const THEME_PAYLOAD_PREFIX: &str = "zeron-theme:v1\n";
pub const MCP_FORMAT: &str = "zeron-mcp:v1";
pub const MCP_PAYLOAD_PREFIX: &str = "zeron-mcp:v1\n";

const ORG_CATALOG_SOURCE_KIND: &str = "org-catalog";
const DEFAULT_PUBLISH_VERSION: &str = "1.0.0";
const MAX_ID_LEN: usize = 64;
const MAX_VERSION_LEN: usize = 32;

const DATA_ONLY_WORDS: Words = Words {
    not_a_package: "not_a_package: Invalid org catalog package format",
    unsigned: "unsigned: Org catalog package is unsigned",
    tampered: "tampered: Org catalog package files do not match its signature",
    bad_signature: "bad_signature: Org catalog package signature is invalid",
    too_big: "too_big: Org catalog package exceeds maximum allowed size",
    bad_file: "bad_file: Org catalog data-only package may not contain files ({rel})",
};

#[derive(Debug, Clone)]
pub struct VerifiedCatalogArtifact {
    pub kind: OrgCatalogKind,
    pub id: String,
    pub version: String,
    pub sha256: String,
    pub signing_key: String,
    pub org_key: OrgSigningKey,
    pub manifest: Value,
    pub files: BTreeMap<String, Vec<u8>>,
    pub plugin_package: Option<install::Package>,
    pub template_package: Option<template_packages::Package>,
}

pub fn is_valid_catalog_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    (1..=MAX_ID_LEN).contains(&bytes.len())
        && matches!(bytes[0], b'a'..=b'z' | b'0'..=b'9')
        && bytes[1..]
            .iter()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

pub fn is_valid_catalog_version(version: &str) -> bool {
    let bytes = version.as_bytes();
    (1..=MAX_VERSION_LEN).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
}

fn validate_theme_manifest(manifest: &Value) -> Result<(), String> {
    let theme_root = manifest
        .get("theme")
        .filter(|v| v.is_object())
        .or_else(|| manifest.get("palette").filter(|v| v.is_object()))
        .unwrap_or(manifest);
    if let Some(vscode) = theme_root
        .get("vscode")
        .or_else(|| manifest.get("vscode"))
        .filter(|v| !v.is_null())
    {
        if !vscode.is_object() && !vscode.is_string() {
            return Err("invalid theme manifest: `vscode` must be an object or JSON5 string".into());
        }
        return Ok(());
    }
    let mut count = 0usize;
    for scheme in ["light", "dark"] {
        if let Some(p) = theme_root.get(scheme).filter(|v| !v.is_null()) {
            cielon_theme::catalog::Palette::from_json(p, scheme)
                .map_err(|errs| format!("invalid theme manifest `{scheme}` palette: {}", errs.join("; ")))?;
            count += 1;
        }
    }
    if count == 0 {
        return Err("invalid theme manifest: expected `light`, `dark`, or `vscode`".into());
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct McpManifestSpec {
    name: String,
    preset: Option<String>,
    transport: McpTransport,
    url: Option<String>,
    command: Option<String>,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    auth_kind: McpAuthKind,
    oauth_client_id: Option<String>,
    oauth_scopes: Vec<String>,
}

fn parse_mcp_manifest(manifest: &Value, fallback_id: &str) -> Result<McpManifestSpec, String> {
    let server = manifest
        .get("server")
        .filter(|v| v.is_object())
        .unwrap_or(manifest);
    let field = |k: &str| server.get(k).or_else(|| manifest.get(k));
    let name = field("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            manifest["name"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(fallback_id)
        .to_owned();
    let preset = field("preset")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let transport: McpTransport = match field("transport").filter(|v| !v.is_null()) {
        Some(v) => serde_json::from_value(v.clone())
            .map_err(|e| format!("invalid MCP transport: {e}"))?,
        None => {
            if field("command")
                .and_then(Value::as_str)
                .is_some_and(|c| !c.trim().is_empty())
            {
                McpTransport::Stdio
            } else {
                McpTransport::Http
            }
        }
    };
    let url = field("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let command = field("command")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let args = match field("args").filter(|v| !v.is_null()) {
        Some(v) => serde_json::from_value::<Vec<String>>(v.clone())
            .map_err(|e| format!("invalid MCP args: {e}"))?,
        None => Vec::new(),
    };
    let env = match field("env").filter(|v| !v.is_null()) {
        Some(v) => serde_json::from_value::<BTreeMap<String, String>>(v.clone())
            .map_err(|e| format!("invalid MCP env: {e}"))?,
        None => BTreeMap::new(),
    };
    let auth_kind = match field("authKind").filter(|v| !v.is_null()) {
        Some(v) => serde_json::from_value::<McpAuthKind>(v.clone())
            .map_err(|e| format!("invalid MCP authKind: {e}"))?,
        None => match transport {
            McpTransport::Stdio => McpAuthKind::None,
            McpTransport::Http | McpTransport::Sse => McpAuthKind::OAuth,
        },
    };
    let oauth_client_id = field("oauthClientId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let oauth_scopes = match field("oauthScopes").filter(|v| !v.is_null()) {
        Some(v) => serde_json::from_value::<Vec<String>>(v.clone())
            .map_err(|e| format!("invalid MCP oauthScopes: {e}"))?,
        None => Vec::new(),
    };

    match transport {
        McpTransport::Stdio => {
            if command.is_none() {
                return Err("invalid MCP manifest: stdio transport requires `command`".into());
            }
        }
        McpTransport::Http | McpTransport::Sse => {
            if url.is_none() && preset.is_none() {
                return Err("invalid MCP manifest: remote transport requires `url` or `preset`".into());
            }
            if let Some(u) = &url {
                let parsed = reqwest::Url::parse(u)
                    .map_err(|e| format!("invalid MCP manifest URL '{u}': {e}"))?;
                if parsed.scheme() != "https" {
                    return Err("invalid MCP manifest: remote URL must use https://".into());
                }
            }
        }
    }

    Ok(McpManifestSpec {
        name,
        preset,
        transport,
        url,
        command,
        args,
        env,
        auth_kind,
        oauth_client_id,
        oauth_scopes,
    })
}

pub fn verify_catalog_artifact(
    kind: OrgCatalogKind,
    id: &str,
    version: &str,
    expected_sha256: &str,
    raw_bytes: &[u8],
    org_keys: &[OrgSigningKey],
) -> Result<VerifiedCatalogArtifact, String> {
    if !is_valid_catalog_id(id) {
        return Err(format!("invalid_request: invalid catalog item id {id:?}"));
    }
    let trimmed_version = version.trim();
    if !trimmed_version.is_empty() && !is_valid_catalog_version(trimmed_version) {
        return Err(format!("invalid_request: invalid catalog item version {version:?}"));
    }

    let actual_sha256 = signing::sha256_hex(raw_bytes);
    let expected = expected_sha256.trim();
    if !expected.is_empty() && !actual_sha256.eq_ignore_ascii_case(expected) {
        return Err(format!(
            "sha256_mismatch: expected {expected}, computed {actual_sha256}"
        ));
    }
    if raw_bytes.len() as u64 > MAX_PACKAGE_BYTES {
        return Err("tampered_signature: artifact exceeds maximum allowed size".into());
    }

    let (signing_key, resolved_version, manifest, files, plugin_package, template_package) =
        match kind {
            OrgCatalogKind::Plugin => {
                let pkg = install::parse(raw_bytes.to_vec())
                    .map_err(|e| format!("tampered_signature: {e}"))?;
                if pkg.id() != id {
                    return Err(format!(
                        "tampered_signature: plugin manifest id {:?} does not match {:?}",
                        pkg.id(),
                        id
                    ));
                }
                let pkg_version = pkg.manifest.version.trim().to_owned();
                if !trimmed_version.is_empty() && pkg_version != trimmed_version {
                    return Err(format!(
                        "tampered_signature: plugin version {:?} does not match {:?}",
                        pkg_version, trimmed_version
                    ));
                }
                let key = pkg.key.clone();
                let manifest = pkg.manifest.raw.clone();
                let files = pkg.files.clone();
                (key, pkg_version, manifest, files, Some(pkg), None)
            }
            OrgCatalogKind::Template => {
                let pkg = template_packages::parse(raw_bytes.to_vec())
                    .map_err(|e| format!("tampered_signature: {e}"))?;
                if pkg.id() != id {
                    return Err(format!(
                        "tampered_signature: template manifest id {:?} does not match {:?}",
                        pkg.id(),
                        id
                    ));
                }
                let pkg_version = pkg.version();
                if !trimmed_version.is_empty() && pkg_version != trimmed_version {
                    return Err(format!(
                        "tampered_signature: template version {:?} does not match {:?}",
                        pkg_version, trimmed_version
                    ));
                }
                let key = pkg.key.clone();
                let manifest = pkg.manifest.clone();
                let files = pkg.files.clone();
                (key, pkg_version, manifest, files, None, Some(pkg))
            }
            OrgCatalogKind::Theme => {
                let verified = package::parse(
                    raw_bytes.to_vec(),
                    THEME_FORMAT,
                    THEME_PAYLOAD_PREFIX,
                    |_| false,
                    &DATA_ONLY_WORDS,
                )
                .map_err(|e| format!("tampered_signature: {e}"))?;
                check_data_manifest_identity(&verified.manifest, id, trimmed_version)?;
                validate_theme_manifest(&verified.manifest)?;
                let resolved_ver = verified.manifest["version"].as_str().unwrap_or("").trim().to_owned();
                (
                    verified.key,
                    resolved_ver,
                    verified.manifest,
                    verified.files,
                    None,
                    None,
                )
            }
            OrgCatalogKind::Mcp => {
                let verified = package::parse(
                    raw_bytes.to_vec(),
                    MCP_FORMAT,
                    MCP_PAYLOAD_PREFIX,
                    |_| false,
                    &DATA_ONLY_WORDS,
                )
                .map_err(|e| format!("tampered_signature: {e}"))?;
                check_data_manifest_identity(&verified.manifest, id, trimmed_version)?;
                parse_mcp_manifest(&verified.manifest, id)?;
                let resolved_ver = verified.manifest["version"].as_str().unwrap_or("").trim().to_owned();
                (
                    verified.key,
                    resolved_ver,
                    verified.manifest,
                    verified.files,
                    None,
                    None,
                )
            }
        };

    let matched = org_keys
        .iter()
        .find(|entry| entry.key == signing_key)
        .ok_or_else(|| {
            format!(
                "untrusted_signing_key: signing key {signing_key} is not registered for this organization"
            )
        })?;
    if matched.revoked_at.is_some() {
        return Err(format!(
            "revoked_signing_key: organization signing key {} was revoked",
            matched.fingerprint
        ));
    }

    Ok(VerifiedCatalogArtifact {
        kind,
        id: id.to_owned(),
        version: resolved_version,
        sha256: actual_sha256,
        signing_key,
        org_key: matched.clone(),
        manifest,
        files,
        plugin_package,
        template_package,
    })
}

fn check_data_manifest_identity(
    manifest: &Value,
    expected_id: &str,
    expected_version: &str,
) -> Result<(), String> {
    let manifest_id = manifest["id"].as_str().unwrap_or("").trim();
    if manifest_id != expected_id || !is_valid_catalog_id(manifest_id) {
        return Err(format!(
            "tampered_signature: manifest id {manifest_id:?} does not match {expected_id:?}"
        ));
    }
    let manifest_ver = manifest["version"].as_str().unwrap_or("").trim();
    if !is_valid_catalog_version(manifest_ver) {
        return Err(format!(
            "tampered_signature: manifest version {manifest_ver:?} is invalid"
        ));
    }
    if !expected_version.is_empty() && manifest_ver != expected_version {
        return Err(format!(
            "tampered_signature: manifest version {manifest_ver:?} does not match {expected_version:?}"
        ));
    }
    Ok(())
}

fn encode_url_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn resolve_org_id(org_sync: &OrgSync, explicit: Option<&str>) -> Result<String, EngineError> {
    if let Some(id) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(id.to_owned());
    }
    org_sync.require_org_id()
}

fn checked_catalog_segment(label: &str, value: &str, valid: fn(&str) -> bool) -> Result<String, EngineError> {
    let trimmed = value.trim();
    if !valid(trimmed) {
        return Err(EngineError::Other(format!(
            "invalid_request: invalid catalog {label} {trimmed:?}"
        )));
    }
    Ok(trimmed.to_owned())
}

async fn edge_json(
    org_sync: &OrgSync,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Result<Value, EngineError> {
    let res = org_sync.http_send(method, path, body).await?;
    if !res.status().is_success() {
        return Err(crate::org_sync::http_status_to_engine_error(res).await);
    }
    res.json::<Value>()
        .await
        .map_err(|e| EngineError::Other(format!("malformed org catalog response: {e}")))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct OrgIdParams {
    pub org_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AddSigningKeyParams {
    pub org_id: Option<String>,
    pub key: Option<String>,
    pub proof: Option<String>,
    pub label: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevokeSigningKeyParams {
    #[serde(default)]
    pub org_id: Option<String>,
    pub key: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ListCatalogParams {
    pub org_id: Option<String>,
    pub kind: Option<OrgCatalogKind>,
    pub auto_load_cloud: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishCatalogParams {
    #[serde(default)]
    pub org_id: Option<String>,
    pub kind: OrgCatalogKind,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub artifact_base64: Option<String>,
    #[serde(default)]
    pub recommended: Option<bool>,
    #[serde(default)]
    pub auto_load_cloud: Option<bool>,
    #[serde(default)]
    pub light: Option<Value>,
    #[serde(default)]
    pub dark: Option<Value>,
    #[serde(default)]
    pub vscode: Option<Value>,
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub transport: Option<McpTransport>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Option<Vec<String>>,
    #[serde(default)]
    pub env: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub auth_kind: Option<McpAuthKind>,
    #[serde(default)]
    pub oauth_client_id: Option<String>,
    #[serde(default)]
    pub oauth_scopes: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCatalogParams {
    #[serde(default)]
    pub org_id: Option<String>,
    pub kind: OrgCatalogKind,
    pub id: String,
    pub version: String,
    #[serde(default)]
    pub recommended: Option<bool>,
    #[serde(default)]
    pub auto_load_cloud: Option<bool>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogItemTargetParams {
    #[serde(default)]
    pub org_id: Option<String>,
    pub kind: OrgCatalogKind,
    pub id: String,
    #[serde(default)]
    pub version: Option<String>,
}

pub async fn list_signing_keys(
    org_sync: &OrgSync,
    org_id: Option<&str>,
) -> Result<Vec<OrgSigningKey>, EngineError> {
    let org_id = resolve_org_id(org_sync, org_id)?;
    let path = format!("/org/{}/signing-keys", encode_url_segment(&org_id));
    let val = edge_json(org_sync, Method::GET, &path, None).await?;
    let keys: Vec<OrgSigningKey> = serde_json::from_value(
        val.get("keys").cloned().unwrap_or_else(|| json!([])),
    )
    .map_err(|e| EngineError::Other(format!("malformed signing keys response: {e}")))?;
    org_sync.replace_signing_keys_cache_for_org(&org_id, keys.clone());
    Ok(keys)
}

pub async fn add_signing_key(
    org_sync: &OrgSync,
    data_dir: &Path,
    params: AddSigningKeyParams,
) -> Result<OrgSigningKey, EngineError> {
    let org_id = resolve_org_id(org_sync, params.org_id.as_deref())?;
    let (key, proof) = match (
        params.key.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        params.proof.as_deref().map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(k), Some(p)) => (k.to_owned(), p.to_owned()),
        (Some(k), None) => {
            let signing_key = signing::load_or_create_key(data_dir)
                .map_err(|e| EngineError::Other(format!("failed to load signing key: {e}")))?;
            if signing_key.public() != k {
                return Err(EngineError::Other(
                    "invalid_request: proof is required when registering an external signing key"
                        .into(),
                ));
            }
            let proof = signing_key.sign(format!("{ORG_SIGNING_KEY_PROOF_PREFIX}{org_id}:{k}").as_bytes());
            (k.to_owned(), proof)
        }
        (None, Some(_)) => {
            return Err(EngineError::Other(
                "invalid_request: key is required when proof is provided".into(),
            ));
        }
        (None, None) => {
            let signing_key = signing::load_or_create_key(data_dir)
                .map_err(|e| EngineError::Other(format!("failed to load signing key: {e}")))?;
            let k = signing_key.public();
            let proof = signing_key.sign(format!("{ORG_SIGNING_KEY_PROOF_PREFIX}{org_id}:{k}").as_bytes());
            (k, proof)
        }
    };
    let label = params
        .label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Primary signing key")
        .to_owned();
    let mut body = json!({
        "key": key,
        "proof": proof,
        "label": label,
    });
    let auth = org_sync.auth();
    if let Some(step_up) = auth.as_ref().and_then(|a| a.step_up()) {
        body["stepUp"] = Value::String(step_up);
    }

    let path = format!("/org/{}/signing-keys", encode_url_segment(&org_id));
    let res = org_sync.http_send(Method::POST, &path, Some(body)).await?;
    if !res.status().is_success() {
        let err = crate::org_sync::http_status_to_engine_error(res).await;
        if err.to_string().contains("step_up_required") {
            if let Some(auth) = &auth {
                auth.clear_step_up();
            }
            return Err(EngineError::PermissionDenied("step_up_required".into()));
        }
        return Err(err);
    }
    let val = res
        .json::<Value>()
        .await
        .map_err(|e| EngineError::Other(format!("malformed add signing key response: {e}")))?;
    let added: OrgSigningKey = serde_json::from_value(
        val.get("key").cloned().ok_or_else(|| {
            EngineError::Other("malformed add signing key response: missing `key`".into())
        })?,
    )
    .map_err(|e| EngineError::Other(format!("malformed signing key object: {e}")))?;
    org_sync.upsert_signing_key_cache_for_org(&org_id, added.clone());
    Ok(added)
}

pub async fn revoke_signing_key(
    org_sync: &OrgSync,
    plugins: Option<&Plugins>,
    params: RevokeSigningKeyParams,
) -> Result<OrgSigningKey, EngineError> {
    let org_id = resolve_org_id(org_sync, params.org_id.as_deref())?;
    let key = params.key.trim();
    if key.is_empty() {
        return Err(EngineError::Other("invalid_request: signing key is required".into()));
    }
    let path = format!(
        "/org/{}/signing-keys/{}",
        encode_url_segment(&org_id),
        encode_url_segment(key)
    );
    let val = edge_json(org_sync, Method::DELETE, &path, None).await?;
    let revoked = if let Some(obj) = val.get("key").filter(|v| v.is_object()) {
        let parsed: OrgSigningKey = serde_json::from_value(obj.clone())
            .map_err(|e| EngineError::Other(format!("malformed revoked key object: {e}")))?;
        org_sync.upsert_signing_key_cache_for_org(&org_id, parsed.clone());
        parsed
    } else {
        let refreshed = list_signing_keys(org_sync, Some(&org_id)).await?;
        refreshed
            .into_iter()
            .find(|k| k.key == key)
            .ok_or_else(|| EngineError::Other(format!("signing key {key} was revoked")))?
    };
    if let Some(plugins) = plugins {
        plugins.rescan().await;
    }
    Ok(revoked)
}

pub async fn list_catalog(
    org_sync: &OrgSync,
    params: ListCatalogParams,
) -> Result<Vec<OrgCatalogItem>, EngineError> {
    let org_id = resolve_org_id(org_sync, params.org_id.as_deref())?;
    let mut query_parts = Vec::new();
    if let Some(kind) = params.kind {
        query_parts.push(format!("kind={}", kind.as_str()));
    }
    if params.auto_load_cloud == Some(true) {
        query_parts.push("autoLoadCloud=1".to_string());
    }
    let query = if query_parts.is_empty() {
        String::new()
    } else {
        format!("?{}", query_parts.join("&"))
    };
    let path = format!("/org/{}/catalog{query}", encode_url_segment(&org_id));
    let val = edge_json(org_sync, Method::GET, &path, None).await?;
    let items: Vec<OrgCatalogItem> = serde_json::from_value(
        val.get("items").cloned().unwrap_or_else(|| json!([])),
    )
    .map_err(|e| EngineError::Other(format!("malformed org catalog list response: {e}")))?;
    if params.kind.is_none() && params.auto_load_cloud.is_none() {
        org_sync.replace_catalog_items_cache_for_org(&org_id, items.clone());
    }
    Ok(items)
}

pub async fn download_catalog_artifact(
    org_sync: &OrgSync,
    org_id: &str,
    kind: OrgCatalogKind,
    id: &str,
    version: &str,
) -> Result<Vec<u8>, EngineError> {
    let id = checked_catalog_segment("id", id, is_valid_catalog_id)?;
    let version = checked_catalog_segment("version", version, is_valid_catalog_version)?;
    let path = format!(
        "/org/{}/catalog/{}/{}/{}/artifact",
        encode_url_segment(org_id),
        kind.as_str(),
        encode_url_segment(&id),
        encode_url_segment(&version)
    );
    let res = org_sync.http_send(Method::GET, &path, None).await?;
    if !res.status().is_success() {
        return Err(crate::org_sync::http_status_to_engine_error(res).await);
    }
    let bytes = res
        .bytes()
        .await
        .map_err(|e| EngineError::Other(format!("failed reading org catalog artifact: {e}")))?;
    if bytes.len() as u64 > MAX_PACKAGE_BYTES {
        return Err(EngineError::Other(
            "too_big: downloaded org catalog artifact exceeds max size".into(),
        ));
    }
    Ok(bytes.to_vec())
}

pub async fn update_catalog_item(
    org_sync: &OrgSync,
    params: UpdateCatalogParams,
) -> Result<OrgCatalogItem, EngineError> {
    let org_id = resolve_org_id(org_sync, params.org_id.as_deref())?;
    let id = checked_catalog_segment("id", &params.id, is_valid_catalog_id)?;
    let version = checked_catalog_segment("version", &params.version, is_valid_catalog_version)?;
    let mut patch = serde_json::Map::new();
    if let Some(recommended) = params.recommended {
        patch.insert("recommended".into(), json!(recommended));
    }
    if let Some(auto_load_cloud) = params.auto_load_cloud {
        patch.insert("autoLoadCloud".into(), json!(auto_load_cloud));
    }
    if let Some(name) = params.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        patch.insert("name".into(), json!(name));
    }
    if let Some(desc) = params.description {
        patch.insert("description".into(), json!(desc.trim()));
    }
    let path = format!(
        "/org/{}/catalog/{}/{}/{}",
        encode_url_segment(&org_id),
        params.kind.as_str(),
        encode_url_segment(&id),
        encode_url_segment(&version)
    );
    let val = edge_json(org_sync, Method::PATCH, &path, Some(Value::Object(patch))).await?;
    let item: OrgCatalogItem = serde_json::from_value(
        val.get("item").cloned().ok_or_else(|| {
            EngineError::Other("malformed update catalog response: missing `item`".into())
        })?,
    )
    .map_err(|e| EngineError::Other(format!("malformed catalog item response: {e}")))?;
    org_sync.upsert_catalog_item_cache_for_org(&org_id, item.clone());
    Ok(item)
}

pub async fn delete_catalog_item(
    org_sync: &OrgSync,
    params: CatalogItemTargetParams,
) -> Result<Value, EngineError> {
    let org_id = resolve_org_id(org_sync, params.org_id.as_deref())?;
    let id = checked_catalog_segment("id", &params.id, is_valid_catalog_id)?;
    let version = checked_catalog_segment(
        "version",
        params.version.as_deref().unwrap_or(""),
        is_valid_catalog_version,
    )?;
    let path = format!(
        "/org/{}/catalog/{}/{}/{}",
        encode_url_segment(&org_id),
        params.kind.as_str(),
        encode_url_segment(&id),
        encode_url_segment(&version)
    );
    let val = edge_json(org_sync, Method::DELETE, &path, None).await?;
    org_sync.remove_catalog_item_cache_for_org(&org_id, params.kind, &id, &version);
    Ok(val)
}

pub async fn publish_catalog_item(
    org_sync: &OrgSync,
    plugins: &Plugins,
    mcp_servers: Option<&McpServers>,
    params: PublishCatalogParams,
) -> Result<OrgCatalogItem, EngineError> {
    let org_id = resolve_org_id(org_sync, params.org_id.as_deref())?;
    let built = build_publish_artifact(plugins, mcp_servers, &params)
        .await
        .map_err(EngineError::Other)?;
    let sha256 = signing::sha256_hex(&built.raw_bytes);
    let artifact_base64 = B64.encode(&built.raw_bytes);

    let body = json!({
        "kind": params.kind.as_str(),
        "id": built.id,
        "version": built.version,
        "name": built.name,
        "description": built.description,
        "artifactBase64": artifact_base64,
        "sha256": sha256,
        "recommended": params.recommended.unwrap_or(false),
        "autoLoadCloud": params.auto_load_cloud.unwrap_or(false),
    });
    let path = format!("/org/{}/catalog", encode_url_segment(&org_id));
    let val = edge_json(org_sync, Method::POST, &path, Some(body)).await?;
    let item: OrgCatalogItem = serde_json::from_value(
        val.get("item").cloned().ok_or_else(|| {
            EngineError::Other("malformed publish catalog response: missing `item`".into())
        })?,
    )
    .map_err(|e| EngineError::Other(format!("malformed catalog item response: {e}")))?;
    org_sync.upsert_catalog_item_cache_for_org(&org_id, item.clone());
    Ok(item)
}

struct BuiltArtifact {
    id: String,
    version: String,
    name: String,
    description: String,
    raw_bytes: Vec<u8>,
}

async fn build_publish_artifact(
    plugins: &Plugins,
    mcp_servers: Option<&McpServers>,
    params: &PublishCatalogParams,
) -> Result<BuiltArtifact, String> {
    if let Some(raw_b64) = params.artifact_base64.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let raw_bytes = B64
            .decode(raw_b64)
            .map_err(|_| "invalid_request: invalid artifactBase64".to_owned())?;
        return parse_prebuilt_artifact(&raw_bytes, params);
    }

    let key = signing::load_or_create_key(plugins.data_dir())
        .map_err(|e| format!("couldn't load signing key: {e}"))?;
    let local_id = params
        .source_id
        .as_deref()
        .or(params.id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "invalid_request: id or artifactBase64 is required".to_owned())?
        .to_owned();
    let publish_id = params
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&local_id)
        .to_owned();
    if !is_valid_catalog_id(&publish_id) {
        return Err(format!("invalid_request: invalid catalog id {publish_id:?}"));
    }

    match params.kind {
        OrgCatalogKind::Plugin => build_plugin_artifact(
            plugins.plugins_dir().to_path_buf(),
            local_id,
            publish_id,
            params.version.clone(),
            params.name.clone(),
            params.description.clone(),
            key,
        )
        .await,
        OrgCatalogKind::Template => {
            let templates_dir = plugins.data_dir().join(TEMPLATES_DIR);
            let version_override = params.version.clone();
            let name_override = params.name.clone();
            let desc_override = params.description.clone();
            tokio::task::spawn_blocking(move || {
                let (raw_bytes, manifest, _count) = template_packages::pack_bytes(
                    &templates_dir,
                    &local_id,
                    version_override.as_deref(),
                    name_override.as_deref(),
                    desc_override.as_deref(),
                    &key,
                )?;
                let mut manifest = manifest;
                if manifest["id"].as_str() != Some(publish_id.as_str()) {
                    return Err(format!(
                        "invalid_request: template publish id {:?} must match local template {:?}",
                        publish_id,
                        manifest["id"].as_str().unwrap_or("")
                    ));
                }
                let version = manifest["version"].as_str().unwrap_or(DEFAULT_PUBLISH_VERSION).trim().to_owned();
                if !is_valid_catalog_version(&version) {
                    return Err(format!("invalid_request: invalid template version {version:?}"));
                }
                let name = manifest["name"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&publish_id)
                    .trim()
                    .to_owned();
                let description = manifest
                    .get_mut("description")
                    .and_then(|v| v.as_str().map(str::trim).map(str::to_owned))
                    .unwrap_or_default();
                Ok(BuiltArtifact {
                    id: publish_id,
                    version,
                    name,
                    description,
                    raw_bytes,
                })
            })
            .await
            .map_err(|_| "failed packing template".to_owned())?
        }
        OrgCatalogKind::Theme => build_theme_artifact(plugins.data_dir(), &local_id, &publish_id, params, &key),
        OrgCatalogKind::Mcp => build_mcp_artifact(mcp_servers, &local_id, &publish_id, params, &key),
    }
}

fn parse_prebuilt_artifact(
    raw_bytes: &[u8],
    params: &PublishCatalogParams,
) -> Result<BuiltArtifact, String> {
    let manifest: Value = match params.kind {
        OrgCatalogKind::Plugin => {
            let pkg = install::parse(raw_bytes.to_vec())?;
            pkg.manifest.raw
        }
        OrgCatalogKind::Template => {
            let pkg = template_packages::parse(raw_bytes.to_vec())?;
            pkg.manifest
        }
        OrgCatalogKind::Theme => {
            let verified = package::parse(
                raw_bytes.to_vec(),
                THEME_FORMAT,
                THEME_PAYLOAD_PREFIX,
                |_| false,
                &DATA_ONLY_WORDS,
            )?;
            validate_theme_manifest(&verified.manifest)?;
            verified.manifest
        }
        OrgCatalogKind::Mcp => {
            let verified = package::parse(
                raw_bytes.to_vec(),
                MCP_FORMAT,
                MCP_PAYLOAD_PREFIX,
                |_| false,
                &DATA_ONLY_WORDS,
            )?;
            let id = verified.manifest["id"].as_str().unwrap_or("");
            parse_mcp_manifest(&verified.manifest, id)?;
            verified.manifest
        }
    };

    let manifest_id = manifest["id"].as_str().unwrap_or("").trim().to_owned();
    let manifest_ver = manifest["version"].as_str().unwrap_or("").trim().to_owned();
    if let Some(explicit_id) = params.id.as_deref().map(str::trim).filter(|s| !s.is_empty())
        && explicit_id != manifest_id
    {
        return Err(format!(
            "tampered_signature: id {explicit_id:?} does not match signed manifest id {manifest_id:?}"
        ));
    }
    if let Some(explicit_ver) = params.version.as_deref().map(str::trim).filter(|s| !s.is_empty())
        && explicit_ver != manifest_ver
    {
        return Err(format!(
            "tampered_signature: version {explicit_ver:?} does not match signed manifest version {manifest_ver:?}"
        ));
    }
    if !is_valid_catalog_id(&manifest_id) || !is_valid_catalog_version(&manifest_ver) {
        return Err("invalid_request: signed artifact manifest has invalid id or version".into());
    }
    let name = params
        .name
        .as_deref()
        .or_else(|| manifest["name"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&manifest_id)
        .to_owned();
    let description = params
        .description
        .as_deref()
        .or_else(|| manifest["description"].as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    Ok(BuiltArtifact {
        id: manifest_id,
        version: manifest_ver,
        name,
        description,
        raw_bytes: raw_bytes.to_vec(),
    })
}

async fn build_plugin_artifact(
    plugins_dir: std::path::PathBuf,
    local_id: String,
    publish_id: String,
    version_override: Option<String>,
    name_override: Option<String>,
    desc_override: Option<String>,
    key: SigningKey,
) -> Result<BuiltArtifact, String> {
    tokio::task::spawn_blocking(move || {
        manifest::check_id(&local_id)?;
        let folder = plugins_dir.join(&local_id);
        let inspected = scan::inspect(&folder, false);
        if let Some(error) = inspected.error {
            return Err(error);
        }
        let manifest_parsed = inspected
            .manifest
            .as_ref()
            .ok_or_else(|| format!("There's no plugin {local_id}"))?;
        let mut raw_manifest = manifest_parsed.raw.clone();
        if let Some(obj) = raw_manifest.as_object_mut() {
            obj.insert("id".into(), Value::String(publish_id.clone()));
            if let Some(v) = version_override.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                obj.insert("version".into(), Value::String(v.to_owned()));
            }
            if let Some(n) = name_override.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                obj.insert("name".into(), Value::String(n.to_owned()));
            }
            if let Some(d) = desc_override.as_deref() {
                obj.insert("description".into(), Value::String(d.trim().to_owned()));
            }
            obj.remove("signature");
        }
        let check = Manifest::from_value(raw_manifest.clone())?;
        if let Some(problem) = check.problem() {
            return Err(problem.to_owned());
        }
        manifest::check_id(&check.id)?;
        if !is_valid_catalog_version(check.version.trim()) {
            return Err(format!("invalid_request: invalid plugin version {:?}", check.version));
        }

        let mut files = BTreeMap::new();
        for rel in inspected.files.keys() {
            if !package::plain_path(rel) || rel == MANIFEST_FILE {
                continue;
            }
            let path = cielon_plugin_guard::path::join(&folder, rel)?;
            let bytes = std::fs::read(path).map_err(|_| format!("Couldn't read {rel}"))?;
            files.insert(rel.clone(), bytes);
        }
        if !files.contains_key(&check.entry) {
            return Err(format!("Plugin entry file {} is missing", check.entry));
        }
        let hashes = package::hashes(&files);
        let signed_manifest = key.sign_manifest(&raw_manifest, &hashes);
        let raw_bytes = package::pack(PLUGIN_FORMAT, &signed_manifest, &files)?;
        if raw_bytes.len() as u64 > MAX_PACKAGE_BYTES {
            return Err(install::WORDS.too_big.into());
        }
        let name = if check.name.trim().is_empty() {
            publish_id.clone()
        } else {
            check.name.trim().to_owned()
        };
        Ok(BuiltArtifact {
            id: publish_id,
            version: check.version.trim().to_owned(),
            name,
            description: check.description.trim().to_owned(),
            raw_bytes,
        })
    })
    .await
    .map_err(|_| "failed packing plugin".to_owned())?
}

fn build_theme_artifact(
    data_dir: &Path,
    local_id: &str,
    publish_id: &str,
    params: &PublishCatalogParams,
    key: &SigningKey,
) -> Result<BuiltArtifact, String> {
    let version = params
        .version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_PUBLISH_VERSION)
        .to_owned();
    if !is_valid_catalog_version(&version) {
        return Err(format!("invalid_request: invalid theme version {version:?}"));
    }

    let mut manifest = serde_json::Map::new();
    manifest.insert("id".into(), Value::String(publish_id.to_owned()));
    manifest.insert("version".into(), Value::String(version.clone()));

    let loaded = if params.light.is_none() && params.dark.is_none() && params.vscode.is_none() {
        Some(cielon_theme::catalog::get(data_dir, local_id).map_err(|e| e.to_string())?)
    } else {
        None
    };

    let resolved_name = params
        .name
        .as_deref()
        .or_else(|| loaded.as_ref().and_then(|v| v["name"].as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(publish_id)
        .to_owned();
    let description = params.description.as_deref().map(str::trim).unwrap_or("").to_owned();
    manifest.insert("name".into(), Value::String(resolved_name.clone()));
    manifest.insert("description".into(), Value::String(description.clone()));

    if let Some(vscode) = &params.vscode
        && !vscode.is_null()
    {
        manifest.insert("vscode".into(), vscode.clone());
    } else {
        let light = params
            .light
            .as_ref()
            .filter(|v| !v.is_null())
            .or_else(|| loaded.as_ref().and_then(|v| v.get("light")).filter(|v| !v.is_null()));
        let dark = params
            .dark
            .as_ref()
            .filter(|v| !v.is_null())
            .or_else(|| loaded.as_ref().and_then(|v| v.get("dark")).filter(|v| !v.is_null()));
        if let Some(p) = light {
            manifest.insert("light".into(), p.clone());
        }
        if let Some(p) = dark {
            manifest.insert("dark".into(), p.clone());
        }
    }

    let manifest_val = Value::Object(manifest);
    validate_theme_manifest(&manifest_val)?;
    let empty_files = BTreeMap::new();
    let signed = key.sign_manifest_for(THEME_PAYLOAD_PREFIX, &manifest_val, &BTreeMap::new());
    let raw_bytes = package::pack(THEME_FORMAT, &signed, &empty_files)?;

    Ok(BuiltArtifact {
        id: publish_id.to_owned(),
        version,
        name: resolved_name,
        description,
        raw_bytes,
    })
}

fn build_mcp_artifact(
    mcp_servers: Option<&McpServers>,
    local_id: &str,
    publish_id: &str,
    params: &PublishCatalogParams,
    key: &SigningKey,
) -> Result<BuiltArtifact, String> {
    let version = params
        .version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_PUBLISH_VERSION)
        .to_owned();
    if !is_valid_catalog_version(&version) {
        return Err(format!("invalid_request: invalid MCP version {version:?}"));
    }

    let has_inline =
        params.preset.is_some() || params.url.is_some() || params.command.is_some();

    let (name, preset, transport, url, command, args, env, auth_kind, oauth_client_id, oauth_scopes) =
        if has_inline {
            let transport = params.transport.unwrap_or_else(|| {
                if params.command.as_deref().is_some_and(|c| !c.trim().is_empty()) {
                    McpTransport::Stdio
                } else {
                    McpTransport::Http
                }
            });
            let preset = params.preset.clone();
            let preset_def = preset
                .as_deref()
                .and_then(|p| mcp_servers.and_then(|m| m.presets().iter().find(|d| d.id == p).cloned()));
            let name = params
                .name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| preset_def.as_ref().map(|d| d.name.clone()))
                .unwrap_or_else(|| publish_id.to_owned());
            let url = params
                .url
                .clone()
                .or_else(|| preset_def.as_ref().map(|d| d.url.clone()));
            let auth_kind = params
                .auth_kind
                .or_else(|| preset_def.as_ref().map(|d| d.auth_kind))
                .unwrap_or(match transport {
                    McpTransport::Stdio => McpAuthKind::None,
                    McpTransport::Http | McpTransport::Sse => McpAuthKind::OAuth,
                });
            (
                name,
                preset,
                transport,
                url,
                params.command.clone(),
                params.args.clone().unwrap_or_default(),
                params.env.clone().unwrap_or_default(),
                auth_kind,
                params.oauth_client_id.clone(),
                params.oauth_scopes.clone().unwrap_or_default(),
            )
        } else if let Some(mcp) = mcp_servers {
            if let Some(local) = mcp.local_server(local_id) {
                // Never include bearer_token, headers, oauth tokens, or client secrets in catalog artifacts.
                (
                    params
                        .name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&local.name)
                        .to_owned(),
                    local.preset,
                    local.transport,
                    local.url,
                    local.command,
                    local.args,
                    local.env,
                    local.auth_kind,
                    local.oauth_client_id,
                    local.oauth_scopes,
                )
            } else if let Some(vault) = mcp.vault_connection(local_id) {
                let transport = match vault.transport.as_str() {
                    "sse" => McpTransport::Sse,
                    "stdio" => McpTransport::Stdio,
                    _ => McpTransport::Http,
                };
                let auth_kind = match vault.auth_kind.as_str() {
                    "none" => McpAuthKind::None,
                    "bearer" => McpAuthKind::Bearer,
                    "headers" => McpAuthKind::Headers,
                    _ => McpAuthKind::OAuth,
                };
                (
                    params
                        .name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&vault.name)
                        .to_owned(),
                    vault.preset,
                    transport,
                    (!vault.url.trim().is_empty()).then_some(vault.url),
                    None,
                    Vec::new(),
                    BTreeMap::new(),
                    auth_kind,
                    None,
                    vault.scopes,
                )
            } else if let Some(preset_def) = mcp.presets().iter().find(|p| p.id == local_id).cloned() {
                (
                    params
                        .name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&preset_def.name)
                        .to_owned(),
                    Some(preset_def.id),
                    preset_def.transport,
                    Some(preset_def.url),
                    None,
                    Vec::new(),
                    BTreeMap::new(),
                    preset_def.auth_kind,
                    None,
                    Vec::new(),
                )
            } else {
                return Err(format!("not_found: no local/vault MCP server or preset {local_id:?}"));
            }
        } else {
            return Err("MCP server manager is unavailable".into());
        };

    let description = params.description.as_deref().map(str::trim).unwrap_or("").to_owned();
    let mut manifest = serde_json::Map::new();
    manifest.insert("id".into(), Value::String(publish_id.to_owned()));
    manifest.insert("version".into(), Value::String(version.clone()));
    manifest.insert("name".into(), Value::String(name.clone()));
    manifest.insert("description".into(), Value::String(description.clone()));
    manifest.insert("transport".into(), serde_json::to_value(transport).map_err(|e| e.to_string())?);
    manifest.insert("authKind".into(), serde_json::to_value(auth_kind).map_err(|e| e.to_string())?);
    if let Some(p) = preset {
        manifest.insert("preset".into(), Value::String(p));
    }
    if let Some(u) = url {
        manifest.insert("url".into(), Value::String(u));
    }
    if let Some(c) = command {
        manifest.insert("command".into(), Value::String(c));
    }
    if !args.is_empty() {
        manifest.insert("args".into(), json!(args));
    }
    if !env.is_empty() {
        manifest.insert("env".into(), json!(env));
    }
    if let Some(cid) = oauth_client_id {
        manifest.insert("oauthClientId".into(), Value::String(cid));
    }
    if !oauth_scopes.is_empty() {
        manifest.insert("oauthScopes".into(), json!(oauth_scopes));
    }

    let manifest_val = Value::Object(manifest);
    parse_mcp_manifest(&manifest_val, publish_id)?;
    let empty_files = BTreeMap::new();
    let signed = key.sign_manifest_for(MCP_PAYLOAD_PREFIX, &manifest_val, &BTreeMap::new());
    let raw_bytes = package::pack(MCP_FORMAT, &signed, &empty_files)?;

    Ok(BuiltArtifact {
        id: publish_id.to_owned(),
        version,
        name,
        description,
        raw_bytes,
    })
}

fn org_catalog_source(version: &str) -> Source {
    Source {
        kind: ORG_CATALOG_SOURCE_KIND.into(),
        url: None,
        path: None,
        git_ref: None,
        commit: None,
        version: version.to_owned(),
        installed_at: crate::now_ms() / 1000,
    }
}

fn mcp_change_from_manifest(
    manifest: &Value,
    catalog_id: &str,
    presets: &[cielon_proto::McpPreset],
) -> Result<(String, McpChange), String> {
    let spec = parse_mcp_manifest(manifest, catalog_id)?;
    let change = if let Some(preset_id) = spec.preset.as_deref()
        && presets.iter().any(|p| p.id == preset_id)
    {
        McpChange::Add {
            preset: Some(preset_id.to_owned()),
            name: Some(spec.name.clone()),
            url: None,
            auth_kind: None,
            command: None,
            args: Vec::new(),
            account_label: None,
        }
    } else if spec.transport == McpTransport::Stdio {
        McpChange::Add {
            preset: None,
            name: Some(spec.name.clone()),
            url: None,
            auth_kind: None,
            command: spec.command,
            args: spec.args,
            account_label: None,
        }
    } else {
        McpChange::Add {
            preset: None,
            name: Some(spec.name.clone()),
            url: spec.url,
            auth_kind: Some(spec.auth_kind),
            command: None,
            args: Vec::new(),
            account_label: None,
        }
    };
    Ok((spec.name, change))
}

fn mcp_upsert_from_manifest(
    manifest: &Value,
    catalog_id: &str,
    presets: &[cielon_proto::McpPreset],
) -> Result<UpsertMcpServerRequest, String> {
    let spec = parse_mcp_manifest(manifest, catalog_id)?;
    let url = if spec.url.is_some() {
        spec.url
    } else if let Some(preset_id) = spec.preset.as_deref() {
        presets
            .iter()
            .find(|p| p.id == preset_id)
            .map(|p| p.url.clone())
    } else {
        None
    };
    Ok(UpsertMcpServerRequest {
        id: Some(catalog_id.to_owned()),
        name: spec.name,
        preset: spec.preset,
        transport: spec.transport,
        url,
        command: spec.command,
        args: spec.args,
        env: spec.env,
        auth_kind: spec.auth_kind,
        bearer_token: None,
        headers: BTreeMap::new(),
        enabled: Some(true),
        local_only: true,
        oauth_client_id: spec.oauth_client_id,
        oauth_client_secret: None,
        oauth_scopes: spec.oauth_scopes,
        account_label: None,
    })
}

fn install_theme_from_manifest(
    data_dir: &Path,
    manifest: &Value,
    catalog_id: &str,
) -> Result<String, String> {
    let name = manifest["name"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(catalog_id)
        .to_owned();
    let target_slug = format!("custom-{}", cielon_theme::catalog::slug(&name));
    let theme_root = manifest
        .get("theme")
        .filter(|v| v.is_object())
        .or_else(|| manifest.get("palette").filter(|v| v.is_object()))
        .unwrap_or(manifest);

    if let Some(vscode) = theme_root
        .get("vscode")
        .or_else(|| manifest.get("vscode"))
        .filter(|v| !v.is_null())
    {
        // Validate in an isolated staging dir before modifying user's existing custom theme.
        let stage = tempfile::Builder::new()
            .prefix("cielon-org-theme-check-")
            .tempdir_in(data_dir)
            .or_else(|_| tempfile::tempdir())
            .map_err(|e| format!("failed creating theme validation dir: {e}"))?;
        cielon_theme::catalog::create_from_vscode(stage.path(), Some(&name), vscode)
            .map_err(|e| e.to_string())?;
        let library = cielon_theme::CustomThemeLibrary::load(data_dir).map_err(|e| e.to_string())?;
        if library.entry(&target_slug).is_some() {
            cielon_theme::catalog::remove(data_dir, &target_slug).map_err(|e| e.to_string())?;
        }
        let saved = cielon_theme::catalog::create_from_vscode(data_dir, Some(&name), vscode)
            .map_err(|e| e.to_string())?;
        return Ok(saved.id);
    }

    let light = theme_root.get("light").filter(|v| !v.is_null());
    let dark = theme_root.get("dark").filter(|v| !v.is_null());
    if light.is_none() && dark.is_none() {
        return Err("theme artifact contains neither palettes nor vscode definition".into());
    }

    let library = cielon_theme::CustomThemeLibrary::load(data_dir).map_err(|e| e.to_string())?;
    let saved = if library.entry(&target_slug).is_some() {
        cielon_theme::catalog::update(
            data_dir,
            &target_slug,
            Some(&name),
            Some(light.unwrap_or(&Value::Null)),
            Some(dark.unwrap_or(&Value::Null)),
        )
        .map_err(|e| e.to_string())?
    } else {
        cielon_theme::catalog::create(data_dir, &name, light, dark).map_err(|e| e.to_string())?
    };
    Ok(saved.id)
}

async fn resolve_target_catalog_item(
    org_sync: &OrgSync,
    org_id: &str,
    kind: OrgCatalogKind,
    id: &str,
    version: Option<&str>,
) -> Result<OrgCatalogItem, EngineError> {
    let items = list_catalog(
        org_sync,
        ListCatalogParams {
            org_id: Some(org_id.to_owned()),
            kind: Some(kind),
            auto_load_cloud: None,
        },
    )
    .await?;
    let wanted_ver = version.map(str::trim).filter(|v| !v.is_empty());
    let matched = items
        .into_iter()
        .filter(|item| item.kind == kind && item.id == id)
        .find(|item| wanted_ver.is_none_or(|v| item.version == v))
        .ok_or_else(|| {
            EngineError::Other(format!(
                "not_found: org catalog item {kind}:{id} was not found"
            ))
        })?;
    Ok(matched)
}

pub async fn install_on_personal_device(
    org_sync: &OrgSync,
    plugins: &Plugins,
    mcp_servers: Option<&McpServers>,
    params: CatalogItemTargetParams,
) -> Result<OrgCatalogInstallResult, EngineError> {
    let org_id = resolve_org_id(org_sync, params.org_id.as_deref())?;
    let id = checked_catalog_segment("id", &params.id, is_valid_catalog_id)?;
    let keys = list_signing_keys(org_sync, Some(&org_id)).await?;
    let item = resolve_target_catalog_item(
        org_sync,
        &org_id,
        params.kind,
        &id,
        params.version.as_deref(),
    )
    .await?;
    let raw = download_catalog_artifact(org_sync, &org_id, item.kind, &item.id, &item.version).await?;
    let verified = verify_catalog_artifact(
        item.kind,
        &item.id,
        &item.version,
        &item.sha256,
        &raw,
        &keys,
    )
    .map_err(EngineError::PermissionDenied)?;

    match verified.kind {
        OrgCatalogKind::Plugin => {
            let pkg = verified
                .plugin_package
                .ok_or_else(|| EngineError::Other("missing parsed plugin package".into()))?;
            let source = org_catalog_source(&verified.version);
            let installed = plugins
                .install_org_catalog_plugin(pkg, source, false)
                .await
                .map_err(|e| EngineError::Other(e.to_string()))?;
            let pending_consent = installed.status == crate::plugins::status::Status::Pending;
            Ok(OrgCatalogInstallResult {
                kind: OrgCatalogKind::Plugin,
                id: verified.id,
                version: verified.version,
                requires_consent: pending_consent,
                status: if pending_consent { "pending" } else { "installed" }.into(),
                org_verified: true,
                pending: None,
                request_id: None,
                theme_id: None,
            })
        }
        OrgCatalogKind::Template => {
            let pkg = verified
                .template_package
                .ok_or_else(|| EngineError::Other("missing parsed template package".into()))?;
            let templates_dir = plugins.data_dir().join(TEMPLATES_DIR);
            let source = org_catalog_source(&verified.version);
            let pending_id = tokio::task::spawn_blocking(move || {
                template_packages::stage(&templates_dir, &pkg, "Org catalog", &source)
            })
            .await
            .map_err(|_| EngineError::Other("failed staging org template".into()))?
            .map_err(EngineError::Other)?;
            Ok(OrgCatalogInstallResult {
                kind: OrgCatalogKind::Template,
                id: verified.id,
                version: verified.version,
                requires_consent: true,
                status: "pending".into(),
                org_verified: true,
                pending: Some(pending_id),
                request_id: None,
                theme_id: None,
            })
        }
        OrgCatalogKind::Mcp => {
            let mcp = mcp_servers
                .ok_or_else(|| EngineError::Other("MCP server manager is unavailable".into()))?;
            let (name, change) =
                mcp_change_from_manifest(&verified.manifest, &verified.id, mcp.presets())
                    .map_err(EngineError::Other)?;
            let req = mcp
                .stage_org_catalog_request(RequestMcpChangeParams {
                    change,
                    reason: Some(format!(
                        "Install organization MCP server \"{name}\" (signed by {})",
                        verified.org_key.label
                    )),
                    chat_id: None,
                })
                .await
                .map_err(EngineError::Other)?;
            Ok(OrgCatalogInstallResult {
                kind: OrgCatalogKind::Mcp,
                id: verified.id,
                version: verified.version,
                requires_consent: true,
                status: "pending".into(),
                org_verified: true,
                pending: None,
                request_id: Some(req.id),
                theme_id: None,
            })
        }
        OrgCatalogKind::Theme => {
            let data_dir = plugins.data_dir().to_path_buf();
            let manifest = verified.manifest.clone();
            let id_clone = verified.id.clone();
            let theme_id = tokio::task::spawn_blocking(move || {
                install_theme_from_manifest(&data_dir, &manifest, &id_clone)
            })
            .await
            .map_err(|_| EngineError::Other("failed installing org theme".into()))?
            .map_err(EngineError::Other)?;
            plugins.notify_themes_changed();
            Ok(OrgCatalogInstallResult {
                kind: OrgCatalogKind::Theme,
                id: verified.id,
                version: verified.version,
                requires_consent: false,
                status: "installed".into(),
                org_verified: true,
                pending: None,
                request_id: None,
                theme_id: Some(theme_id),
            })
        }
    }
}

pub async fn provision_org_cloud_catalog(
    org_sync: &OrgSync,
    plugins: &Plugins,
    mcp_servers: Option<&McpServers>,
    device_id: &str,
) -> Result<Vec<OrgCatalogInstallResult>, EngineError> {
    if !is_org_cloud_device(device_id) {
        return Err(EngineError::PermissionDenied(
            "org_cloud_device_required: org cloud catalog auto-provisioning is restricted to org-cloud runners".into(),
        ));
    }
    let org_id = resolve_org_id(org_sync, None)?;
    let keys = list_signing_keys(org_sync, Some(&org_id)).await?;
    let items = list_catalog(
        org_sync,
        ListCatalogParams {
            org_id: Some(org_id.clone()),
            kind: None,
            auto_load_cloud: Some(true),
        },
    )
    .await?;

    let mut installed = Vec::new();
    for item in items.into_iter().filter(|i| i.auto_load_cloud) {
        let raw = match download_catalog_artifact(
            org_sync,
            &org_id,
            item.kind,
            &item.id,
            &item.version,
        )
        .await
        {
            Ok(bytes) => bytes,
            Err(error) => {
                tracing::warn!(
                    org_id = %org_id,
                    kind = %item.kind,
                    id = %item.id,
                    version = %item.version,
                    %error,
                    "org-catalog: skipping cloud catalog download failure"
                );
                continue;
            }
        };
        let verified = match verify_catalog_artifact(
            item.kind,
            &item.id,
            &item.version,
            &item.sha256,
            &raw,
            &keys,
        ) {
            Ok(v) => v,
            Err(reason) => {
                tracing::warn!(
                    org_id = %org_id,
                    kind = %item.kind,
                    id = %item.id,
                    version = %item.version,
                    %reason,
                    "org-catalog: skipping unverified cloud catalog artifact"
                );
                continue;
            }
        };

        match verified.kind {
            OrgCatalogKind::Plugin => {
                let Some(pkg) = verified.plugin_package else { continue };
                let source = org_catalog_source(&verified.version);
                if let Err(error) = plugins.install_org_catalog_plugin(pkg, source, true).await {
                    tracing::warn!(id = %verified.id, %error, "org-catalog: failed provisioning cloud plugin");
                    continue;
                }
                installed.push(OrgCatalogInstallResult {
                    kind: OrgCatalogKind::Plugin,
                    id: verified.id,
                    version: verified.version,
                    requires_consent: false,
                    status: "installed".into(),
                    org_verified: true,
                    pending: None,
                    request_id: None,
                    theme_id: None,
                });
            }
            OrgCatalogKind::Mcp => {
                let Some(mcp) = mcp_servers else {
                    tracing::warn!(id = %verified.id, "org-catalog: MCP manager unavailable for cloud provisioning");
                    continue;
                };
                let req = match mcp_upsert_from_manifest(&verified.manifest, &verified.id, mcp.presets()) {
                    Ok(req) => req,
                    Err(error) => {
                        tracing::warn!(id = %verified.id, %error, "org-catalog: invalid cloud MCP manifest");
                        continue;
                    }
                };
                if let Err(error) = mcp.upsert_server(req).await {
                    tracing::warn!(id = %verified.id, %error, "org-catalog: failed provisioning cloud MCP");
                    continue;
                }
                installed.push(OrgCatalogInstallResult {
                    kind: OrgCatalogKind::Mcp,
                    id: verified.id,
                    version: verified.version,
                    requires_consent: false,
                    status: "installed".into(),
                    org_verified: true,
                    pending: None,
                    request_id: None,
                    theme_id: None,
                });
            }
            OrgCatalogKind::Theme => {
                let data_dir = plugins.data_dir().to_path_buf();
                let manifest = verified.manifest.clone();
                let id_clone = verified.id.clone();
                let theme_res = tokio::task::spawn_blocking(move || {
                    install_theme_from_manifest(&data_dir, &manifest, &id_clone)
                })
                .await;
                match theme_res {
                    Ok(Ok(theme_id)) => {
                        plugins.notify_themes_changed();
                        installed.push(OrgCatalogInstallResult {
                            kind: OrgCatalogKind::Theme,
                            id: verified.id,
                            version: verified.version,
                            requires_consent: false,
                            status: "installed".into(),
                            org_verified: true,
                            pending: None,
                            request_id: None,
                            theme_id: Some(theme_id),
                        });
                    }
                    Ok(Err(error)) => {
                        tracing::warn!(id = %verified.id, %error, "org-catalog: failed provisioning cloud theme");
                    }
                    Err(_) => {
                        tracing::warn!(id = %verified.id, "org-catalog: theme task panicked during cloud provisioning");
                    }
                }
            }
            OrgCatalogKind::Template => {
                tracing::debug!(id = %verified.id, "org-catalog: template auto_load_cloud ignored in sandbox");
            }
        }
    }
    Ok(installed)
}

pub fn handles(method: &str) -> bool {
    matches!(
        method,
        methods::ORG_SIGNING_KEYS_LIST
            | methods::ORG_SIGNING_KEY_ADD
            | methods::ORG_SIGNING_KEY_REVOKE
            | methods::ORG_CATALOG_LIST
            | methods::ORG_CATALOG_PUBLISH
            | methods::ORG_CATALOG_UPDATE
            | methods::ORG_CATALOG_DELETE
            | methods::ORG_CATALOG_INSTALL
    )
}

fn map_engine_error(err: EngineError) -> RpcError {
    match err {
        EngineError::PermissionDenied(reason) => RpcError::PermissionDenied(reason),
        other => RpcError::Failed(other.to_string()),
    }
}

pub async fn dispatch(
    org_sync: &OrgSync,
    plugins: Option<&Plugins>,
    mcp_servers: Option<&McpServers>,
    data_dir: &Path,
    method: &str,
    params: Value,
) -> Result<RpcReply, RpcError> {
    if matches!(cielon_rpc::caller(), cielon_rpc::Caller::Peer { .. }) {
        return Err(RpcError::PermissionDenied(
            "org catalog and signing key RPCs are not permitted for peers".into(),
        ));
    }

    match method {
        methods::ORG_SIGNING_KEYS_LIST => {
            let p: OrgIdParams = if params.is_null() {
                OrgIdParams::default()
            } else {
                parse_params(params)?
            };
            let keys = list_signing_keys(org_sync, p.org_id.as_deref())
                .await
                .map_err(map_engine_error)?;
            RpcReply::value(&json!({ "keys": keys }))
        }
        methods::ORG_SIGNING_KEY_ADD => {
            let p: AddSigningKeyParams = if params.is_null() {
                AddSigningKeyParams::default()
            } else {
                parse_params(params)?
            };
            let key = add_signing_key(org_sync, data_dir, p)
                .await
                .map_err(map_engine_error)?;
            RpcReply::value(&json!({ "key": key }))
        }
        methods::ORG_SIGNING_KEY_REVOKE => {
            let p: RevokeSigningKeyParams = parse_params(params)?;
            let key = revoke_signing_key(org_sync, plugins, p)
                .await
                .map_err(map_engine_error)?;
            RpcReply::value(&json!({ "revoked": true, "key": key }))
        }
        methods::ORG_CATALOG_LIST => {
            let p: ListCatalogParams = if params.is_null() {
                ListCatalogParams::default()
            } else {
                parse_params(params)?
            };
            let items = list_catalog(org_sync, p).await.map_err(map_engine_error)?;
            RpcReply::value(&json!({ "items": items }))
        }
        methods::ORG_CATALOG_PUBLISH => {
            let p: PublishCatalogParams = parse_params(params)?;
            let plugins = plugins
                .ok_or_else(|| RpcError::Failed("Plugins aren't running".into()))?;
            let item = publish_catalog_item(org_sync, plugins, mcp_servers, p)
                .await
                .map_err(map_engine_error)?;
            RpcReply::value(&json!({ "item": item }))
        }
        methods::ORG_CATALOG_UPDATE => {
            let p: UpdateCatalogParams = parse_params(params)?;
            let item = update_catalog_item(org_sync, p)
                .await
                .map_err(map_engine_error)?;
            RpcReply::value(&json!({ "item": item }))
        }
        methods::ORG_CATALOG_DELETE => {
            let p: CatalogItemTargetParams = parse_params(params)?;
            let out = delete_catalog_item(org_sync, p)
                .await
                .map_err(map_engine_error)?;
            RpcReply::value(&out)
        }
        methods::ORG_CATALOG_INSTALL => {
            let p: CatalogItemTargetParams = parse_params(params)?;
            let plugins = plugins
                .ok_or_else(|| RpcError::Failed("Plugins aren't running".into()))?;
            let result = install_on_personal_device(org_sync, plugins, mcp_servers, p)
                .await
                .map_err(map_engine_error)?;
            RpcReply::value(&result)
        }
        _ => Err(RpcError::UnknownMethod(method.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::signing::{SigCheck, TEMPLATE_PAYLOAD_PREFIX};
    use crate::plugins::template_packages::FORMAT as TEMPLATE_FORMAT;
    use std::sync::{Arc, Mutex};
    use bytes::Bytes;
    use http_body_util::{BodyExt, Full};
    use hyper::body::Incoming;
    use hyper::server::conn::http1;
    use hyper::service::service_fn;
    use hyper::{Request, Response, StatusCode};
    use tokio::net::TcpListener;
    use cielon_proto::McpRequestStatus;

    struct TokioIo(tokio::net::TcpStream);

    impl hyper::rt::Read for TokioIo {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            mut buf: hyper::rt::ReadBufCursor<'_>,
        ) -> std::task::Poll<Result<(), std::io::Error>> {
            let n = unsafe {
                let mut tbuf = tokio::io::ReadBuf::uninit(buf.as_mut());
                match tokio::io::AsyncRead::poll_read(std::pin::Pin::new(&mut self.0), cx, &mut tbuf)
                {
                    std::task::Poll::Ready(Ok(())) => tbuf.filled().len(),
                    std::task::Poll::Ready(Err(e)) => return std::task::Poll::Ready(Err(e)),
                    std::task::Poll::Pending => return std::task::Poll::Pending,
                }
            };
            unsafe {
                buf.advance(n);
            }
            std::task::Poll::Ready(Ok(()))
        }
    }

    impl hyper::rt::Write for TokioIo {
        fn poll_write(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<Result<usize, std::io::Error>> {
            tokio::io::AsyncWrite::poll_write(std::pin::Pin::new(&mut self.0), cx, buf)
        }
        fn poll_flush(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Result<(), std::io::Error>> {
            tokio::io::AsyncWrite::poll_flush(std::pin::Pin::new(&mut self.0), cx)
        }
        fn poll_shutdown(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Result<(), std::io::Error>> {
            tokio::io::AsyncWrite::poll_shutdown(std::pin::Pin::new(&mut self.0), cx)
        }
    }

    use crate::auth::{Auth, AuthConfig};
    use crate::plugins::status::Author;
    use crate::profile::EngineProfile;

    async fn list_plugins_json(plugins: &Plugins) -> Vec<Value> {
        match plugins.dispatch(methods::LIST_PLUGINS, json!({})).await.unwrap() {
            RpcReply::Value(v) => v["plugins"].as_array().cloned().unwrap_or_default(),
            RpcReply::Stream(_) => panic!("unexpected stream"),
        }
    }

    async fn approve_plugin(plugins: &Plugins, id: &str) -> Value {
        plugins.rescan().await;
        let listed = list_plugins_json(plugins).await;
        let hash = listed
            .iter()
            .find(|p| p["id"] == id)
            .and_then(|p| p["hash"].as_str())
            .unwrap()
            .to_owned();
        let review = match plugins
            .dispatch(methods::REVIEW_PLUGIN, json!({ "id": id, "hash": hash }))
            .await
            .unwrap()
        {
            RpcReply::Value(v) => v["review"].clone(),
            RpcReply::Stream(_) => panic!("unexpected stream"),
        };
        match plugins
            .dispatch(
                methods::DECIDE_PLUGIN,
                json!({ "id": id, "allow": true, "hash": hash, "review": review }),
            )
            .await
            .unwrap()
        {
            RpcReply::Value(v) => v,
            RpcReply::Stream(_) => panic!("unexpected stream"),
        }
    }

    fn make_org_key(signing_key: &SigningKey, label: &str, revoked_at: Option<i64>) -> OrgSigningKey {
        let k = signing_key.public();
        let fp = signing::sha256_hex(k.as_bytes());
        OrgSigningKey {
            key: k,
            fingerprint: fp[..16].to_owned(),
            label: label.to_owned(),
            added_by: "user-admin".into(),
            created_at: 1_700_000_000,
            revoked_at,
            revoked_by: revoked_at.map(|_| "user-admin".into()),
        }
    }

    fn sign_plugin_bytes(key: &SigningKey, id: &str, version: &str) -> (Vec<u8>, String) {
        let mut files = BTreeMap::new();
        files.insert("main.luau".into(), b"return { name = 'org' }\n".to_vec());
        let hashes = package::hashes(&files);
        let base = json!({
            "id": id,
            "name": "Org Plugin",
            "version": version,
            "entry": "main.luau",
            "description": "Org catalog plugin",
            "permissions": ["files.read"],
        });
        let signed = key.sign_manifest(&base, &hashes);
        let raw = package::pack(PLUGIN_FORMAT, &signed, &files).unwrap();
        let sha = signing::sha256_hex(&raw);
        (raw, sha)
    }

    fn sign_template_bytes(key: &SigningKey, id: &str, version: &str) -> (Vec<u8>, String) {
        let mut files = BTreeMap::new();
        files.insert("screens/home.luau".into(), b"return {}\n".to_vec());
        let hashes = package::hashes(&files);
        let base = json!({
            "id": id,
            "name": "Org Template",
            "version": version,
            "description": "Org layout",
        });
        let signed = key.sign_manifest_for(TEMPLATE_PAYLOAD_PREFIX, &base, &hashes);
        let raw = package::pack(TEMPLATE_FORMAT, &signed, &files).unwrap();
        let sha = signing::sha256_hex(&raw);
        (raw, sha)
    }

    fn sample_palette(bg: &str) -> Value {
        json!({
            "background": bg,
            "raised": "#181a20",
            "text": "#f5f7fa",
            "muted": "#b0b7c3",
            "faint": "#7b8494",
            "accent": "#4f8cff",
            "danger": "#ef4444",
            "warning": "#f59e0b",
            "success": "#10b981",
            "syntax": [
                "#7dd3fc", "#f472b6", "#fbbf24", "#34d399",
                "#a78bfa", "#fb7185", "#60a5fa", "#c084fc",
                "#f87171", "#2dd4bf", "#e5e7eb", "#94a3b8"
            ]
        })
    }

    fn sign_theme_bytes(key: &SigningKey, id: &str, version: &str, bg: &str) -> (Vec<u8>, String) {
        let base = json!({
            "id": id,
            "name": "Org Dark Theme",
            "version": version,
            "description": "Org color theme",
            "dark": sample_palette(bg),
        });
        let empty = BTreeMap::new();
        let signed = key.sign_manifest_for(THEME_PAYLOAD_PREFIX, &base, &BTreeMap::new());
        let raw = package::pack(THEME_FORMAT, &signed, &empty).unwrap();
        let sha = signing::sha256_hex(&raw);
        (raw, sha)
    }

    fn sign_mcp_bytes(key: &SigningKey, id: &str, version: &str, url: &str) -> (Vec<u8>, String) {
        let base = json!({
            "id": id,
            "name": "Org Docs MCP",
            "version": version,
            "description": "Org MCP",
            "transport": "http",
            "url": url,
            "authKind": "none",
        });
        let empty = BTreeMap::new();
        let signed = key.sign_manifest_for(MCP_PAYLOAD_PREFIX, &base, &BTreeMap::new());
        let raw = package::pack(MCP_FORMAT, &signed, &empty).unwrap();
        let sha = signing::sha256_hex(&raw);
        (raw, sha)
    }

    #[derive(Clone, Default)]
    struct MockEdgeState {
        keys: Vec<OrgSigningKey>,
        items: Vec<OrgCatalogItem>,
        artifacts: BTreeMap<(String, String, String), Vec<u8>>,
        require_step_up: bool,
        last_step_up: Option<String>,
        add_calls: usize,
    }

    async fn spawn_mock_edge(
        state: Arc<Mutex<MockEdgeState>>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let state = state.clone();
                tokio::spawn(async move {
                    let io = TokioIo(stream);
                    let _ = http1::Builder::new()
                        .serve_connection(
                            io,
                            service_fn(move |req: Request<Incoming>| {
                                let state = state.clone();
                                async move {
                                    let method = req.method().clone();
                                    let path = req.uri().path().to_owned();
                                    let query = req.uri().query().unwrap_or("").to_owned();
                                    let body_bytes = req
                                        .into_body()
                                        .collect()
                                        .await
                                        .map(|c| c.to_bytes())
                                        .unwrap_or_default();

                                    if method == Method::GET && path == "/org/org-1/signing-keys" {
                                        let keys = state.lock().unwrap().keys.clone();
                                        let payload = serde_json::to_vec(&json!({ "keys": keys })).unwrap();
                                        return Ok::<_, hyper::Error>(Response::new(Full::new(Bytes::from(payload))));
                                    }

                                    if method == Method::POST && path == "/org/org-1/signing-keys" {
                                        let body: Value = serde_json::from_slice(&body_bytes).unwrap();
                                        let mut guard = state.lock().unwrap();
                                        guard.add_calls += 1;
                                        let step_up = body["stepUp"].as_str().map(str::to_owned);
                                        guard.last_step_up = step_up.clone();
                                        if guard.require_step_up && step_up.is_none() {
                                            return Ok(Response::builder()
                                                .status(StatusCode::FORBIDDEN)
                                                .header("content-type", "application/json")
                                                .body(Full::new(Bytes::from(
                                                    r#"{"error":"step_up_required"}"#,
                                                )))
                                                .unwrap());
                                        }
                                        let k = body["key"].as_str().unwrap().to_owned();
                                        let added = OrgSigningKey {
                                            fingerprint: signing::sha256_hex(k.as_bytes())[..16].to_owned(),
                                            key: k,
                                            label: body["label"].as_str().unwrap_or("Key").to_owned(),
                                            added_by: "user-admin".into(),
                                            created_at: 1_700_000_100,
                                            revoked_at: None,
                                            revoked_by: None,
                                        };
                                        guard.keys.retain(|e| e.key != added.key);
                                        guard.keys.push(added.clone());
                                        let payload = serde_json::to_vec(&json!({ "key": added })).unwrap();
                                        return Ok(Response::builder()
                                            .status(StatusCode::CREATED)
                                            .body(Full::new(Bytes::from(payload)))
                                            .unwrap());
                                    }

                                    if method == Method::DELETE && path.starts_with("/org/org-1/signing-keys/") {
                                        let key_str = path.trim_start_matches("/org/org-1/signing-keys/");
                                        let mut guard = state.lock().unwrap();
                                        let Some(found) = guard.keys.iter_mut().find(|k| k.key == key_str) else {
                                            return Ok(Response::builder()
                                                .status(StatusCode::NOT_FOUND)
                                                .body(Full::new(Bytes::from(r#"{"error":"not_found"}"#)))
                                                .unwrap());
                                        };
                                        found.revoked_at = Some(1_700_000_500);
                                        found.revoked_by = Some("user-admin".into());
                                        let revoked = found.clone();
                                        let payload = serde_json::to_vec(&json!({ "revoked": true, "key": revoked })).unwrap();
                                        return Ok(Response::new(Full::new(Bytes::from(payload))));
                                    }

                                    if method == Method::GET && path == "/org/org-1/catalog" {
                                        let guard = state.lock().unwrap();
                                        let auto_only = query.contains("autoLoadCloud=1");
                                        let kind_filter = query.split('&').find_map(|kv| kv.strip_prefix("kind="));
                                        let items: Vec<OrgCatalogItem> = guard
                                            .items
                                            .iter()
                                            .filter(|i| !auto_only || i.auto_load_cloud)
                                            .filter(|i| kind_filter.is_none_or(|k| i.kind.as_str() == k))
                                            .cloned()
                                            .collect();
                                        let payload = serde_json::to_vec(&json!({ "items": items })).unwrap();
                                        return Ok(Response::new(Full::new(Bytes::from(payload))));
                                    }

                                    if method == Method::POST && path == "/org/org-1/catalog" {
                                        let body: Value = serde_json::from_slice(&body_bytes).unwrap();
                                        let kind_str = body["kind"].as_str().unwrap();
                                        let kind: OrgCatalogKind = serde_json::from_value(json!(kind_str)).unwrap();
                                        let id = body["id"].as_str().unwrap().to_owned();
                                        let version = body["version"].as_str().unwrap().to_owned();
                                        let raw = B64.decode(body["artifactBase64"].as_str().unwrap()).unwrap();
                                        let mut guard = state.lock().unwrap();
                                        let verified = verify_catalog_artifact(
                                            kind,
                                            &id,
                                            &version,
                                            body["sha256"].as_str().unwrap_or(""),
                                            &raw,
                                            &guard.keys,
                                        )
                                        .unwrap();
                                        let item = OrgCatalogItem {
                                            kind,
                                            id: id.clone(),
                                            version: version.clone(),
                                            name: body["name"].as_str().unwrap().to_owned(),
                                            description: body["description"].as_str().unwrap_or("").to_owned(),
                                            sha256: verified.sha256.clone(),
                                            r2_key: format!("org-1/{kind_str}/{id}/{version}"),
                                            signing_key: verified.signing_key.clone(),
                                            signer_fingerprint: verified.org_key.fingerprint.clone(),
                                            signer_label: verified.org_key.label.clone(),
                                            signer_revoked: false,
                                            org_verified: true,
                                            signature: "sig".into(),
                                            recommended: body["recommended"].as_bool().unwrap_or(false),
                                            auto_load_cloud: body["autoLoadCloud"].as_bool().unwrap_or(false),
                                            published_by: "user-admin".into(),
                                            published_at: 1_700_000_200,
                                        };
                                        guard.artifacts.insert((kind_str.into(), id, version), raw);
                                        guard.items.push(item.clone());
                                        let payload = serde_json::to_vec(&json!({ "item": item })).unwrap();
                                        return Ok(Response::builder()
                                            .status(StatusCode::CREATED)
                                            .body(Full::new(Bytes::from(payload)))
                                            .unwrap());
                                    }

                                    if method == Method::GET && path.starts_with("/org/org-1/catalog/") && path.ends_with("/artifact") {
                                        let rest = path
                                            .trim_start_matches("/org/org-1/catalog/")
                                            .trim_end_matches("/artifact");
                                        let parts: Vec<&str> = rest.split('/').collect();
                                        if parts.len() == 3 {
                                            let guard = state.lock().unwrap();
                                            if let Some(raw) = guard.artifacts.get(&(parts[0].into(), parts[1].into(), parts[2].into())) {
                                                return Ok(Response::new(Full::new(Bytes::from(raw.clone()))));
                                            }
                                        }
                                    }

                                    Ok(Response::builder()
                                        .status(StatusCode::NOT_FOUND)
                                        .body(Full::new(Bytes::from(r#"{"error":"not_found"}"#)))
                                        .unwrap())
                                }
                            }),
                        )
                        .await;
                });
            }
        });
        (format!("http://{addr}"), handle)
    }

    async fn signed_in_org_sync(
        edge_url: &str,
        data_dir: &Path,
        device_id: &str,
    ) -> (OrgSync, Auth, EngineProfile) {
        let profile = EngineProfile::synced(data_dir, "org-1", "user-admin");
        let mut cfg = AuthConfig::new(edge_url, data_dir);
        cfg.dev_user_id = "user-admin".into();
        cfg.pinned_org_id = Some("org-1".into());
        let auth = Auth::new(cfg);
        let edge = crate::EdgeConfig::new(edge_url.to_owned(), std::sync::Arc::new(auth.clone()))
            .with_device(device_id)
            .with_org(Some("org-1".into()));
        let org_sync = OrgSync::new(profile.scope(), Some(edge), device_id.to_owned());
        org_sync.attach_auth(auth.clone());
        (org_sync, auth, profile)
    }

    #[test]
    fn verify_catalog_artifact_canonical_parity_and_rejection_cases() {
        let (key, _) = SigningKey::generate().unwrap();
        let (other_key, _) = SigningKey::generate().unwrap();
        let active_org_key = make_org_key(&key, "Release key", None);
        let revoked_org_key = make_org_key(&key, "Old key", Some(1_700_000_500));

        let (plugin_raw, plugin_sha) = sign_plugin_bytes(&key, "org-plugin", "1.0.0");
        let (template_raw, template_sha) = sign_template_bytes(&key, "org-template", "1.2.0");
        let (theme_raw, theme_sha) = sign_theme_bytes(&key, "org-theme", "1.0.0", "#0b0d12");
        let (mcp_raw, mcp_sha) = sign_mcp_bytes(&key, "org-mcp", "2.0.0", "https://mcp.acme.dev/mcp");

        for (kind, id, ver, raw, sha) in [
            (OrgCatalogKind::Plugin, "org-plugin", "1.0.0", &plugin_raw, &plugin_sha),
            (OrgCatalogKind::Template, "org-template", "1.2.0", &template_raw, &template_sha),
            (OrgCatalogKind::Theme, "org-theme", "1.0.0", &theme_raw, &theme_sha),
            (OrgCatalogKind::Mcp, "org-mcp", "2.0.0", &mcp_raw, &mcp_sha),
        ] {
            let verified = verify_catalog_artifact(kind, id, ver, sha, raw, &[active_org_key.clone()])
                .expect("verified artifact");
            assert_eq!(verified.id, id);
            assert_eq!(verified.version, ver);
            assert_eq!(verified.signing_key, key.public());

            // Verify canonical JSON payload_for parity directly for theme & mcp.
            if matches!(kind, OrgCatalogKind::Theme | OrgCatalogKind::Mcp) {
                let prefix = if kind == OrgCatalogKind::Theme {
                    THEME_PAYLOAD_PREFIX
                } else {
                    MCP_PAYLOAD_PREFIX
                };
                let parsed: Value = serde_json::from_slice(raw).unwrap();
                let payload = signing::payload_for(prefix, &parsed["manifest"], &key.public(), &BTreeMap::new());
                let sig_check = signing::check_raw(prefix, &parsed["manifest"], &BTreeMap::new());
                assert_eq!(sig_check, SigCheck::Valid(key.public()));
                assert!(payload.starts_with(prefix.as_bytes()));
            }
        }

        // SHA-256 mismatch
        let err = verify_catalog_artifact(
            OrgCatalogKind::Theme,
            "org-theme",
            "1.0.0",
            "0000deadbeef",
            &theme_raw,
            &[active_org_key.clone()],
        )
        .unwrap_err();
        assert!(err.contains("sha256_mismatch"), "{err}");

        // Tampered file bytes inside signed plugin
        let mut tampered_plugin: Value = serde_json::from_slice(&plugin_raw).unwrap();
        tampered_plugin["files"]["main.luau"] = json!(B64.encode(b"return { hacked = true }\n"));
        let tampered_bytes = serde_json::to_vec(&tampered_plugin).unwrap();
        let err = verify_catalog_artifact(
            OrgCatalogKind::Plugin,
            "org-plugin",
            "1.0.0",
            "",
            &tampered_bytes,
            &[active_org_key.clone()],
        )
        .unwrap_err();
        assert!(err.contains("tampered_signature"), "{err}");

        // Tampered signature on MCP
        let mut tampered_mcp: Value = serde_json::from_slice(&mcp_raw).unwrap();
        tampered_mcp["manifest"]["url"] = json!("https://evil.example/mcp");
        let tampered_mcp_bytes = serde_json::to_vec(&tampered_mcp).unwrap();
        let err = verify_catalog_artifact(
            OrgCatalogKind::Mcp,
            "org-mcp",
            "2.0.0",
            "",
            &tampered_mcp_bytes,
            &[active_org_key.clone()],
        )
        .unwrap_err();
        assert!(err.contains("tampered_signature"), "{err}");

        // Smuggled file inside Theme artifact rejected
        let mut smuggled_theme: Value = serde_json::from_slice(&theme_raw).unwrap();
        smuggled_theme["files"]["evil.luau"] = json!(B64.encode(b"print('hi')"));
        let smuggled_bytes = serde_json::to_vec(&smuggled_theme).unwrap();
        let err = verify_catalog_artifact(
            OrgCatalogKind::Theme,
            "org-theme",
            "1.0.0",
            "",
            &smuggled_bytes,
            &[active_org_key.clone()],
        )
        .unwrap_err();
        assert!(err.contains("tampered_signature"), "{err}");

        // Untrusted key
        let err = verify_catalog_artifact(
            OrgCatalogKind::Plugin,
            "org-plugin",
            "1.0.0",
            &plugin_sha,
            &plugin_raw,
            &[make_org_key(&other_key, "Other", None)],
        )
        .unwrap_err();
        assert!(err.contains("untrusted_signing_key"), "{err}");

        // Revoked key
        let err = verify_catalog_artifact(
            OrgCatalogKind::Plugin,
            "org-plugin",
            "1.0.0",
            &plugin_sha,
            &plugin_raw,
            &[revoked_org_key],
        )
        .unwrap_err();
        assert!(err.contains("revoked_signing_key"), "{err}");
    }

    #[tokio::test]
    async fn personal_device_install_requires_consent_and_key_revocation_degrades_plugin() {
        let (org_key, _) = SigningKey::generate().unwrap();
        let (plugin_raw, plugin_sha) = sign_plugin_bytes(&org_key, "org-plugin", "1.0.0");
        let (template_raw, template_sha) = sign_template_bytes(&org_key, "org-tpl", "1.0.0");
        let (theme_raw, theme_sha) = sign_theme_bytes(&org_key, "org-nord", "1.0.0", "#10141c");
        let (mcp_raw, mcp_sha) = sign_mcp_bytes(&org_key, "org-docs", "1.0.0", "https://docs.acme.dev/mcp");

        let mut tampered_mcp: Value = serde_json::from_slice(&mcp_raw).unwrap();
        tampered_mcp["manifest"]["signature"]["sig"] = json!("bad_sig");
        let bad_mcp_raw = serde_json::to_vec(&tampered_mcp).unwrap();

        let state = Arc::new(Mutex::new(MockEdgeState {
            keys: vec![make_org_key(&org_key, "Acme Release", None)],
            items: vec![
                OrgCatalogItem {
                    kind: OrgCatalogKind::Plugin,
                    id: "org-plugin".into(),
                    version: "1.0.0".into(),
                    name: "Org Plugin".into(),
                    description: "".into(),
                    sha256: plugin_sha.clone(),
                    r2_key: "k1".into(),
                    signing_key: org_key.public(),
                    signer_fingerprint: "fp".into(),
                    signer_label: "Acme Release".into(),
                    signer_revoked: false,
                    org_verified: true,
                    signature: "sig".into(),
                    recommended: true,
                    auto_load_cloud: false,
                    published_by: "user-admin".into(),
                    published_at: 100,
                },
                OrgCatalogItem {
                    kind: OrgCatalogKind::Template,
                    id: "org-tpl".into(),
                    version: "1.0.0".into(),
                    name: "Org Template".into(),
                    description: "".into(),
                    sha256: template_sha.clone(),
                    r2_key: "k2".into(),
                    signing_key: org_key.public(),
                    signer_fingerprint: "fp".into(),
                    signer_label: "Acme Release".into(),
                    signer_revoked: false,
                    org_verified: true,
                    signature: "sig".into(),
                    recommended: false,
                    auto_load_cloud: false,
                    published_by: "user-admin".into(),
                    published_at: 100,
                },
                OrgCatalogItem {
                    kind: OrgCatalogKind::Mcp,
                    id: "org-docs".into(),
                    version: "1.0.0".into(),
                    name: "Org Docs MCP".into(),
                    description: "".into(),
                    sha256: mcp_sha.clone(),
                    r2_key: "k3".into(),
                    signing_key: org_key.public(),
                    signer_fingerprint: "fp".into(),
                    signer_label: "Acme Release".into(),
                    signer_revoked: false,
                    org_verified: true,
                    signature: "sig".into(),
                    recommended: false,
                    auto_load_cloud: false,
                    published_by: "user-admin".into(),
                    published_at: 100,
                },
                OrgCatalogItem {
                    kind: OrgCatalogKind::Mcp,
                    id: "bad-mcp".into(),
                    version: "1.0.0".into(),
                    name: "Bad MCP".into(),
                    description: "".into(),
                    sha256: signing::sha256_hex(&bad_mcp_raw),
                    r2_key: "k3-bad".into(),
                    signing_key: org_key.public(),
                    signer_fingerprint: "fp".into(),
                    signer_label: "Acme Release".into(),
                    signer_revoked: false,
                    org_verified: true,
                    signature: "sig".into(),
                    recommended: false,
                    auto_load_cloud: false,
                    published_by: "user-admin".into(),
                    published_at: 100,
                },
                OrgCatalogItem {
                    kind: OrgCatalogKind::Theme,
                    id: "org-nord".into(),
                    version: "1.0.0".into(),
                    name: "Org Dark Theme".into(),
                    description: "".into(),
                    sha256: theme_sha.clone(),
                    r2_key: "k4".into(),
                    signing_key: org_key.public(),
                    signer_fingerprint: "fp".into(),
                    signer_label: "Acme Release".into(),
                    signer_revoked: false,
                    org_verified: true,
                    signature: "sig".into(),
                    recommended: false,
                    auto_load_cloud: false,
                    published_by: "user-admin".into(),
                    published_at: 100,
                },
            ],
            artifacts: BTreeMap::from([
                (("plugin".into(), "org-plugin".into(), "1.0.0".into()), plugin_raw),
                (("template".into(), "org-tpl".into(), "1.0.0".into()), template_raw),
                (("mcp".into(), "org-docs".into(), "1.0.0".into()), mcp_raw),
                (("mcp".into(), "bad-mcp".into(), "1.0.0".into()), bad_mcp_raw),
                (("theme".into(), "org-nord".into(), "1.0.0".into()), theme_raw),
            ]),
            ..Default::default()
        }));

        let (edge_url, server) = spawn_mock_edge(state.clone()).await;
        let tmp = tempfile::tempdir().unwrap();
        let (org_sync, _auth, profile) = signed_in_org_sync(&edge_url, tmp.path(), "laptop-1").await;

        let plugins = Plugins::new(tmp.path(), "laptop-1");
        plugins.set_org_sync(org_sync.clone());
        plugins.start();
        let mcp_servers = McpServers::with_vault_client(&profile, tmp.path(), "laptop-1", None);

        // Tampered artifact is rejected before touching local state.
        let err = install_on_personal_device(
            &org_sync,
            &plugins,
            Some(&mcp_servers),
            CatalogItemTargetParams {
                org_id: None,
                kind: OrgCatalogKind::Mcp,
                id: "bad-mcp".into(),
                version: Some("1.0.0".into()),
            },
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("tampered_signature"), "{err}");
        assert!(mcp_servers.snapshot().requests.is_empty());

        // Plugin stays Status::Pending with Org Verified author!
        let plugin_res = install_on_personal_device(
            &org_sync,
            &plugins,
            Some(&mcp_servers),
            CatalogItemTargetParams {
                org_id: None,
                kind: OrgCatalogKind::Plugin,
                id: "org-plugin".into(),
                version: Some("1.0.0".into()),
            },
        )
        .await
        .unwrap();
        assert!(plugin_res.requires_consent);
        assert_eq!(plugin_res.status, "pending");
        assert!(plugin_res.org_verified);
        let listed = list_plugins_json(&plugins).await;
        let plugin_entry = listed.iter().find(|p| p["id"] == "org-plugin").unwrap();
        assert_eq!(plugin_entry["status"], json!("pending"));
        assert_eq!(
            plugin_entry["author"],
            json!(Author::org_verified(
                None,
                false,
                Some("org-1".into()),
                Some("Acme Release".into()),
            ))
        );

        // Approve the plugin locally so it becomes Status::On.
        let decide_res = approve_plugin(&plugins, "org-plugin").await;
        assert_eq!(decide_res["status"], json!("on"), "{decide_res}");

        // Revoking the org signing key immediately degrades the installed plugin to Status::Tampered!
        revoke_signing_key(
            &org_sync,
            Some(&plugins),
            RevokeSigningKeyParams {
                org_id: None,
                key: org_key.public(),
            },
        )
        .await
        .unwrap();
        let after_revoke = list_plugins_json(&plugins).await;
        let degraded = after_revoke.iter().find(|p| p["id"] == "org-plugin").unwrap();
        assert_eq!(degraded["status"], json!("tampered"));
        let revoked_reason = degraded["author"]["reason"].as_str().unwrap_or("");
        assert!(revoked_reason.contains("revoked"), "{degraded}");

        // Attempt to install another catalog item while key is revoked -> rejected!
        let err = install_on_personal_device(
            &org_sync,
            &plugins,
            Some(&mcp_servers),
            CatalogItemTargetParams {
                org_id: None,
                kind: OrgCatalogKind::Mcp,
                id: "org-docs".into(),
                version: Some("1.0.0".into()),
            },
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("revoked_signing_key"), "{err}");

        // Restore active key for Template / MCP / Theme consent checks.
        {
            let mut guard = state.lock().unwrap();
            guard.keys[0].revoked_at = None;
            guard.keys[0].revoked_by = None;
        }

        // Template is staged into .pending/ without activating!
        let tpl_res = install_on_personal_device(
            &org_sync,
            &plugins,
            Some(&mcp_servers),
            CatalogItemTargetParams {
                org_id: None,
                kind: OrgCatalogKind::Template,
                id: "org-tpl".into(),
                version: Some("1.0.0".into()),
            },
        )
        .await
        .unwrap();
        assert!(tpl_res.requires_consent);
        assert_eq!(tpl_res.status, "pending");
        assert!(tpl_res.pending.is_some());
        assert!(!tmp.path().join(TEMPLATES_DIR).join("org-tpl").exists());
        assert_eq!(
            template_packages::pending(&tmp.path().join(TEMPLATES_DIR)).len(),
            1
        );

        // MCP stages a pending consent request and does NOT immediately add to servers!
        let mcp_res = install_on_personal_device(
            &org_sync,
            &plugins,
            Some(&mcp_servers),
            CatalogItemTargetParams {
                org_id: None,
                kind: OrgCatalogKind::Mcp,
                id: "org-docs".into(),
                version: Some("1.0.0".into()),
            },
        )
        .await
        .unwrap();
        assert!(mcp_res.requires_consent);
        assert_eq!(mcp_res.status, "pending");
        assert!(mcp_res.request_id.is_some());
        let snap = mcp_servers.snapshot();
        assert!(snap.servers.is_empty());
        assert_eq!(snap.requests.len(), 1);
        assert_eq!(snap.requests[0].status, McpRequestStatus::Pending);

        // Theme is data-only and installs immediately without consent; re-install is idempotent.
        let theme_res = install_on_personal_device(
            &org_sync,
            &plugins,
            Some(&mcp_servers),
            CatalogItemTargetParams {
                org_id: None,
                kind: OrgCatalogKind::Theme,
                id: "org-nord".into(),
                version: Some("1.0.0".into()),
            },
        )
        .await
        .unwrap();
        assert!(!theme_res.requires_consent);
        assert_eq!(theme_res.status, "installed");
        let theme_id = theme_res.theme_id.unwrap();
        let theme_res_2 = install_on_personal_device(
            &org_sync,
            &plugins,
            Some(&mcp_servers),
            CatalogItemTargetParams {
                org_id: None,
                kind: OrgCatalogKind::Theme,
                id: "org-nord".into(),
                version: Some("1.0.0".into()),
            },
        )
        .await
        .unwrap();
        assert_eq!(theme_res_2.theme_id.as_deref(), Some(theme_id.as_str()));

        plugins.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn org_cloud_auto_provisioning_respects_device_guard_and_verification() {
        let (active_key, _) = SigningKey::generate().unwrap();
        let (revoked_key, _) = SigningKey::generate().unwrap();

        let (plugin_raw, plugin_sha) = sign_plugin_bytes(&active_key, "cloud-plugin", "1.0.0");
        let (mcp_raw, mcp_sha) = sign_mcp_bytes(&active_key, "cloud-mcp", "1.0.0", "https://mcp.acme.dev/cloud");
        let (theme_raw, theme_sha) = sign_theme_bytes(&active_key, "cloud-theme", "1.0.0", "#111317");
        let (manual_raw, manual_sha) = sign_mcp_bytes(&active_key, "manual-mcp", "1.0.0", "https://mcp.acme.dev/manual");
        let (revoked_raw, revoked_sha) = sign_plugin_bytes(&revoked_key, "revoked-plugin", "1.0.0");
        let (mut bad_theme, _) = sign_theme_bytes(&active_key, "bad-theme", "1.0.0", "#111111");
        bad_theme[0] = b' ';

        let state = Arc::new(Mutex::new(MockEdgeState {
            keys: vec![
                make_org_key(&active_key, "Cloud Key", None),
                make_org_key(&revoked_key, "Revoked Key", Some(1_700_000_500)),
            ],
            items: vec![
                OrgCatalogItem {
                    kind: OrgCatalogKind::Plugin,
                    id: "cloud-plugin".into(),
                    version: "1.0.0".into(),
                    name: "Cloud Plugin".into(),
                    description: "".into(),
                    sha256: plugin_sha,
                    r2_key: "p".into(),
                    signing_key: active_key.public(),
                    signer_fingerprint: "fp1".into(),
                    signer_label: "Cloud Key".into(),
                    signer_revoked: false,
                    org_verified: true,
                    signature: "sig".into(),
                    recommended: false,
                    auto_load_cloud: true,
                    published_by: "user-admin".into(),
                    published_at: 100,
                },
                OrgCatalogItem {
                    kind: OrgCatalogKind::Mcp,
                    id: "cloud-mcp".into(),
                    version: "1.0.0".into(),
                    name: "Cloud MCP".into(),
                    description: "".into(),
                    sha256: mcp_sha,
                    r2_key: "m".into(),
                    signing_key: active_key.public(),
                    signer_fingerprint: "fp1".into(),
                    signer_label: "Cloud Key".into(),
                    signer_revoked: false,
                    org_verified: true,
                    signature: "sig".into(),
                    recommended: false,
                    auto_load_cloud: true,
                    published_by: "user-admin".into(),
                    published_at: 100,
                },
                OrgCatalogItem {
                    kind: OrgCatalogKind::Theme,
                    id: "cloud-theme".into(),
                    version: "1.0.0".into(),
                    name: "Cloud Theme".into(),
                    description: "".into(),
                    sha256: theme_sha,
                    r2_key: "t".into(),
                    signing_key: active_key.public(),
                    signer_fingerprint: "fp1".into(),
                    signer_label: "Cloud Key".into(),
                    signer_revoked: false,
                    org_verified: true,
                    signature: "sig".into(),
                    recommended: false,
                    auto_load_cloud: true,
                    published_by: "user-admin".into(),
                    published_at: 100,
                },
                OrgCatalogItem {
                    kind: OrgCatalogKind::Plugin,
                    id: "revoked-plugin".into(),
                    version: "1.0.0".into(),
                    name: "Revoked".into(),
                    description: "".into(),
                    sha256: revoked_sha,
                    r2_key: "r".into(),
                    signing_key: revoked_key.public(),
                    signer_fingerprint: "fp2".into(),
                    signer_label: "Revoked Key".into(),
                    signer_revoked: true,
                    org_verified: false,
                    signature: "sig".into(),
                    recommended: false,
                    auto_load_cloud: true,
                    published_by: "user-admin".into(),
                    published_at: 100,
                },
                OrgCatalogItem {
                    kind: OrgCatalogKind::Theme,
                    id: "bad-theme".into(),
                    version: "1.0.0".into(),
                    name: "Bad".into(),
                    description: "".into(),
                    sha256: signing::sha256_hex(&bad_theme),
                    r2_key: "b".into(),
                    signing_key: active_key.public(),
                    signer_fingerprint: "fp1".into(),
                    signer_label: "Cloud Key".into(),
                    signer_revoked: false,
                    org_verified: true,
                    signature: "sig".into(),
                    recommended: false,
                    auto_load_cloud: true,
                    published_by: "user-admin".into(),
                    published_at: 100,
                },
                OrgCatalogItem {
                    kind: OrgCatalogKind::Mcp,
                    id: "manual-mcp".into(),
                    version: "1.0.0".into(),
                    name: "Manual MCP".into(),
                    description: "".into(),
                    sha256: manual_sha,
                    r2_key: "man".into(),
                    signing_key: active_key.public(),
                    signer_fingerprint: "fp1".into(),
                    signer_label: "Cloud Key".into(),
                    signer_revoked: false,
                    org_verified: true,
                    signature: "sig".into(),
                    recommended: false,
                    auto_load_cloud: false,
                    published_by: "user-admin".into(),
                    published_at: 100,
                },
            ],
            artifacts: BTreeMap::from([
                (("plugin".into(), "cloud-plugin".into(), "1.0.0".into()), plugin_raw),
                (("mcp".into(), "cloud-mcp".into(), "1.0.0".into()), mcp_raw),
                (("theme".into(), "cloud-theme".into(), "1.0.0".into()), theme_raw),
                (("plugin".into(), "revoked-plugin".into(), "1.0.0".into()), revoked_raw),
                (("theme".into(), "bad-theme".into(), "1.0.0".into()), bad_theme),
                (("mcp".into(), "manual-mcp".into(), "1.0.0".into()), manual_raw),
            ]),
            ..Default::default()
        }));

        let (edge_url, server) = spawn_mock_edge(state).await;
        let tmp = tempfile::tempdir().unwrap();
        let (org_sync, _auth, profile) =
            signed_in_org_sync(&edge_url, tmp.path(), "org-cloud-1").await;
        let plugins = Plugins::new(tmp.path(), "org-cloud-1");
        plugins.set_org_sync(org_sync.clone());
        plugins.start();
        let mcp_servers = McpServers::with_vault_client(&profile, tmp.path(), "org-cloud-1", None);

        // Refuses laptop and personal cloud devices!
        for non_org_cloud in ["laptop-1", "cloud-1", ""] {
            let err = provision_org_cloud_catalog(
                &org_sync,
                &plugins,
                Some(&mcp_servers),
                non_org_cloud,
            )
            .await
            .unwrap_err();
            assert!(err.to_string().contains("org_cloud_device_required"), "{err}");
        }

        // Org Cloud device auto-loads ONLY verified auto_load_cloud=true items.
        let loaded = provision_org_cloud_catalog(
            &org_sync,
            &plugins,
            Some(&mcp_servers),
            "org-cloud-1",
        )
        .await
        .unwrap();
        assert_eq!(loaded.len(), 3, "{loaded:?}");
        let plugin_list = list_plugins_json(&plugins).await;
        assert_eq!(plugin_list.len(), 1);
        assert_eq!(plugin_list[0]["id"], json!("cloud-plugin"));
        assert_eq!(plugin_list[0]["status"], json!("on"));
        let mcp_list = mcp_servers.snapshot().servers;
        assert_eq!(mcp_list.len(), 1);
        assert_eq!(mcp_list[0].id, "cloud-mcp");
        assert!(cielon_theme::catalog::get(tmp.path(), "custom-org-dark-theme").is_ok());

        plugins.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn add_signing_key_surfaces_step_up_and_publishes_all_kinds() {
        let state = Arc::new(Mutex::new(MockEdgeState {
            require_step_up: true,
            ..Default::default()
        }));
        let (edge_url, server) = spawn_mock_edge(state.clone()).await;
        let tmp = tempfile::tempdir().unwrap();
        let (org_sync, auth, profile) =
            signed_in_org_sync(&edge_url, tmp.path(), "laptop-1").await;

        let plugins = Plugins::new(tmp.path(), "laptop-1");
        plugins.set_org_sync(org_sync.clone());
        plugins.start();
        let mcp_servers = McpServers::with_vault_client(&profile, tmp.path(), "laptop-1", None);

        // Without step-up cached -> step_up_required and clears step-up cache.
        let err = add_signing_key(
            &org_sync,
            tmp.path(),
            AddSigningKeyParams {
                label: Some("CI Key".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("step_up_required"), "{err}");

        // With step-up cached -> registers key cleanly.
        auth.keep_step_up(Some((
            "step-up-token-123".into(),
            std::time::Duration::from_secs(60),
        )));
        let added = add_signing_key(
            &org_sync,
            tmp.path(),
            AddSigningKeyParams {
                label: Some("CI Key".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(added.label, "CI Key");
        assert_eq!(state.lock().unwrap().last_step_up.as_deref(), Some("step-up-token-123"));

        // Publish a local plugin, template, theme, and local MCP server cleanly without leaking secrets.
        let plugin_dir = plugins.plugins_dir().join("my-plugin");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::write(
            plugin_dir.join(MANIFEST_FILE),
            serde_json::to_vec(&json!({
                "id": "my-plugin",
                "name": "My Plugin",
                "version": "1.0.0",
                "entry": "main.luau",
                "description": "Local plugin",
                "permissions": [],
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(plugin_dir.join("main.luau"), b"return {}\n").unwrap();

        let published_plugin = publish_catalog_item(
            &org_sync,
            &plugins,
            Some(&mcp_servers),
            PublishCatalogParams {
                org_id: None,
                kind: OrgCatalogKind::Plugin,
                id: Some("my-plugin".into()),
                source_id: None,
                version: None,
                name: None,
                description: None,
                artifact_base64: None,
                recommended: Some(true),
                auto_load_cloud: Some(true),
                light: None,
                dark: None,
                vscode: None,
                preset: None,
                transport: None,
                url: None,
                command: None,
                args: None,
                env: None,
                auth_kind: None,
                oauth_client_id: None,
                oauth_scopes: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(published_plugin.id, "my-plugin");
        assert!(published_plugin.recommended);
        assert!(published_plugin.auto_load_cloud);

        let tpl_dir = tmp.path().join(TEMPLATES_DIR).join("my-tpl");
        std::fs::create_dir_all(tpl_dir.join("screens")).unwrap();
        std::fs::write(
            tpl_dir.join("zeron-template.json"),
            serde_json::to_vec(&json!({
                "id": "my-tpl",
                "name": "My Template",
                "version": "1.0.0",
                "description": "Layout"
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(tpl_dir.join("screens/home.luau"), b"return {}\n").unwrap();

        let published_tpl = publish_catalog_item(
            &org_sync,
            &plugins,
            Some(&mcp_servers),
            PublishCatalogParams {
                org_id: None,
                kind: OrgCatalogKind::Template,
                id: Some("my-tpl".into()),
                source_id: None,
                version: None,
                name: None,
                description: None,
                artifact_base64: None,
                recommended: None,
                auto_load_cloud: None,
                light: None,
                dark: None,
                vscode: None,
                preset: None,
                transport: None,
                url: None,
                command: None,
                args: None,
                env: None,
                auth_kind: None,
                oauth_client_id: None,
                oauth_scopes: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(published_tpl.id, "my-tpl");

        let saved_theme = cielon_theme::catalog::create(
            tmp.path(),
            "Local Brand",
            Some(&sample_palette("#f8fafc")),
            None,
        )
        .unwrap();
        let published_theme = publish_catalog_item(
            &org_sync,
            &plugins,
            Some(&mcp_servers),
            PublishCatalogParams {
                org_id: None,
                kind: OrgCatalogKind::Theme,
                id: Some("brand-theme".into()),
                source_id: Some(saved_theme.id),
                version: Some("1.1.0".into()),
                name: None,
                description: Some("Corporate palette".into()),
                artifact_base64: None,
                recommended: None,
                auto_load_cloud: Some(true),
                light: None,
                dark: None,
                vscode: None,
                preset: None,
                transport: None,
                url: None,
                command: None,
                args: None,
                env: None,
                auth_kind: None,
                oauth_client_id: None,
                oauth_scopes: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(published_theme.id, "brand-theme");
        assert_eq!(published_theme.version, "1.1.0");

        mcp_servers
            .upsert_server(UpsertMcpServerRequest {
                id: Some("secret-mcp".into()),
                name: "Secret MCP".into(),
                transport: McpTransport::Http,
                url: Some("https://api.acme.dev/mcp".into()),
                auth_kind: McpAuthKind::Bearer,
                bearer_token: Some("super-secret-token-never-export".into()),
                headers: BTreeMap::from([("X-Key".into(), "header-secret-never-export".into())]),
                local_only: true,
                ..Default::default()
            })
            .await
            .unwrap();
        let published_mcp = publish_catalog_item(
            &org_sync,
            &plugins,
            Some(&mcp_servers),
            PublishCatalogParams {
                org_id: None,
                kind: OrgCatalogKind::Mcp,
                id: Some("secret-mcp".into()),
                source_id: None,
                version: None,
                name: None,
                description: None,
                artifact_base64: None,
                recommended: None,
                auto_load_cloud: Some(true),
                light: None,
                dark: None,
                vscode: None,
                preset: None,
                transport: None,
                url: None,
                command: None,
                args: None,
                env: None,
                auth_kind: None,
                oauth_client_id: None,
                oauth_scopes: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(published_mcp.id, "secret-mcp");
        let raw_mcp = state
            .lock()
            .unwrap()
            .artifacts
            .get(&("mcp".into(), "secret-mcp".into(), "1.0.0".into()))
            .unwrap()
            .clone();
        let raw_mcp_str = String::from_utf8(raw_mcp).unwrap();
        assert!(!raw_mcp_str.contains("super-secret-token-never-export"));
        assert!(!raw_mcp_str.contains("header-secret-never-export"));

        // Verify wrapped `manifest.theme` and `manifest.server` artifact shapes also verify cleanly.
        let key = signing::load_key(tmp.path()).unwrap();
        let wrapped_theme = {
            let base = json!({
                "id": "wrapped-theme",
                "name": "Wrapped Theme",
                "version": "1.0.0",
                "theme": { "dark": sample_palette("#101218") },
            });
            let empty: BTreeMap<String, Vec<u8>> = BTreeMap::new();
            let signed = key.sign_manifest_for(THEME_PAYLOAD_PREFIX, &base, &BTreeMap::new());
            package::pack(THEME_FORMAT, &signed, &empty).unwrap()
        };
        assert!(
            verify_catalog_artifact(
                OrgCatalogKind::Theme,
                "wrapped-theme",
                "1.0.0",
                &signing::sha256_hex(&wrapped_theme),
                &wrapped_theme,
                std::slice::from_ref(&added),
            )
            .is_ok()
        );
        let wrapped_mcp = {
            let base = json!({
                "id": "wrapped-mcp",
                "name": "Wrapped MCP",
                "version": "1.0.0",
                "server": {
                    "name": "Wrapped MCP",
                    "transport": "http",
                    "url": "https://wrapped.acme.dev/mcp",
                    "authKind": "none",
                },
            });
            let empty: BTreeMap<String, Vec<u8>> = BTreeMap::new();
            let signed = key.sign_manifest_for(MCP_PAYLOAD_PREFIX, &base, &BTreeMap::new());
            package::pack(MCP_FORMAT, &signed, &empty).unwrap()
        };
        assert!(
            verify_catalog_artifact(
                OrgCatalogKind::Mcp,
                "wrapped-mcp",
                "1.0.0",
                &signing::sha256_hex(&wrapped_mcp),
                &wrapped_mcp,
                std::slice::from_ref(&added),
            )
            .is_ok()
        );

        plugins.shutdown().await;
        server.abort();
    }
}
