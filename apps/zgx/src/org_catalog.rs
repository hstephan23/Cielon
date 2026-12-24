use std::cell::{Cell, RefCell};
use std::future::Future;
use std::path::PathBuf;
use std::rc::Rc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use serde_json::{Value as Json, json};
use zgx_desktop::WindowContext;
use zgx_script::{ScriptHost, Value};

use crate::auth::text;
use crate::engine;

const MAX_PACKAGE_BYTES: usize = 10 * 1024 * 1024;
const READ_LIST_KEYS_ACTION: &str = "org_catalog.list_keys";
const READ_LIST_ACTION: &str = "org_catalog.list";
const READ_INSPECT_ACTION: &str = "org_catalog.inspect_file";

pub fn install(_cx: &mut WindowContext, host: &ScriptHost) {
    install_host(host);
}

pub(crate) fn install_host(host: &ScriptHost) {
    let epoch = Rc::new(Cell::new(0u64));
    let on_epoch = epoch.clone();
    engine::get().on_connect(move |_| {
        on_epoch.set(on_epoch.get().wrapping_add(1));
    });

    let ep = epoch.clone();
    host.async_action("org_catalog.list_keys", move |args| {
        let ep = ep.clone();
        let params = build_list_keys_params(&args);
        let allowed = crate::plugins::preview::refuse(READ_LIST_KEYS_ACTION);
        async move {
            allowed?;
            run_in_scope(ep, || list_keys(params)).await
        }
    });

    let ep = epoch.clone();
    host.async_action("org_catalog.add_key", move |args| {
        let ep = ep.clone();
        let params = build_add_key_params(&args);
        let allowed = crate::plugins::preview::refuse("org_catalog.add_key");
        async move {
            allowed?;
            let ep_inner = ep.clone();
            run_in_scope(ep, || add_key(ep_inner, params)).await
        }
    });

    host.action("org_catalog.cancel_step_up", |_| {
        crate::settings::cancel_step_up();
    });

    let ep = epoch.clone();
    host.async_action("org_catalog.revoke_key", move |args| {
        let ep = ep.clone();
        let params = build_revoke_key_params(&args);
        let allowed = crate::plugins::preview::refuse("org_catalog.revoke_key");
        async move {
            allowed?;
            let params = params?;
            run_in_scope(ep, || revoke_key(params)).await
        }
    });

    let ep = epoch.clone();
    host.async_action("org_catalog.list", move |args| {
        let ep = ep.clone();
        let params = build_list_params(&args);
        let allowed = crate::plugins::preview::refuse(READ_LIST_ACTION);
        async move {
            allowed?;
            run_in_scope(ep, || list_items(params)).await
        }
    });

    host.async_action("org_catalog.inspect_file", move |args| {
        let path = str_field(&args, "path", "path");
        let allowed = crate::plugins::preview::refuse(READ_INSPECT_ACTION);
        async move {
            allowed?;
            let path = path.ok_or_else(|| "invalid".to_string())?;
            inspect_file_off_thread(path).await
        }
    });

    let ep = epoch.clone();
    host.async_action("org_catalog.publish", move |args| {
        let ep = ep.clone();
        let draft = parse_publish_input(&args);
        let allowed = crate::plugins::preview::refuse("org_catalog.publish");
        async move {
            allowed?;
            run_in_scope(ep, || publish(draft)).await
        }
    });

    let ep = epoch.clone();
    host.async_action("org_catalog.update", move |args| {
        let ep = ep.clone();
        let params = build_update_params(&args);
        let allowed = crate::plugins::preview::refuse("org_catalog.update");
        async move {
            allowed?;
            let params = params?;
            run_in_scope(ep, || update_item(params)).await
        }
    });

    let ep = epoch.clone();
    host.async_action("org_catalog.delete", move |args| {
        let ep = ep.clone();
        let params = build_delete_params(&args);
        let allowed = crate::plugins::preview::refuse("org_catalog.delete");
        async move {
            allowed?;
            let params = params?;
            run_in_scope(ep, || delete_item(params)).await
        }
    });

    let ep = epoch;
    host.async_action("org_catalog.install", move |args| {
        let ep = ep.clone();
        let params = build_install_params(&args);
        let allowed = crate::plugins::preview::refuse("org_catalog.install");
        async move {
            allowed?;
            let params = params?;
            run_in_scope(ep, || install_item(params)).await
        }
    });
}

