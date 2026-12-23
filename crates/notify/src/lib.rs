#![allow(unexpected_cfgs)]


pub mod links;
#[cfg(windows)]
mod windows;

use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;
use std::sync::Mutex;
#[cfg(windows)]
use std::sync::OnceLock;

const DISABLE_ENV: &str = "CIELON_DISABLE_NOTIFICATIONS";
const LEGACY_DISABLE_ENV: &str = "ZERON_DISABLE_NOTIFICATIONS";

pub const AGENT_UPDATES_TARGET: &str = "__zeron_agent_updates__";
pub const MAX_NOTIFICATION_ID_LEN: usize = 128;

pub const LINK_PREFIX: &str = "cielon://notification/";
const LEGACY_LINK_PREFIX: &str = "zeron://notification/";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationTarget {
    pub chat_id: String,
    pub comment_id: Option<String>,
    pub message_id: Option<String>,
    pub org_id: Option<String>,
}

fn clean_optional_id(value: Option<&str>) -> Option<&str> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= MAX_NOTIFICATION_ID_LEN)
}

pub fn encode_notification_target(target: &NotificationTarget) -> String {
    let chat = links::encode_component(&target.chat_id);
    let mut params: Vec<(&str, &str)> = Vec::new();
    if let Some(comment) = clean_optional_id(target.comment_id.as_deref()) {
        params.push(("comment", comment));
    }
    if let Some(message) = clean_optional_id(target.message_id.as_deref()) {
        params.push(("message", message));
    }
    if let Some(org) = clean_optional_id(target.org_id.as_deref()) {
        params.push(("org", org));
    }
    if params.is_empty() {
        return chat;
    }
    let mut out = format!("{chat}?");
    for (idx, (key, value)) in params.into_iter().enumerate() {
        if idx > 0 {
            out.push('&');
        }
        out.push_str(key);
        out.push('=');
        out.push_str(&links::encode_component(value));
    }
    out
}

pub fn parse_notification_target(raw: &str) -> Option<NotificationTarget> {
    if raw.is_empty() {
        return None;
    }
    let (raw_chat, query) = match raw.split_once('?') {
        Some((chat, q)) => (chat, Some(q)),
        None => (raw, None),
    };
    if raw_chat.is_empty() || raw_chat.contains('/') {
        return None;
    }
    let chat_id = links::decode_component(raw_chat).ok()?;
    if chat_id.is_empty() {
        return None;
    }
    let mut comment_id: Option<String> = None;
    let mut message_id: Option<String> = None;
    let mut org_id: Option<String> = None;
    if let Some(query) = query {
        for part in query.split('&') {
            let Some((key, val)) = part.split_once('=') else {
                continue;
            };
            match key {
                "comment" => {
                    let decoded = links::decode_component(val).ok()?;
                    if let Some(clean) = clean_optional_id(Some(&decoded)) {
                        comment_id = Some(clean.to_owned());
                    }
                }
                "message" => {
                    let decoded = links::decode_component(val).ok()?;
                    if let Some(clean) = clean_optional_id(Some(&decoded)) {
                        message_id = Some(clean.to_owned());
                    }
                }
                "org" => {
                    let decoded = links::decode_component(val).ok()?;
                    let clean = clean_optional_id(Some(&decoded))?;
                    org_id = Some(clean.to_owned());
                }
                _ => {}
            }
        }
    }
    Some(NotificationTarget {
        chat_id,
        comment_id,
        message_id,
        org_id,
    })
}

pub fn link(target: &str) -> String {
    format!("{LINK_PREFIX}{target}")
}

pub fn link_target(url: &str) -> Option<&str> {
    url.strip_prefix(LINK_PREFIX)
        .or_else(|| url.strip_prefix(LEGACY_LINK_PREFIX))
        .filter(|target| !target.is_empty())
}

type ClickHandler = Box<dyn Fn(String) + Send>;

static CLICK: Mutex<Option<ClickHandler>> = Mutex::new(None);

