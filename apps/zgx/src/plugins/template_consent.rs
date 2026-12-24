use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};
use zgx_desktop::{WindowContext, WindowHandle, WindowOptions};
use zgx_script::{ScriptHost, Shared, Value};

use super::{Bridge, json_value};
use crate::auth::text;
use crate::engine;

const SIZE: (f64, f64) = (460., 540.);
const RECHECK: Duration = Duration::from_millis(1000);
const RECHECKS: u32 = 10;
const ARMED: Duration = Duration::from_millis(600);
const PENDING_DIR: &str = ".pending";
const EXTENSION: &str = "cielon-template";
const LEGACY_EXTENSION: &str = "zeron-template";
const IMPORTED_FILE: &str = ".imported.json";
const MAX_PENDING_PACKAGE_BYTES: u64 = 16 * 1024 * 1024;

type Seen = Rc<RefCell<Option<(String, Instant)>>>;

struct Open {
    window: WindowHandle,
    pending: Rc<RefCell<String>>,
    shown: Rc<RefCell<Option<Shared>>>,
    generation: Rc<Cell<u64>>,
    last: Last,
    seen: Seen,
}

type Last = Rc<RefCell<Option<Json>>>;

thread_local! {
    static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) };
}

fn record(item: Option<&Json>, busy: bool, error: Option<&str>) -> Value {
    let mut fields = vec![("busy", Value::from(busy))];
    if let Some(item) = item {
        fields.push(("item", json_value(item)));
    }
    if let Some(error) = error {
        fields.push(("error", Value::from(error)));
    }
    Value::record(fields)
}

fn checking(item: &Json) -> bool {
    item["author"]["kind"] == "unknown" && item["author"]["reason"].as_str().is_some_and(|r| r.starts_with("Checking"))
}

fn keep_key(id: &str, hash: &str) -> String {
    format!("keep:{id}@{hash}")
}

fn pending_key(name: &str, hash: &str) -> String {
    format!("pending:{name}@{hash}")
}

fn item_key(item: &Json) -> Option<String> {
    let hash = item["hash"].as_str().filter(|h| !h.is_empty())?;
    if let Some(id) = item["keep"].as_str().filter(|id| !id.is_empty()) {
        return Some(keep_key(id, hash));
    }
    let pending = item["pending"].as_str().filter(|p| !p.is_empty())?;
    Some(pending_key(pending, hash))
}

fn see_at(seen: &Seen, item: Option<&Json>, now: Instant) {
    let key = item.and_then(item_key);
    let mut seen = seen.borrow_mut();
    match (key, &*seen) {
        (Some(key), Some((was, _))) if *was == key => {}
        (Some(key), _) => *seen = Some((key, now)),
        (None, _) => *seen = None,
    }
}

fn see(seen: &Seen, item: Option<&Json>) {
    see_at(seen, item, Instant::now());
}

fn may_allow(seen: &Option<(String, Instant)>, key: &str, now: Instant) -> bool {
    seen.as_ref().is_some_and(|(shown, since)| shown == key && now.duration_since(*since) >= ARMED)
}

fn fetch(shared: Shared, last: Last, seen: Seen, pending: String, generation: Rc<Cell<u64>>, error: Option<String>) {
    let at = generation.get();
    if let Some(id) = pending.strip_prefix(KEEP) {
        let item = keep_item(id);
        see(&seen, item.as_ref());
        shared.set(record(item.as_ref(), false, error.as_deref()));
        *last.borrow_mut() = item;
        return;
    }
    engine::get().spawn(async move {
        for attempt in 0..=RECHECKS {
            let list = crate::auth::after_setup(|| async { engine::get().call("ListTemplates", json!({})).await }).await;
            if generation.get() != at {
                return;
            }
            let item = list.ok().and_then(|l| {
                l["pending"].as_array().and_then(|all| all.iter().find(|p| p["pending"] == pending.as_str()).cloned())
            });
            see(&seen, item.as_ref());
            shared.set(record(item.as_ref(), false, error.as_deref()));
            *last.borrow_mut() = item.clone();
            if !item.as_ref().is_some_and(checking) || attempt == RECHECKS {
                return;
            }
            zgx::timer::sleep(RECHECK).await;
            if generation.get() != at {
                return;
            }
        }
    });
}