fn str_field(args: &Value, snake: &str, camel: &str) -> Option<String> {
    args.field(snake)
        .or_else(|| args.field(camel))
        .map(text)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn optional_str_field(args: &Value, snake: &str, camel: &str) -> Option<String> {
    args.field(snake)
        .or_else(|| args.field(camel))
        .filter(|v| !matches!(v, Value::Nil))
        .map(text)
        .map(|s| s.trim().to_string())
}

fn bool_field(args: &Value, snake: &str, camel: &str) -> Option<bool> {
    args.field(snake)
        .or_else(|| args.field(camel))
        .and_then(|v| match v {
            Value::Bool(b) => Some(*b),
            _ => None,
        })
}

fn valid_kind(kind: &str) -> Option<&'static str> {
    match kind.trim().to_ascii_lowercase().as_str() {
        "plugin" => Some("plugin"),
        "template" => Some("template"),
        "theme" => Some("theme"),
        "mcp" => Some("mcp"),
        _ => None,
    }
}

fn kind_from_format(format: &str) -> Option<&'static str> {
    match format {
        "zeron-plugin:v1" => Some("plugin"),
        "zeron-template:v1" => Some("template"),
        "zeron-theme:v1" => Some("theme"),
        "zeron-mcp:v1" => Some("mcp"),
        _ => None,
    }
}

fn json_str<'a>(obj: &'a Json, camel: &str, snake: &str) -> Option<&'a str> {
    obj.get(camel)
        .or_else(|| obj.get(snake))
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
}

fn json_str_or_empty<'a>(obj: &'a Json, camel: &str, snake: &str) -> &'a str {
    obj.get(camel)
        .or_else(|| obj.get(snake))
        .and_then(Json::as_str)
        .unwrap_or("")
}

fn json_i64(obj: &Json, camel: &str, snake: &str) -> Option<i64> {
    obj.get(camel)
        .or_else(|| obj.get(snake))
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|n| n as i64)))
}

fn json_bool(obj: &Json, camel: &str, snake: &str) -> Option<bool> {
    obj.get(camel)
        .or_else(|| obj.get(snake))
        .and_then(Json::as_bool)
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

async fn run_in_scope<F, Fut>(epoch: Rc<Cell<u64>>, f: F) -> Result<Value, String>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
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

pub(crate) fn map_error(error: &str) -> String {
    let lower = error.to_ascii_lowercase();
    if lower.contains("unknown method") {
        return "outdated".to_string();
    }
    for code in [
        "step_up_required",
        "tampered_signature",
        "revoked_signing_key",
        "untrusted_signing_key",
        "sha256_mismatch",
        "key_revoked",
        "key_exists",
        "unknown_key",
        "membership_revoked",
        "not_found",
        "invalid",
        "too_large",
        "stale",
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
        eprintln!("zeron-zgx: org_catalog: {method} failed: {error}");
        map_error(&error)
    })
}

fn build_list_keys_params(args: &Value) -> Json {
    let mut params = json!({});
    if let Some(org_id) = str_field(args, "org_id", "orgId") {
        params["orgId"] = Json::from(org_id);
    }
    params
}

fn build_add_key_params(args: &Value) -> Json {
    let mut params = json!({});
    if let Value::Str(label) = args {
        let trimmed = label.trim();
        if !trimmed.is_empty() {
            params["label"] = Json::from(trimmed);
        }
        return params;
    }
    if let Some(org_id) = str_field(args, "org_id", "orgId") {
        params["orgId"] = Json::from(org_id);
    }
    if let Some(key) = str_field(args, "key", "key") {
        params["key"] = Json::from(key);
    }
    if let Some(label) = str_field(args, "label", "label") {
        params["label"] = Json::from(label);
    }
    params
}

fn build_revoke_key_params(args: &Value) -> Result<Json, String> {
    let key = match args {
        Value::Str(s) => {
            let trimmed = s.trim().to_string();
            if trimmed.is_empty() { None } else { Some(trimmed) }
        }
        _ => str_field(args, "key", "key"),
    }
    .ok_or_else(|| "invalid".to_string())?;
    let mut params = json!({ "key": key });
    if let Some(org_id) = str_field(args, "org_id", "orgId") {
        params["orgId"] = Json::from(org_id);
    }
    Ok(params)
}