pub fn post(title: &str, body: &str, target: Option<&str>) {
    if std::env::var_os(DISABLE_ENV).is_some() || std::env::var_os(LEGACY_DISABLE_ENV).is_some() {
        return;
    }
    post_impl(title, body, target);
}

pub fn on_click(handler: impl Fn(String) + Send + 'static) {
    *CLICK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Box::new(handler));
    #[cfg(target_os = "macos")]
    on_main(|| unsafe { macos::install_delegate() });
}

#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
fn clicked(target: String) {
    if let Some(handler) = CLICK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
    {
        handler(target);
    }
}

#[cfg(windows)]
static APP_BUNDLE_ID: OnceLock<String> = OnceLock::new();
#[cfg(windows)]
static APP_ICON_PATH: OnceLock<PathBuf> = OnceLock::new();

pub fn set_app_bundle_id(id: &str) {
    let cleaned = id.replace('\0', "").trim().to_owned();
    if cleaned.is_empty() {
        return;
    }
    #[cfg(target_os = "macos")]
    {
        let _ = macos::APP_BUNDLE_ID.set(cleaned.clone());
    }
    #[cfg(windows)]
    {
        if !cleaned.contains(['\\', '/']) {
            let _ = APP_BUNDLE_ID.set(cleaned.clone());
            windows::set_process_aumid(&cleaned);
        }
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = cleaned;
}

pub fn set_app_icon_path(path: &Path) {
    #[cfg(windows)]
    if !path.as_os_str().is_empty() {
        let _ = APP_ICON_PATH.set(path.to_path_buf());
    }
    #[cfg(not(windows))]
    let _ = path;
}

#[cfg(windows)]
pub(crate) fn current_app_bundle_id() -> &'static str {
    windows_toast::resolve_aumid(APP_BUNDLE_ID.get().map(String::as_str))
}

#[cfg(windows)]
pub(crate) fn current_app_icon_path() -> Option<PathBuf> {
    APP_ICON_PATH.get().cloned()
}

#[cfg(any(windows, test))]
mod windows_toast {
    use std::path::{Path, PathBuf};

    pub(crate) const DEFAULT_AUMID: &str = "dev.cielon.app";

    pub(crate) fn resolve_aumid(configured: Option<&str>) -> &str {
        configured
            .map(str::trim)
            .filter(|id| !id.is_empty() && !id.contains(['\\', '/']))
            .unwrap_or(DEFAULT_AUMID)
    }

    pub(crate) fn should_use_protocol_activation(aumid: &str, protocol_registered: bool) -> bool {
        !aumid.ends_with(".community") && protocol_registered
    }

    pub(crate) fn resolve_icon_uri_path(path: &Path) -> Option<PathBuf> {
        let ext = path.extension().and_then(|e| e.to_str())?;
        if ext.eq_ignore_ascii_case("ico") || ext.eq_ignore_ascii_case("png") {
            Some(path.to_path_buf())
        } else if ext.eq_ignore_ascii_case("exe") {
            Some(path.with_file_name("cielon.ico"))
        } else {
            None
        }
    }