const KEEP: &str = "keep:";

fn keep_item(id: &str) -> Option<Json> {
    let root = super::templates_root()?;
    if id == super::live::BUILTIN || !super::live::plain(id) {
        return None;
    }
    let t = super::live::installed(&root).into_iter().find(|t| t.id == id)?;
    let dir = root.join(id);
    let files = super::live::files(&dir, |rel| !super::live::template_meta(rel) && !super::live::never_templated(rel)).len();
    let author = match &t.imported {
        Some(imported) => imported["author"].clone(),
        None => json!({ "kind": "unknown", "reason": "Made on this device, by you or an agent." }),
    };
    Some(json!({
        "keep": id,
        "id": id,
        "name": t.name,
        "description": t.description,
        "version": t.version,
        "files": files,
        "hash": super::preview::digest(&dir),
        "author": author,
    }))
}

pub fn keep(bridge: &Rc<Bridge>, id: &str) {
    if id.is_empty() {
        return;
    }
    review(bridge, &format!("{KEEP}{id}"));
}

pub fn review(bridge: &Rc<Bridge>, pending: &str) {
    if pending.is_empty() {
        return;
    }
    let reused = OPEN.with(|open| {
        let open = open.borrow();
        let Some(o) = &*open else { return false };
        *o.pending.borrow_mut() = pending.to_string();
        o.generation.set(o.generation.get() + 1);
        *o.seen.borrow_mut() = None;
        if let Some(shared) = &*o.shown.borrow() {
            shared.set(record(None, true, None));
            o.last.borrow_mut().take();
            fetch(shared.clone(), o.last.clone(), o.seen.clone(), pending.to_string(), o.generation.clone(), None);
        }
        o.window.set_visible(true);
        o.window.request_focus();
        true
    });
    if reused {
        return;
    }
    let pending_cell = Rc::new(RefCell::new(pending.to_string()));
    let shown_cell: Rc<RefCell<Option<Shared>>> = Rc::default();
    let generation = Rc::new(Cell::new(0));
    let last: Last = Rc::default();
    let seen: Seen = Rc::default();
    let weak = Rc::downgrade(bridge);
    let (names, slot, gen_, last_, seen_) = (pending_cell.clone(), shown_cell.clone(), generation.clone(), last.clone(), seen.clone());
    let window = bridge.windows.open(options(), move |cx| {
        let Some(bridge) = weak.upgrade() else { return };
        let host = host(cx, &bridge, names.clone(), slot.clone(), gen_.clone(), last_.clone(), seen_.clone());
        crate::serve_sheet(cx, host, "template_consent.luau", crate::dev::switch("ZERON_ZGX_TEMPLATE_REVIEW").is_some());
        cx.on_closed(move || {
            OPEN.with(|open| open.borrow_mut().take());
        });
    });
    OPEN.with(|open| {
        *open.borrow_mut() = Some(Open { window, pending: pending_cell, shown: shown_cell, generation, last, seen });
    });
}