fn build_list_params(args: &Value) -> Json {
    let mut params = json!({});
    if let Some(org_id) = str_field(args, "org_id", "orgId") {
        params["orgId"] = Json::from(org_id);
    }
    if let Some(kind) = str_field(args, "kind", "kind").and_then(|k| valid_kind(&k)) {
        params["kind"] = Json::from(kind);
    }
    params
}

#[derive(Clone, Debug)]
struct PublishInput {
    org_id: Option<String>,
    kind: Option<String>,
    id: Option<String>,
    version: Option<String>,
    name: Option<String>,
    description: Option<String>,
    artifact_base64: Option<String>,
    path: Option<String>,
    recommended: Option<bool>,
    auto_load_cloud: Option<bool>,
}

fn parse_publish_input(args: &Value) -> PublishInput {
    PublishInput {
        org_id: str_field(args, "org_id", "orgId"),
        kind: str_field(args, "kind", "kind").and_then(|k| valid_kind(&k).map(str::to_string)),
        id: str_field(args, "id", "id"),
        version: str_field(args, "version", "version"),
        name: optional_str_field(args, "name", "name"),
        description: optional_str_field(args, "description", "description"),
        artifact_base64: str_field(args, "artifact_base64", "artifactBase64"),
        path: str_field(args, "path", "path")
            .or_else(|| str_field(args, "artifact_path", "artifactPath")),
        recommended: bool_field(args, "recommended", "recommended"),
        auto_load_cloud: bool_field(args, "auto_load_cloud", "autoLoadCloud"),
    }
}

fn read_package_file(path: &str) -> Result<(Vec<u8>, Option<Json>), String> {
    let pb = PathBuf::from(path);
    let meta = std::fs::metadata(&pb).map_err(|_| "not_found".to_string())?;
    if !meta.is_file() {
        return Err("invalid".to_string());
    }
    if meta.len() > MAX_PACKAGE_BYTES as u64 {
        return Err("too_large".to_string());
    }
    let bytes = std::fs::read(&pb).map_err(|_| "failed".to_string())?;
    if bytes.is_empty() {
        return Err("invalid".to_string());
    }
    if bytes.len() > MAX_PACKAGE_BYTES {
        return Err("too_large".to_string());
    }
    let parsed = serde_json::from_slice::<Json>(&bytes).ok();
    Ok((bytes, parsed))
}

async fn inspect_file_off_thread(path: String) -> Result<Value, String> {
    let (_, parsed) = crate::plugins::off_thread(move || read_package_file(&path))
        .await
        .ok_or_else(|| "failed".to_string())??;
    let doc = parsed.ok_or_else(|| "invalid".to_string())?;
    let format = doc.get("format").and_then(Json::as_str).unwrap_or("");
    let kind = kind_from_format(format).unwrap_or("");
    let manifest = doc.get("manifest").unwrap_or(&Json::Null);
    let id = manifest.get("id").and_then(Json::as_str).unwrap_or("");
    let version = manifest.get("version").and_then(Json::as_str).unwrap_or("");
    let name = manifest.get("name").and_then(Json::as_str).unwrap_or("");
    let description = manifest.get("description").and_then(Json::as_str).unwrap_or("");
    Ok(Value::record([
        ("kind", if kind.is_empty() { Value::Nil } else { Value::from(kind) }),
        ("id", if id.is_empty() { Value::Nil } else { Value::from(id) }),
        ("version", if version.is_empty() { Value::Nil } else { Value::from(version) }),
        ("name", if name.is_empty() { Value::Nil } else { Value::from(name) }),
        ("description", if description.is_empty() { Value::Nil } else { Value::from(description) }),
    ]))
}