    pub(crate) fn strip_verbatim_windows_path(raw: &str) -> String {
        if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{rest}")
        } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
            rest.to_owned()
        } else {
            raw.to_owned()
        }
    }

    pub(crate) fn display_name_for_aumid(aumid: &str) -> &'static str {
        if aumid.ends_with(".community") {
            "Cielon Community"
        } else {
            "Cielon"
        }
    }

    pub(crate) fn aumid_registry_subkey(aumid: &str) -> String {
        format!(r"Software\Classes\AppUserModelId\{aumid}")
    }

    pub(crate) fn strip_xml_control_chars(text: &str) -> String {
        text.chars()
            .filter(|&c| {
                !matches!(
                    c,
                    '\u{0000}'..='\u{0008}'
                        | '\u{000B}'
                        | '\u{000C}'
                        | '\u{000E}'..='\u{001F}'
                        | '\u{FFFE}'
                        | '\u{FFFF}'
                )
            })
            .collect()
    }

    pub(crate) fn xml_escape(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for c in text.chars() {
            match c {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"),
                '\'' => out.push_str("&apos;"),
                _ => out.push(c),
            }
        }
        out
    }

    pub(crate) fn build_toast_xml(
        title: &str,
        body: &str,
        protocol_launch: Option<&str>,
    ) -> String {
        let clean_title = strip_xml_control_chars(title);
        let display_title = if clean_title.is_empty() {
            "Cielon"
        } else {
            clean_title.as_str()
        };
        let clean_body = strip_xml_control_chars(body);
        let open_tag = match protocol_launch {
            Some(url) => {
                let clean_url = strip_xml_control_chars(url);
                format!(
                    r#"<toast activationType="protocol" launch="{}">"#,
                    xml_escape(&clean_url)
                )
            }
            None => "<toast>".to_owned(),
        };
        let title_xml = xml_escape(display_title);
        if clean_body.is_empty() {
            format!(
                r#"{open_tag}<visual><binding template="ToastGeneric"><text>{title_xml}</text></binding></visual></toast>"#
            )
        } else {
            let body_xml = xml_escape(&clean_body);
            format!(
                r#"{open_tag}<visual><binding template="ToastGeneric"><text>{title_xml}</text><text>{body_xml}</text></binding></visual></toast>"#
            )
        }
    }
}

pub fn bundle_id_of(app: &std::path::Path) -> Option<String> {
    let plist = std::fs::read_to_string(app.join("Contents").join("Info.plist")).ok()?;
    let key = plist.find("<key>CFBundleIdentifier</key>")?;
    let rest = &plist[key..];
    let start = rest.find("<string>")? + "<string>".len();
    let end = rest[start..].find("</string>")?;
    Some(rest[start..start + end].trim().to_owned()).filter(|id| !id.is_empty())
}

#[cfg(target_os = "macos")]
fn on_main(work: impl FnOnce() + Send + 'static) {
    use std::ffi::c_void;
    unsafe extern "C" {
        static _dispatch_main_q: c_void;
        fn dispatch_async_f(
            queue: *const c_void,
            context: *mut c_void,
            work: extern "C" fn(*mut c_void),
        );
        fn pthread_main_np() -> i32;
    }
    extern "C" fn trampoline(context: *mut c_void) {
        let work = unsafe { Box::from_raw(context as *mut Box<dyn FnOnce() + Send>) };
        work();
    }
    if unsafe { pthread_main_np() } != 0 {
        work();
        return;
    }
    let boxed: Box<Box<dyn FnOnce() + Send>> = Box::new(Box::new(work));
    unsafe {
        dispatch_async_f(
            &raw const _dispatch_main_q,
            Box::into_raw(boxed) as *mut c_void,
            trampoline,
        );
    }
}