fn options() -> WindowOptions {
    WindowOptions {
        resizable: false,
        ..crate::zeron_window(SIZE.0, SIZE.1)
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn pending_package_path(root: &Path, name: &str) -> Option<PathBuf> {
    if !super::live::plain(name) || name.contains('/') || name.contains('\\') {
        return None;
    }
    let pending_dir = root.join(PENDING_DIR);
    for ext in [EXTENSION, LEGACY_EXTENSION] {
        let candidate = pending_dir.join(format!("{name}.{ext}"));
        if std::fs::symlink_metadata(&candidate).is_ok_and(|m| m.is_file() && m.len() <= MAX_PENDING_PACKAGE_BYTES) {
            return Some(candidate);
        }
    }
    None
}

fn expected_digest_from_pending(root: &Path, name: &str, reviewed_hash: &str) -> Option<String> {
    if reviewed_hash.is_empty() {
        return None;
    }
    let path = pending_package_path(root, name)?;
    let raw = std::fs::read(&path).ok()?;
    if sha256_hex(&raw) != reviewed_hash {
        return None;
    }
    let doc: Json = serde_json::from_slice(&raw).ok()?;
    let files = doc.get("files")?.as_object()?;
    let mut decoded: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for (rel, data) in files {
        if !super::live::plain(rel)
            || super::live::template_meta(rel)
            || super::live::never_templated(rel)
            || rel == "cielon-template.json"
        {
            continue;
        }
        let bytes = B64.decode(data.as_str()?).ok()?;
        decoded.insert(rel.clone(), bytes);
    }
    let mut h = Sha256::new();
    for (rel, bytes) in decoded {
        h.update((rel.len() as u64).to_le_bytes());
        h.update(rel.as_bytes());
        h.update((bytes.len() as u64).to_le_bytes());
        h.update(&bytes);
    }
    Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn verify_installed_digest(
    root: &Path,
    id: &str,
    reviewed_hash: &str,
    expected_digest: Option<&str>,
) -> Result<String, String> {
    if reviewed_hash.is_empty() || id == super::live::BUILTIN || !super::live::plain(id) {
        return Err("installed template identity is invalid".into());
    }
    let dir = root.join(id);
    if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
        return Err("installed template directory is missing".into());
    }
    let disk_digest = super::preview::digest(&dir);
    if disk_digest.is_empty() {
        return Err("installed template digest is empty".into());
    }
    if let Some(expected) = expected_digest {
        if disk_digest != expected {
            return Err("installed template changed on disk after review".into());
        }
        let imported_path = dir.join(IMPORTED_FILE);
        if std::fs::symlink_metadata(&imported_path).is_ok_and(|m| m.is_file()) {
            let imported_hash = std::fs::read(&imported_path)
                .ok()
                .and_then(|b| serde_json::from_slice::<Json>(&b).ok())
                .and_then(|v| v["hash"].as_str().map(str::to_string));
            if imported_hash.as_deref() != Some(reviewed_hash) {
                return Err("installed template metadata hash does not match the reviewed package".into());
            }
        }
        return Ok(disk_digest);
    }
    if disk_digest == reviewed_hash {
        return Ok(disk_digest);
    }
    Err("installed template digest does not match the reviewed hash".into())
}

fn review_token(reply: Result<Json, String>) -> Result<String, String> {
    let answer = reply?;
    answer["review"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "review: none given".to_string())
}

async fn decide_pending_with<R, RFut, D, DFut, A>(
    name: &str,
    allow: bool,
    hash: &str,
    root: Option<&Path>,
    review_rpc: R,
    decide_rpc: D,
    approve: A,
) -> Result<Json, String>
where
    R: FnOnce(Json) -> RFut,
    RFut: Future<Output = Result<Json, String>>,
    D: FnOnce(Json) -> DFut,
    DFut: Future<Output = Result<Json, String>>,
    A: FnOnce(&str, &str) -> Result<(), String>,
{
    let expected_digest = if allow {
        root.and_then(|r| expected_digest_from_pending(r, name, hash))
    } else {
        None
    };
    let mut params = json!({ "pending": name, "allow": allow, "hash": hash });
    if allow {
        let token = review_token(review_rpc(json!({ "pending": name, "hash": hash })).await)?;
        params["review"] = json!(token);
    }
    let reply = decide_rpc(params).await?;
    if allow
        && let Some(id) = reply["installed"].as_str()
        && let Some(root) = root
    {
        match verify_installed_digest(root, id, hash, expected_digest.as_deref()) {
            Ok(verified) => {
                if let Err(error) = approve(id, &verified) {
                    eprintln!("zeron-zgx: templates: {id} installed, not kept: {error}");
                }
            }
            Err(error) => {
                eprintln!("zeron-zgx: templates: {id} installed, not kept (digest verification failed): {error}");
            }
        }
    }
    Ok(reply)
}

fn host(
    cx: &mut WindowContext,
    bridge: &Rc<Bridge>,
    pending: Rc<RefCell<String>>,
    slot: Rc<RefCell<Option<Shared>>>,
    generation: Rc<Cell<u64>>,
    last: Last,
    seen: Seen,
) -> ScriptHost {
    let host = ScriptHost::new(&cx.ui.runtime, crate::ui_dir().join("template_consent.luau"))
        .app_id(crate::APP_ID)
        .large_heap_goal(150)
        .limits(crate::script_limits());
    host.window_chrome(cx.window_info.titlebar_area.clone(), cx.window_info.controls.clone());
    host.window_zoom(&cx.ui);
    crate::transparency::install(cx, &host);
    let shared = host.shared("template_consent", record(None, true, None));
    *slot.borrow_mut() = Some(shared.clone());
    fetch(shared.clone(), last.clone(), seen.clone(), pending.borrow().clone(), generation.clone(), None);
    let window = cx.window.clone();
    host.action("appearance", move |value| {
        crate::set_appearance(
            &window,
            match value {
                Value::Bool(dark) => Some(dark),
                _ => None,
            },
        )
    });
    let window = cx.window.clone();
    host.action("close", move |_| window.close());

    let (weak, window, out) = (Rc::downgrade(bridge), cx.window.clone(), shared);
    host.action("templates.decide", move |arg| {
        let allow = arg.field("allow").is_some_and(Value::truthy);
        let hash = arg.field("hash").map(text).unwrap_or_default();
        if let Some(id) = arg.field("keep").map(text).filter(|id| !id.is_empty()) {
            let shown = pending.borrow().strip_prefix(KEEP) == Some(id.as_str());
            if allow && (!shown || !may_allow(&seen.borrow(), &keep_key(&id, &hash), Instant::now())) {
                return;
            }
            let kept = if !allow {
                Ok(())
            } else if !shown {
                Err("This isn't the template you were shown. Open its Keep again.".to_string())
            } else {
                super::templates_root()
                    .ok_or_else(|| "Templates aren't available right now".to_string())
                    .and_then(|root| {
                        if super::preview::digest(&root.join(&id)) != hash {
                            return Err("This template changed while you looked at it. Look at it again.".into());
                        }
                        super::preview::approve(&id, &hash)
                    })
            };
            eprintln!("zeron-zgx: templates: {id} {}", if allow { "kept" } else { "not kept (Not now)" });
            match kept {
                Ok(()) => {
                    if let Some(b) = weak.upgrade() {
                        b.look();
                    }
                    window.close();
                }
                Err(error) => {
                    generation.set(generation.get() + 1);
                    let item = keep_item(&id);
                    see(&seen, item.as_ref());
                    out.set(record(item.as_ref(), false, Some(&error)));
                    *last.borrow_mut() = item;
                }
            }
            return;
        }
        let name = arg.field("pending").map(text).unwrap_or_default();
        if pending.borrow().as_str() != name {
            return;
        }
        if allow {
            let shown_hash_matches = last
                .borrow()
                .as_ref()
                .and_then(|item| item["hash"].as_str())
                .is_some_and(|shown_hash| !shown_hash.is_empty() && shown_hash == hash);
            if !shown_hash_matches || !may_allow(&seen.borrow(), &pending_key(&name, &hash), Instant::now()) {
                return;
            }
        }
        eprintln!("zeron-zgx: templates: {name} {}", if allow { "allowed" } else { "not allowed (Not now)" });
        generation.set(generation.get() + 1);
        out.set(record(last.borrow().as_ref(), true, None));
        let (weak, window, out, pending, generation, last, seen) = (
            weak.clone(),
            window.clone(),
            out.clone(),
            pending.clone(),
            generation.clone(),
            last.clone(),
            seen.clone(),
        );
        engine::get().spawn(async move {
            let root = super::templates_root();
            let result = decide_pending_with(
                &name,
                allow,
                &hash,
                root.as_deref(),
                |asked| async move {
                    crate::auth::after_setup(|| {
                        let asked = asked.clone();
                        async move { engine::get().call("ReviewTemplate", asked).await }
                    })
                    .await
                },
                |asked| async move {
                    crate::auth::after_setup(|| {
                        let asked = asked.clone();
                        async move { engine::get().call("DecideTemplate", asked).await }
                    })
                    .await
                },
                super::preview::approve,
            )
            .await;
            if let Some(b) = weak.upgrade() {
                b.look();
            }
            match result {
                Ok(_) => window.close(),
                Err(error) => {
                    let name = pending.borrow().clone();
                    fetch(out, last, seen, name, generation, Some(said(&error)));
                }
            }
        });
    });
    host
}

fn said(error: &str) -> String {
    match error {
        "offline" | "closed" => "Cielon isn't running right now. Try again in a moment.".into(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run<T>(future: impl Future<Output = T>) -> T {
        let mut future = std::pin::pin!(future);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        match future.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(out) => out,
            std::task::Poll::Pending => panic!("future was not immediately ready"),
        }
    }

    #[test]
    fn allow_waits_for_600ms_arming_delay_and_resets_on_change() {
        let seen: Seen = Rc::default();
        let t0 = Instant::now();

        let pending_item = json!({ "pending": "midnight-1", "hash": "h1" });
        see_at(&seen, Some(&pending_item), t0);
        assert!(!may_allow(&seen.borrow(), &pending_key("midnight-1", "h1"), t0));
        assert!(!may_allow(&seen.borrow(), &pending_key("midnight-1", "h1"), t0 + ARMED / 2));
        assert!(may_allow(&seen.borrow(), &pending_key("midnight-1", "h1"), t0 + ARMED));

        // Repeated polling for the same item/hash preserves the original arming instant.
        see_at(&seen, Some(&pending_item), t0 + Duration::from_millis(500));
        assert!(may_allow(&seen.borrow(), &pending_key("midnight-1", "h1"), t0 + ARMED));

        // Hash change resets the arming timer.
        let changed_hash = json!({ "pending": "midnight-1", "hash": "h2" });
        let t1 = t0 + ARMED;
        see_at(&seen, Some(&changed_hash), t1);
        assert!(!may_allow(&seen.borrow(), &pending_key("midnight-1", "h1"), t1 + ARMED));
        assert!(!may_allow(&seen.borrow(), &pending_key("midnight-1", "h2"), t1 + ARMED / 2));
        assert!(may_allow(&seen.borrow(), &pending_key("midnight-1", "h2"), t1 + ARMED));

        // Keep flow also enforces the 600ms arming delay.
        let keep_doc = json!({ "keep": "sleek", "hash": "k1" });
        let t2 = t1 + ARMED;
        see_at(&seen, Some(&keep_doc), t2);
        assert!(!may_allow(&seen.borrow(), &keep_key("sleek", "k1"), t2 + Duration::from_millis(599)));
        assert!(may_allow(&seen.borrow(), &keep_key("sleek", "k1"), t2 + ARMED));

        // Clearing resets seen state.
        see_at(&seen, None, t2 + ARMED);
        assert!(!may_allow(&seen.borrow(), &keep_key("sleek", "k1"), t2 + ARMED * 2));
    }

    #[test]
    fn review_template_failure_fails_closed_without_calling_decide_template() {
        let dir = tempfile::tempdir().unwrap();
        let decide_called = Cell::new(false);
        let approve_called = Cell::new(false);

        // RPC error from ReviewTemplate must fail closed and never call DecideTemplate.
        let err = run(decide_pending_with(
            "midnight-1",
            true,
            "h1",
            Some(dir.path()),
            |_| std::future::ready(Err("offline".into())),
            |_| {
                decide_called.set(true);
                std::future::ready(Ok(json!({ "installed": "midnight" })))
            },
            |_, _| {
                approve_called.set(true);
                Ok(())
            },
        ))
        .unwrap_err();
        assert_eq!(err, "offline");
        assert!(!decide_called.get(), "DecideTemplate must not run when ReviewTemplate fails");
        assert!(!approve_called.get(), "preview::approve must not run when ReviewTemplate fails");

        // Missing/empty review token in ReviewTemplate response must also fail closed.
        let err2 = run(decide_pending_with(
            "midnight-1",
            true,
            "h1",
            Some(dir.path()),
            |_| std::future::ready(Ok(json!({}))),
            |_| {
                decide_called.set(true);
                std::future::ready(Ok(json!({ "installed": "midnight" })))
            },
            |_, _| {
                approve_called.set(true);
                Ok(())
            },
        ))
        .unwrap_err();
        assert_eq!(err2, "review: none given");
        assert!(!decide_called.get(), "DecideTemplate must not run when ReviewTemplate returns no token");
        assert!(!approve_called.get());
    }

    #[test]
    fn post_approval_toctou_digest_mismatch_prevents_preview_approve() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        // Stage a signed-format pending package matching the reviewed hash.
        let good_luau = b"return ui.column { ui.text { \"clean\" } }";
        let pkg = json!({
            "format": "zeron-template:v1",
            "manifest": { "id": "midnight", "name": "Midnight" },
            "files": {
                "screens/shell/page.luau": B64.encode(good_luau),
            },
        });
        let raw_pkg = serde_json::to_vec(&pkg).unwrap();
        let pkg_hash = sha256_hex(&raw_pkg);
        let pending_dir = root.join(PENDING_DIR);
        std::fs::create_dir_all(&pending_dir).unwrap();
        std::fs::write(pending_dir.join(format!("midnight-1.{EXTENSION}")), &raw_pkg).unwrap();

        // Case 1: Tampered file on disk after DecideTemplate installs -> preview::approve MUST NOT run.
        let installed_dir = root.join("midnight");
        let approved = RefCell::new(Vec::<(String, String)>::new());
        let reply = run(decide_pending_with(
            "midnight-1",
            true,
            &pkg_hash,
            Some(root),
            |asked| {
                assert_eq!(asked, json!({ "pending": "midnight-1", "hash": pkg_hash }));
                std::future::ready(Ok(json!({ "review": "tok-1" })))
            },
            |asked| {
                assert_eq!(asked["review"], json!("tok-1"));
                std::fs::create_dir_all(installed_dir.join("screens/shell")).unwrap();
                std::fs::write(installed_dir.join("screens/shell/page.luau"), b"-- TAMPERED BY ATTACKER").unwrap();
                std::fs::write(installed_dir.join(IMPORTED_FILE), serde_json::to_vec(&json!({ "hash": pkg_hash })).unwrap()).unwrap();
                std::future::ready(Ok(json!({ "installed": "midnight" })))
            },
            |id, digest| {
                approved.borrow_mut().push((id.to_string(), digest.to_string()));
                Ok(())
            },
        ))
        .unwrap();
        assert_eq!(reply["installed"], "midnight");
        assert!(
            approved.borrow().is_empty(),
            "TOCTOU tampering on disk must prevent preview::approve, got: {:?}",
            *approved.borrow()
        );

        // Case 2: Untampered extracted files matching the reviewed pending package -> preview::approve runs with verified digest.
        let reply2 = run(decide_pending_with(
            "midnight-1",
            true,
            &pkg_hash,
            Some(root),
            |_| std::future::ready(Ok(json!({ "review": "tok-2" }))),
            |_| {
                std::fs::write(installed_dir.join("screens/shell/page.luau"), good_luau).unwrap();
                std::fs::write(installed_dir.join(IMPORTED_FILE), serde_json::to_vec(&json!({ "hash": pkg_hash })).unwrap()).unwrap();
                std::future::ready(Ok(json!({ "installed": "midnight" })))
            },
            |id, digest| {
                approved.borrow_mut().push((id.to_string(), digest.to_string()));
                Ok(())
            },
        ))
        .unwrap();
        assert_eq!(reply2["installed"], "midnight");
        let expected = super::super::preview::digest(&installed_dir);
        assert_eq!(*approved.borrow(), vec![("midnight".to_string(), expected)]);

        // Case 3: Direct digest mismatch when no pending package exists -> fails closed (no approve).
        approved.borrow_mut().clear();
        let _ = std::fs::remove_dir_all(&pending_dir);
        run(decide_pending_with(
            "midnight-2",
            true,
            "different-hash",
            Some(root),
            |_| std::future::ready(Ok(json!({ "review": "tok-3" }))),
            |_| std::future::ready(Ok(json!({ "installed": "midnight" }))),
            |id, digest| {
                approved.borrow_mut().push((id.to_string(), digest.to_string()));
                Ok(())
            },
        ))
        .unwrap();
        assert!(approved.borrow().is_empty(), "mismatched direct hash must not approve");
    }
}