fn finalize_publish_params(mut input: PublishInput, parsed_file: Option<&Json>) -> Result<Json, String> {
    if let Some(doc) = parsed_file {
        if input.kind.is_none()
            && let Some(fmt) = doc.get("format").and_then(Json::as_str)
            && let Some(k) = kind_from_format(fmt)
        {
            input.kind = Some(k.to_string());
        }
        let manifest = doc.get("manifest").unwrap_or(&Json::Null);
        if input.id.is_none()
            && let Some(id) = manifest.get("id").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty())
        {
            input.id = Some(id.to_string());
        }
        if input.version.is_none()
            && let Some(v) = manifest.get("version").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty())
        {
            input.version = Some(v.to_string());
        }
        if input.name.is_none()
            && let Some(n) = manifest.get("name").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty())
        {
            input.name = Some(n.to_string());
        }
        if input.description.is_none()
            && let Some(d) = manifest.get("description").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty())
        {
            input.description = Some(d.to_string());
        }
    }

    let kind = input.kind.ok_or_else(|| "invalid".to_string())?;
    let id = input.id.ok_or_else(|| "invalid".to_string())?;
    let version = input.version.ok_or_else(|| "invalid".to_string())?;

    let mut params = json!({
        "kind": kind,
        "id": id,
        "version": version,
    });
    if let Some(org_id) = input.org_id {
        params["orgId"] = Json::from(org_id);
    }
    if let Some(name) = input.name.filter(|s| !s.is_empty()) {
        params["name"] = Json::from(name);
    }
    if let Some(description) = input.description {
        params["description"] = Json::from(description);
    }
    if let Some(b64) = input.artifact_base64 {
        params["artifactBase64"] = Json::from(b64);
    }
    if let Some(recommended) = input.recommended {
        params["recommended"] = Json::Bool(recommended);
    }
    if let Some(auto_load_cloud) = input.auto_load_cloud {
        params["autoLoadCloud"] = Json::Bool(auto_load_cloud);
    }
    Ok(params)
}

fn build_update_params(args: &Value) -> Result<Json, String> {
    let kind = str_field(args, "kind", "kind")
        .and_then(|k| valid_kind(&k).map(str::to_string))
        .ok_or_else(|| "invalid".to_string())?;
    let id = str_field(args, "id", "id").ok_or_else(|| "invalid".to_string())?;
    let version = str_field(args, "version", "version").ok_or_else(|| "invalid".to_string())?;
    let mut params = json!({
        "kind": kind,
        "id": id,
        "version": version,
    });
    if let Some(org_id) = str_field(args, "org_id", "orgId") {
        params["orgId"] = Json::from(org_id);
    }
    if let Some(recommended) = bool_field(args, "recommended", "recommended") {
        params["recommended"] = Json::Bool(recommended);
    }
    if let Some(auto_load_cloud) = bool_field(args, "auto_load_cloud", "autoLoadCloud") {
        params["autoLoadCloud"] = Json::Bool(auto_load_cloud);
    }
    if let Some(name) = optional_str_field(args, "name", "name").filter(|s| !s.is_empty()) {
        params["name"] = Json::from(name);
    }
    if let Some(description) = optional_str_field(args, "description", "description") {
        params["description"] = Json::from(description);
    }
    Ok(params)
}

fn build_delete_params(args: &Value) -> Result<Json, String> {
    let kind = str_field(args, "kind", "kind")
        .and_then(|k| valid_kind(&k).map(str::to_string))
        .ok_or_else(|| "invalid".to_string())?;
    let id = str_field(args, "id", "id").ok_or_else(|| "invalid".to_string())?;
    let version = str_field(args, "version", "version").ok_or_else(|| "invalid".to_string())?;
    let mut params = json!({
        "kind": kind,
        "id": id,
        "version": version,
    });
    if let Some(org_id) = str_field(args, "org_id", "orgId") {
        params["orgId"] = Json::from(org_id);
    }
    Ok(params)
}

fn build_install_params(args: &Value) -> Result<Json, String> {
    build_delete_params(args)
}

fn opt_str_val(v: Option<&str>) -> Value {
    v.filter(|s| !s.is_empty()).map_or(Value::Nil, Value::from)
}

fn signing_key_value(k: &Json) -> Value {
    let revoked_at = json_i64(k, "revokedAt", "revoked_at").map(|n| Value::from(n as f64)).unwrap_or(Value::Nil);
    Value::record([
        ("key", Value::from(json_str_or_empty(k, "key", "key"))),
        ("fingerprint", Value::from(json_str_or_empty(k, "fingerprint", "fingerprint"))),
        ("label", Value::from(json_str_or_empty(k, "label", "label"))),
        ("added_by", Value::from(json_str_or_empty(k, "addedBy", "added_by"))),
        ("created_at", Value::from(json_i64(k, "createdAt", "created_at").unwrap_or(0) as f64)),
        ("revoked_at", revoked_at),
        ("revoked_by", opt_str_val(json_str(k, "revokedBy", "revoked_by"))),
    ])
}