#[cfg(target_os = "macos")]
fn post_impl(title: &str, body: &str, target: Option<&str>) {
    let (title, body, target) = (title.to_owned(), body.to_owned(), target.map(str::to_owned));
    on_main(move || {
        if unsafe { macos::post_user_notification(&title, &body, target.as_deref()) } {
            return;
        }
        tracing::warn!("no notification center for this process; posting through osascript");
        let script = format!(
            "display notification \"{}\" with title \"{}\"",
            applescript_escape(&body),
            applescript_escape(&title),
        );
        std::thread::spawn(move || {
            let result = std::process::Command::new("osascript")
                .args(["-e", &script])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            match result {
                Ok(status) if status.success() => {}
                Ok(status) => tracing::debug!(?status, "osascript notification failed"),
                Err(err) => tracing::debug!(error = %err, "osascript unavailable"),
            }
        });
    });
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{CStr, CString, c_char};
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use objc::declare::ClassDecl;
    use objc::runtime::{BOOL, Class, Imp, Method, Object, Sel, YES};
    use objc::{class, msg_send, sel, sel_impl};

    pub(super) fn load_foundation() -> bool {
        static LOADED: OnceLock<bool> = OnceLock::new();
        *LOADED.get_or_init(|| {
            unsafe extern "C" {
                fn dlopen(path: *const c_char, mode: i32) -> *mut std::ffi::c_void;
            }
            const RTLD_LAZY: i32 = 0x1;
            const RTLD_GLOBAL: i32 = 0x8;
            let path = c"/System/Library/Frameworks/Foundation.framework/Foundation";
            !unsafe { dlopen(path.as_ptr(), RTLD_LAZY | RTLD_GLOBAL) }.is_null()
        })
    }

    const DEFAULT_BUNDLE_ID: &str = "dev.cielon.app";

    pub(super) static APP_BUNDLE_ID: OnceLock<String> = OnceLock::new();

    const TARGET_KEY: &CStr = c"chatId";

    fn app_bundle_id() -> CString {
        let id = APP_BUNDLE_ID
            .get()
            .map(String::as_str)
            .unwrap_or(DEFAULT_BUNDLE_ID);
        CString::new(id).unwrap_or_else(|_| CString::new(DEFAULT_BUNDLE_ID).unwrap())
    }

    unsafe fn ns_string(text: &CStr) -> *mut Object {
        unsafe { msg_send![class!(NSString), stringWithUTF8String: text.as_ptr()] }
    }

    unsafe fn center() -> *mut Object {
        if !load_foundation() {
            return std::ptr::null_mut();
        }
        let Some(center_class) = Class::get("NSUserNotificationCenter") else {
            return std::ptr::null_mut();
        };
        unsafe {
            if APP_BUNDLE_ID.get().is_some() {
                identity::adopt();
            }
            let mut center: *mut Object = msg_send![center_class, defaultUserNotificationCenter];
            if center.is_null() && identity::adopt() {
                center = msg_send![center_class, defaultUserNotificationCenter];
            }
            center
        }
    }

    pub(super) unsafe fn install_delegate() {
        unsafe {
            let center = center();
            if !center.is_null() {
                let _: () = msg_send![center, setDelegate: delegate()];
            }
        }
    }

    pub(super) unsafe fn post_user_notification(
        title: &str,
        body: &str,
        target: Option<&str>,
    ) -> bool {
        let (Ok(title), Ok(body), Ok(target)) = (
            CString::new(title.replace('\0', "")),
            CString::new(body.replace('\0', "")),
            target.map(CString::new).transpose(),
        ) else {
            return false;
        };
        unsafe {
            let center = center();
            if center.is_null() {
                return false;
            }
            let _: () = msg_send![center, setDelegate: delegate()];
            let note: *mut Object = msg_send![class!(NSUserNotification), new];
            let _: () = msg_send![note, setTitle: ns_string(&title)];
            let _: () = msg_send![note, setInformativeText: ns_string(&body)];
            if let Some(target) = target {
                tag_target(note, &target);
            }
            let _: () = msg_send![center, deliverNotification: note];
            let _: () = msg_send![note, release];
        }
        true
    }

    pub(super) unsafe fn tag_target(note: *mut Object, target: &CStr) {
        unsafe {
            let info: *mut Object = msg_send![
                class!(NSDictionary),
                dictionaryWithObject: ns_string(target)
                forKey: ns_string(TARGET_KEY)
            ];
            let _: () = msg_send![note, setUserInfo: info];
        }
    }

    extern "C" fn should_present(
        _this: &Object,
        _sel: Sel,
        _center: *mut Object,
        _notification: *mut Object,
    ) -> BOOL {
        YES
    }

    extern "C" fn did_activate(
        _this: &Object,
        _sel: Sel,
        _center: *mut Object,
        notification: *mut Object,
    ) {
        let target = unsafe {
            let info: *mut Object = msg_send![notification, userInfo];
            if info.is_null() {
                return;
            }
            let value: *mut Object = msg_send![info, objectForKey: ns_string(TARGET_KEY)];
            if value.is_null() {
                return;
            }
            let utf8: *const c_char = msg_send![value, UTF8String];
            if utf8.is_null() {
                return;
            }
            CStr::from_ptr(utf8).to_string_lossy().into_owned()
        };
        super::clicked(target);
    }

    pub(super) fn delegate() -> *mut Object {
        static DELEGATE: OnceLock<usize> = OnceLock::new();
        *DELEGATE.get_or_init(|| unsafe {
            let mut decl = ClassDecl::new("CielonNotifyDelegate", class!(NSObject))
                .expect("CielonNotifyDelegate registered twice");
            decl.add_method(
                sel!(userNotificationCenter:shouldPresentNotification:),
                should_present as extern "C" fn(&Object, Sel, *mut Object, *mut Object) -> BOOL,
            );
            decl.add_method(
                sel!(userNotificationCenter:didActivateNotification:),
                did_activate as extern "C" fn(&Object, Sel, *mut Object, *mut Object),
            );
            let class = decl.register();
            let instance: *mut Object = msg_send![class, new];
            instance as usize
        }) as *mut Object
    }

    mod identity {
        use super::*;

        unsafe extern "C" {
            fn class_getInstanceMethod(cls: *const Class, name: Sel) -> *mut Method;
            fn method_getImplementation(method: *const Method) -> Imp;
            fn method_setImplementation(method: *mut Method, imp: Imp) -> Imp;
        }

        static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

        extern "C" fn bundle_identifier_override(this: &Object, sel: Sel) -> *mut Object {
            unsafe {
                let main: *mut Object = msg_send![class!(NSBundle), mainBundle];
                if std::ptr::eq(this, main) {
                    return ns_string(&app_bundle_id());
                }
                match ORIGINAL.load(Ordering::Relaxed) {
                    0 => std::ptr::null_mut(),
                    imp => {
                        let original: extern "C" fn(&Object, Sel) -> *mut Object =
                            std::mem::transmute(imp);
                        original(this, sel)
                    }
                }
            }
        }

        pub(super) fn adopt() -> bool {
            static ADOPTED: OnceLock<bool> = OnceLock::new();
            *ADOPTED.get_or_init(|| unsafe {
                match Class::get("NSWorkspace") {
                    Some(workspace_class) => {
                        let workspace: *mut Object = msg_send![workspace_class, sharedWorkspace];
                        let url: *mut Object = msg_send![
                            workspace,
                            URLForApplicationWithBundleIdentifier: ns_string(&app_bundle_id())
                        ];
                        if url.is_null() {
                            return false;
                        }
                    }
                    None if APP_BUNDLE_ID.get().is_some() => {}
                    None => return false,
                }
                let method = class_getInstanceMethod(class!(NSBundle), sel!(bundleIdentifier));
                if method.is_null() {
                    return false;
                }
                ORIGINAL.store(method_getImplementation(method) as usize, Ordering::Relaxed);
                let replacement: extern "C" fn(&Object, Sel) -> *mut Object =
                    bundle_identifier_override;
                method_setImplementation(method, std::mem::transmute::<_, Imp>(replacement));
                true
            })
        }
    }
}