fn catalog_item_value(item: &Json) -> Value {
    let signer_revoked = json_bool(item, "signerRevoked", "signer_revoked").unwrap_or(false);
    let org_verified = json_bool(item, "orgVerified", "org_verified").unwrap_or(false) && !signer_revoked;
    Value::record([
        ("kind", Value::from(json_str_or_empty(item, "kind", "kind"))),
        ("id", Value::from(json_str_or_empty(item, "id", "id"))),
        ("version", Value::from(json_str_or_empty(item, "version", "version"))),
        ("name", Value::from(json_str_or_empty(item, "name", "name"))),
        ("description", Value::from(json_str_or_empty(item, "description", "description"))),
        ("sha256", Value::from(json_str_or_empty(item, "sha256", "sha256"))),
        ("r2_key", Value::from(json_str_or_empty(item, "r2Key", "r2_key"))),
        ("signing_key", Value::from(json_str_or_empty(item, "signingKey", "signing_key"))),
        ("signer_fingerprint", Value::from(json_str_or_empty(item, "signerFingerprint", "signer_fingerprint"))),
        ("signer_label", Value::from(json_str_or_empty(item, "signerLabel", "signer_label"))),
        ("signer_revoked", Value::Bool(signer_revoked)),
        ("org_verified", Value::Bool(org_verified)),
        ("signature", Value::from(json_str_or_empty(item, "signature", "signature"))),
        ("recommended", Value::Bool(json_bool(item, "recommended", "recommended").unwrap_or(false))),
        ("auto_load_cloud", Value::Bool(json_bool(item, "autoLoadCloud", "auto_load_cloud").unwrap_or(false))),
        ("published_by", Value::from(json_str_or_empty(item, "publishedBy", "published_by"))),
        ("published_at", Value::from(json_i64(item, "publishedAt", "published_at").unwrap_or(0) as f64)),
    ])
}

fn install_result_value(res: &Json) -> Value {
    Value::record([
        ("kind", Value::from(json_str_or_empty(res, "kind", "kind"))),
        ("id", Value::from(json_str_or_empty(res, "id", "id"))),
        ("version", Value::from(json_str_or_empty(res, "version", "version"))),
        ("requires_consent", Value::Bool(json_bool(res, "requiresConsent", "requires_consent").unwrap_or(false))),
        ("status", Value::from(json_str_or_empty(res, "status", "status"))),
        ("org_verified", Value::Bool(json_bool(res, "orgVerified", "org_verified").unwrap_or(false))),
        ("pending", opt_str_val(json_str(res, "pending", "pending"))),
        ("request_id", opt_str_val(json_str(res, "requestId", "request_id"))),
        ("theme_id", opt_str_val(json_str(res, "themeId", "theme_id"))),
    ])
}

async fn list_keys(params: Json) -> Result<Value, String> {
    let reply = call("OrgSigningKeysList", params).await?;
    let arr = reply
        .get("keys")
        .and_then(Json::as_array)
        .or_else(|| reply.as_array())
        .map(|list| list.iter().map(signing_key_value).collect::<Vec<_>>())
        .unwrap_or_default();
    Ok(Value::record([("keys", Value::List(arr.into()))]))
}

async fn add_key_once(params: &Json) -> Result<Json, String> {
    call("OrgSigningKeyAdd", params.clone()).await
}

async fn add_key(epoch: Rc<Cell<u64>>, params: Json) -> Result<Value, String> {
    let req_epoch = epoch.get();
    let req_org = engine::get().active_org();
    let reply = match add_key_once(&params).await {
        Ok(reply) => reply,
        Err(err) if err == "step_up_required" => {
            let captured: Rc<RefCell<Option<Result<Json, String>>>> = Rc::new(RefCell::new(None));
            let outcome = crate::settings::retry_with_step_up(|| {
                let params = params.clone();
                let captured = captured.clone();
                let ep = epoch.clone();
                let req_org = req_org.clone();
                async move {
                    if ep.get() != req_epoch || engine::get().active_org() != req_org {
                        *captured.borrow_mut() = Some(Err("stale".to_string()));
                        return Err("cancelled");
                    }
                    match add_key_once(&params).await {
                        Ok(reply) => {
                            *captured.borrow_mut() = Some(Ok(reply));
                            Ok(())
                        }
                        Err(e) if e == "step_up_required" => Err("step_up_required"),
                        Err(e) => {
                            *captured.borrow_mut() = Some(Err(e));
                            Err("failed")
                        }
                    }
                }
            })
            .await;
            match outcome {
                Ok(()) => captured
                    .borrow_mut()
                    .take()
                    .transpose()?
                    .ok_or_else(|| "failed".to_string())?,
                Err(outcome) => {
                    if let Some(Err(err)) = captured.borrow_mut().take() {
                        return Err(err);
                    }
                    return Err(outcome.to_string());
                }
            }
        }
        Err(err) => return Err(err),
    };
    let key_obj = if reply.get("key").is_some_and(Json::is_object) {
        &reply["key"]
    } else {
        &reply
    };
    Ok(Value::record([("key", signing_key_value(key_obj))]))
}

async fn revoke_key(params: Json) -> Result<Value, String> {
    let reply = call("OrgSigningKeyRevoke", params).await?;
    let revoked = json_bool(&reply, "revoked", "revoked").unwrap_or(true);
    let key_val = if reply.get("key").is_some_and(Json::is_object) {
        signing_key_value(&reply["key"])
    } else {
        opt_str_val(json_str(&reply, "key", "key"))
    };
    Ok(Value::record([
        ("revoked", Value::Bool(revoked)),
        ("key", key_val),
    ]))
}

async fn list_items(params: Json) -> Result<Value, String> {
    let reply = call("OrgCatalogList", params).await?;
    let arr = reply
        .get("items")
        .and_then(Json::as_array)
        .or_else(|| reply.as_array())
        .map(|list| list.iter().map(catalog_item_value).collect::<Vec<_>>())
        .unwrap_or_default();
    Ok(Value::record([("items", Value::List(arr.into()))]))
}

async fn publish(mut input: PublishInput) -> Result<Value, String> {
    let mut parsed_file: Option<Json> = None;
    if input.artifact_base64.is_none()
        && let Some(path) = input.path.take()
    {
        let (bytes, parsed) = crate::plugins::off_thread(move || read_package_file(&path))
            .await
            .ok_or_else(|| "failed".to_string())??;
        input.artifact_base64 = Some(B64.encode(&bytes));
        parsed_file = parsed;
    }
    let params = finalize_publish_params(input, parsed_file.as_ref())?;
    let reply = call("OrgCatalogPublish", params).await?;
    let item_obj = if reply.get("item").is_some_and(Json::is_object) {
        &reply["item"]
    } else {
        &reply
    };
    Ok(Value::record([("item", catalog_item_value(item_obj))]))
}

async fn update_item(params: Json) -> Result<Value, String> {
    let reply = call("OrgCatalogUpdate", params).await?;
    let item_obj = if reply.get("item").is_some_and(Json::is_object) {
        &reply["item"]
    } else {
        &reply
    };
    Ok(Value::record([("item", catalog_item_value(item_obj))]))
}

async fn delete_item(params: Json) -> Result<Value, String> {
    let kind = params["kind"].as_str().unwrap_or("").to_string();
    let id = params["id"].as_str().unwrap_or("").to_string();
    let version = params["version"].as_str().unwrap_or("").to_string();
    let reply = call("OrgCatalogDelete", params).await?;
    let deleted = json_bool(&reply, "deleted", "deleted").unwrap_or(true);
    Ok(Value::record([
        ("deleted", Value::Bool(deleted)),
        ("kind", Value::from(kind.as_str())),
        ("id", Value::from(id.as_str())),
        ("version", Value::from(version.as_str())),
    ]))
}