#[cfg(any(target_os = "macos", test))]
fn applescript_escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace(['\n', '\r'], " ")
}

#[cfg(target_os = "linux")]
fn post_impl(title: &str, body: &str, _target: Option<&str>) {
    let (title, body) = (title.to_string(), body.to_string());
    std::thread::spawn(move || {
        let result = std::process::Command::new("notify-send")
            .args(["--app-name=Cielon", "--", &title, &body])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        match result {
            Ok(status) if status.success() => {}
            Ok(status) => tracing::debug!(?status, "notify-send failed"),
            Err(err) => tracing::debug!(error = %err, "notify-send unavailable"),
        }
    });
}

#[cfg(windows)]
fn post_impl(title: &str, body: &str, target: Option<&str>) {
    windows::post(title, body, target);
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn post_impl(_title: &str, _body: &str, _target: Option<&str>) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn windows_toast_xml_escapes_strips_controls_and_selects_activation_mode() {
        let protocol = windows_toast::build_toast_xml(
            "Build <ok> & \"done\"",
            "Say 'hi'\u{0000}\u{0007}\u{000B}\u{000C}\u{001F}\u{FFFF}\nnext",
            Some("cielon://notification/chat-1?a=1&b=2"),
        );
        assert_eq!(
            protocol,
            "<toast activationType=\"protocol\" launch=\"cielon://notification/chat-1?a=1&amp;b=2\"><visual><binding template=\"ToastGeneric\"><text>Build &lt;ok&gt; &amp; &quot;done&quot;</text><text>Say &apos;hi&apos;\nnext</text></binding></visual></toast>"
        );

        let in_process = windows_toast::build_toast_xml("Ready", "", None);
        assert_eq!(
            in_process,
            "<toast><visual><binding template=\"ToastGeneric\"><text>Ready</text></binding></visual></toast>"
        );
        assert!(!in_process.contains("activationType"));

        let empty_title = windows_toast::build_toast_xml("\u{0000}\u{0001}", "Body", None);
        assert!(empty_title.contains("<text>Cielon</text><text>Body</text>"));
    }

    #[test]
    fn windows_aumid_resolution_and_display_name() {
        assert_eq!(windows_toast::resolve_aumid(None), "dev.cielon.app");
        assert_eq!(windows_toast::resolve_aumid(Some("  ")), "dev.cielon.app");
        assert_eq!(
            windows_toast::resolve_aumid(Some(r"bad\aumid")),
            "dev.cielon.app"
        );
        assert_eq!(
            windows_toast::resolve_aumid(Some("bad/aumid")),
            "dev.cielon.app"
        );
        assert_eq!(
            windows_toast::resolve_aumid(Some("com.example.cielon")),
            "com.example.cielon"
        );
        assert!(windows_toast::should_use_protocol_activation(
            "dev.cielon.selfhost",
            true
        ));
        assert!(!windows_toast::should_use_protocol_activation(
            "dev.cielon.selfhost",
            false
        ));
        assert!(!windows_toast::should_use_protocol_activation(
            "dev.cielon.community",
            true
        ));
        assert_eq!(
            windows_toast::resolve_icon_uri_path(Path::new("/app/cielon.ico")),
            Some(PathBuf::from("/app/cielon.ico"))
        );
        assert_eq!(
            windows_toast::resolve_icon_uri_path(Path::new("/app/icon.PNG")),
            Some(PathBuf::from("/app/icon.PNG"))
        );
        assert_eq!(
            windows_toast::resolve_icon_uri_path(Path::new("/app/cielon.exe")),
            Some(PathBuf::from("/app/cielon.ico"))
        );
        assert_eq!(
            windows_toast::resolve_icon_uri_path(Path::new("/app/readme.txt")),
            None
        );
        assert_eq!(
            windows_toast::strip_verbatim_windows_path(r"\\?\UNC\server\share\cielon.ico"),
            r"\\server\share\cielon.ico"
        );
        assert_eq!(
            windows_toast::strip_verbatim_windows_path(r"\\?\C:\Users\me\cielon.ico"),
            r"C:\Users\me\cielon.ico"
        );
        assert_eq!(
            windows_toast::strip_verbatim_windows_path(r"C:\Users\me\cielon.ico"),
            r"C:\Users\me\cielon.ico"
        );
        assert_eq!(
            windows_toast::display_name_for_aumid("dev.cielon.app"),
            "Cielon"
        );
        assert_eq!(
            windows_toast::display_name_for_aumid("dev.cielon.community"),
            "Cielon Community"
        );
        assert_eq!(
            windows_toast::aumid_registry_subkey("com.example.cielon"),
            r"Software\Classes\AppUserModelId\com.example.cielon"
        );
    }

    #[test]
    fn applescript_escaping() {
        assert_eq!(applescript_escape("plain"), "plain");
        assert_eq!(
            applescript_escape(r#"say "hi" \ bye"#),
            r#"say \"hi\" \\ bye"#
        );
        assert_eq!(applescript_escape("two\nlines\r\n"), "two lines  ");
    }

    #[test]
    fn links_round_trip_their_target() {
        assert_eq!(link("chat-1"), "cielon://notification/chat-1");
        assert_eq!(link_target(&link("chat-1")), Some("chat-1"));
        assert_eq!(link_target("zeron://notification/chat-1"), Some("chat-1"));
        assert_eq!(link_target(LINK_PREFIX), None);
        assert_eq!(link_target("cielon://chat/x"), None);
    }

    #[test]
    fn notification_targets_round_trip_plain_and_anchored_params() {
        let plain = NotificationTarget {
            chat_id: "chat-1".into(),
            comment_id: None,
            message_id: None,
            org_id: None,
        };
        let encoded_plain = encode_notification_target(&plain);
        assert_eq!(encoded_plain, "chat-1");
        assert_eq!(parse_notification_target(&encoded_plain), Some(plain));

        let anchored = NotificationTarget {
            chat_id: "chat/with space".into(),
            comment_id: Some("c&1".into()),
            message_id: Some("m?2=3".into()),
            org_id: Some("org_123".into()),
        };
        let encoded = encode_notification_target(&anchored);
        assert_eq!(
            parse_notification_target(&encoded),
            Some(anchored.clone())
        );
        let url = link(&encoded);
        assert_eq!(
            link_target(&url).and_then(parse_notification_target),
            Some(anchored)
        );
        // Legacy prefix and unknown forward-compat params are accepted cleanly.
        assert_eq!(
            link_target("zeron://notification/chat-9?comment=c9&future=1&org=org_9")
                .and_then(parse_notification_target),
            Some(NotificationTarget {
                chat_id: "chat-9".into(),
                comment_id: Some("c9".into()),
                message_id: None,
                org_id: Some("org_9".into()),
            })
        );
        // Malformed escapes, empty chat IDs, and invalid org params fail closed.
        assert_eq!(parse_notification_target(""), None);
        assert_eq!(parse_notification_target("?comment=c1"), None);
        assert_eq!(parse_notification_target("a/b?comment=c1"), None);
        assert_eq!(parse_notification_target("chat-1?comment=%GG"), None);
        assert_eq!(parse_notification_target("chat-1?org="), None);
    }

    #[test]
    fn reads_the_bundle_id_from_an_app_plist() {
        let dir = std::env::temp_dir().join(format!("zeron-notify-{}", std::process::id()));
        let contents = dir.join("Zeron Dev.app").join("Contents");
        std::fs::create_dir_all(&contents).unwrap();
        std::fs::write(
            contents.join("Info.plist"),
            "<dict>\n<key>CFBundleName</key>\n<string>Zeron Dev</string>\n\
             <key>CFBundleIdentifier</key>\n    <string>dev.cielon.app.dev</string>\n</dict>",
        )
        .unwrap();
        assert_eq!(
            bundle_id_of(&dir.join("Zeron Dev.app")).as_deref(),
            Some("dev.cielon.app.dev")
        );
        assert_eq!(bundle_id_of(&dir.join("Missing.app")), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn clicked_banner_reports_its_target() {
        use objc::runtime::Object;
        use objc::{class, msg_send, sel, sel_impl};
        use std::sync::{Arc, Mutex};

        let clicked = Arc::new(Mutex::new(Vec::new()));
        let sink = clicked.clone();
        *CLICK.lock().unwrap() = Some(Box::new(move |target| sink.lock().unwrap().push(target)));
        assert!(macos::load_foundation());
        unsafe {
            let delegate = macos::delegate();
            let note: *mut Object = msg_send![class!(NSUserNotification), new];
            macos::tag_target(note, c"chat-42");
            let center: *mut Object = std::ptr::null_mut();
            let _: () =
                msg_send![delegate, userNotificationCenter: center didActivateNotification: note];
            let bare: *mut Object = msg_send![class!(NSUserNotification), new];
            let _: () =
                msg_send![delegate, userNotificationCenter: center didActivateNotification: bare];
            let _: () = msg_send![note, release];
            let _: () = msg_send![bare, release];
        }
        assert_eq!(*clicked.lock().unwrap(), vec!["chat-42".to_string()]);
    }
}