async fn install_item(params: Json) -> Result<Value, String> {
    let reply = call("OrgCatalogInstall", params).await?;
    let requires_consent = json_bool(&reply, "requiresConsent", "requires_consent").unwrap_or(false);
    let kind = json_str_or_empty(&reply, "kind", "kind");
    let id = json_str_or_empty(&reply, "id", "id");
    if requires_consent {
        match kind {
            "plugin" => {
                crate::plugins::review_plugin_consent(id).await;
            }
            "template" => {
                if let Some(pending) = json_str(&reply, "pending", "pending") {
                    crate::plugins::review_template_pending(pending);
                }
            }
            "mcp" => {
                // Critical: never auto-approve MCP requests; UI routes to Settings -> MCP Requests.
            }
            _ => {}
        }
    }
    Ok(install_result_value(&reply))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snake_and_camel_input_normalization() {
        let keys_snake = build_list_keys_params(&Value::record([("org_id", Value::from("org_1"))]));
        let keys_camel = build_list_keys_params(&Value::record([("orgId", Value::from("org_1"))]));
        assert_eq!(keys_snake, json!({ "orgId": "org_1" }));
        assert_eq!(keys_camel, json!({ "orgId": "org_1" }));

        let add_snake = build_add_key_params(&Value::record([
            ("org_id", Value::from("org_1")),
            ("key", Value::from("ed25519:abc")),
            ("label", Value::from("Ada Mac")),
        ]));
        assert_eq!(add_snake, json!({ "orgId": "org_1", "key": "ed25519:abc", "label": "Ada Mac" }));
        assert_eq!(build_add_key_params(&Value::from("Work Laptop")), json!({ "label": "Work Laptop" }));

        let revoke = build_revoke_key_params(&Value::record([
            ("org_id", Value::from("org_1")),
            ("key", Value::from("ed25519:abc")),
        ]))
        .expect("valid revoke");
        assert_eq!(revoke, json!({ "orgId": "org_1", "key": "ed25519:abc" }));
        assert_eq!(build_revoke_key_params(&Value::Map(zgx_script::Map::default())).unwrap_err(), "invalid");

        let list = build_list_params(&Value::record([
            ("orgId", Value::from("org_1")),
            ("kind", Value::from("plugin")),
        ]));
        assert_eq!(list, json!({ "orgId": "org_1", "kind": "plugin" }));

        let publish_snake = parse_publish_input(&Value::record([
            ("org_id", Value::from("org_1")),
            ("kind", Value::from("plugin")),
            ("id", Value::from("focus")),
            ("version", Value::from("1.0.0")),
            ("name", Value::from("Focus")),
            ("description", Value::from("Stay focused")),
            ("artifact_base64", Value::from("e30=")),
            ("recommended", Value::Bool(true)),
            ("auto_load_cloud", Value::Bool(true)),
        ]));
        let publish_json = finalize_publish_params(publish_snake, None).expect("valid publish");
        assert_eq!(
            publish_json,
            json!({
                "orgId": "org_1",
                "kind": "plugin",
                "id": "focus",
                "version": "1.0.0",
                "name": "Focus",
                "description": "Stay focused",
                "artifactBase64": "e30=",
                "recommended": true,
                "autoLoadCloud": true,
            })
        );

        let package_doc = json!({
            "format": "zeron-template:v1",
            "manifest": {
                "id": "starter",
                "version": "2.1.0",
                "name": "Starter",
                "description": "Clean layout"
            }
        });
        let from_file = parse_publish_input(&Value::record([
            ("artifactBase64", Value::from("YWJj")),
            ("recommended", Value::Bool(false)),
            ("autoLoadCloud", Value::Bool(true)),
        ]));
        let inferred = finalize_publish_params(from_file, Some(&package_doc)).expect("inferred from package");
        assert_eq!(
            inferred,
            json!({
                "kind": "template",
                "id": "starter",
                "version": "2.1.0",
                "name": "Starter",
                "description": "Clean layout",
                "artifactBase64": "YWJj",
                "recommended": false,
                "autoLoadCloud": true,
            })
        );

        let update = build_update_params(&Value::record([
            ("kind", Value::from("mcp")),
            ("id", Value::from("linear")),
            ("version", Value::from("1.0.0")),
            ("recommended", Value::Bool(true)),
            ("auto_load_cloud", Value::Bool(false)),
        ]))
        .expect("valid update");
        assert_eq!(
            update,
            json!({
                "kind": "mcp",
                "id": "linear",
                "version": "1.0.0",
                "recommended": true,
                "autoLoadCloud": false,
            })
        );

        let install = build_install_params(&Value::record([
            ("orgId", Value::from("org_2")),
            ("kind", Value::from("theme")),
            ("id", Value::from("nord")),
            ("version", Value::from("0.4.0")),
        ]))
        .expect("valid install");
        assert_eq!(install, json!({ "orgId": "org_2", "kind": "theme", "id": "nord", "version": "0.4.0" }));
    }

    #[test]
    fn rpc_response_normalization() {
        let key = signing_key_value(&json!({
            "key": "k1",
            "fingerprint": "aa bb cc dd",
            "label": "Ada Mac",
            "addedBy": "user_ada",
            "createdAt": 1700000000,
            "revokedAt": 1700000100,
            "revokedBy": "user_admin"
        }));
        assert_eq!(key.field("key").map(text).as_deref(), Some("k1"));
        assert_eq!(key.field("added_by").map(text).as_deref(), Some("user_ada"));
        assert_eq!(key.field("created_at").and_then(Value::as_f64), Some(1700000000.0));
        assert_eq!(key.field("revoked_at").and_then(Value::as_f64), Some(1700000100.0));
        assert_eq!(key.field("revoked_by").map(text).as_deref(), Some("user_admin"));

        // Revoked signer forces org_verified = false even if JSON had true
        let item = catalog_item_value(&json!({
            "kind": "plugin",
            "id": "focus",
            "version": "1.0.0",
            "name": "Focus",
            "description": "Focus timer",
            "sha256": "deadbeef",
            "r2Key": "org-catalog/org_1/plugin/focus/1.0.0",
            "signingKey": "k1",
            "signerFingerprint": "aa bb",
            "signerLabel": "Ada Mac",
            "signerRevoked": true,
            "orgVerified": true,
            "signature": "sig1",
            "recommended": true,
            "autoLoadCloud": true,
            "publishedBy": "user_ada",
            "publishedAt": 1700000050
        }));
        fn bool_val(v: &Value) -> Option<bool> {
            match v {
                Value::Bool(b) => Some(*b),
                _ => None,
            }
        }
        assert_eq!(item.field("signer_revoked").and_then(bool_val), Some(true));
        assert_eq!(item.field("org_verified").and_then(bool_val), Some(false));
        assert_eq!(item.field("auto_load_cloud").and_then(bool_val), Some(true));

        let mcp_res = install_result_value(&json!({
            "kind": "mcp",
            "id": "linear",
            "version": "1.0.0",
            "requiresConsent": true,
            "status": "pending",
            "orgVerified": true,
            "requestId": "req_42"
        }));
        assert_eq!(mcp_res.field("requires_consent").and_then(bool_val), Some(true));
        assert_eq!(mcp_res.field("request_id").map(text).as_deref(), Some("req_42"));
        assert!(matches!(mcp_res.field("theme_id"), Some(Value::Nil)));
    }

    #[test]
    fn error_mapping_covers_all_org_catalog_codes() {
        assert_eq!(map_error("unknown method OrgCatalogList"), "outdated");
        assert_eq!(map_error("step_up_required: please verify"), "step_up_required");
        assert_eq!(map_error("tampered_signature"), "tampered_signature");
        assert_eq!(map_error("revoked_signing_key"), "revoked_signing_key");
        assert_eq!(map_error("untrusted_signing_key"), "untrusted_signing_key");
        assert_eq!(map_error("sha256_mismatch"), "sha256_mismatch");
        assert_eq!(map_error("key_revoked"), "key_revoked");
        assert_eq!(map_error("key_exists"), "key_exists");
        assert_eq!(map_error("unknown_key"), "unknown_key");
        assert_eq!(map_error("membership_revoked"), "membership_revoked");
        assert_eq!(map_error("Forbidden: admin required"), "forbidden");
        assert_eq!(map_error("not_allowed"), "forbidden");
        assert_eq!(map_error("offline"), "offline");
        assert_eq!(map_error("unexpected"), "failed");
    }

    #[test]
    fn preview_refuses_all_org_catalog_actions() {
        use crate::plugins::preview;
        preview::set(Some(preview::Preview { id: "agent".into(), name: "Agent".into() }));
        for action in [
            READ_LIST_KEYS_ACTION,
            READ_LIST_ACTION,
            READ_INSPECT_ACTION,
            "org_catalog.add_key",
            "org_catalog.revoke_key",
            "org_catalog.publish",
            "org_catalog.update",
            "org_catalog.delete",
            "org_catalog.install",
            "org_catalog.cancel_step_up",
        ] {
            assert!(preview::refuse(action).is_err(), "expected preview refusal for {action}");
        }
        preview::set(None);
        for action in [
            READ_LIST_KEYS_ACTION,
            READ_LIST_ACTION,
            READ_INSPECT_ACTION,
            "org_catalog.add_key",
            "org_catalog.install",
        ] {
            assert!(preview::refuse(action).is_ok(), "expected allowed outside preview for {action}");
        }
    }
}
