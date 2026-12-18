use std::cell::{Cell, RefCell};

use zgx_script::{ScriptHost, Shared, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Chat {
        id: String,
        comment: Option<String>,
        message: Option<String>,
        org: Option<String>,
    },
    Settings(&'static str),
    JoinTeam {
        input: String,
    },
    PairDevice {
        input: String,
    },
}

pub fn parse(url: &str) -> Option<(Target, Option<String>)> {
    let trimmed = url.trim();
    if trimmed.starts_with("cielon://join")
        || trimmed.starts_with("zeron://join")
        || trimmed.starts_with("https://cielon.dev/join")
    {
        return Some((Target::JoinTeam { input: trimmed.to_string() }, None));
    }
    if trimmed.starts_with("cielon://pair") || trimmed.starts_with("zeron://pair") {
        return Some((Target::PairDevice { input: trimmed.to_string() }, None));
    }
    if let Some(target) = zeron_notify::link_target(url) {
        if target == zeron_notify::AGENT_UPDATES_TARGET {
            return Some((Target::Settings("providers"), None));
        }
        let parsed = zeron_notify::parse_notification_target(target)?;
        return Some((
            Target::Chat {
                id: parsed.chat_id,
                comment: parsed.comment_id,
                message: parsed.message_id,
                org: parsed.org_id,
            },
            None,
        ));
    }
    let link = zeron_notify::links::parse_conversation_link(url).ok()?;
    Some((
        Target::Chat {
            id: link.chat_id,
            comment: None,
            message: None,
            org: None,
        },
        Some(link.workspace),
    ))
}

fn org_allowed(expected_org: Option<&str>, access: &crate::auth::OrgAccess) -> bool {
    let Some(expected) = expected_org else {
        return true;
    };
    match access {
        crate::auth::OrgAccess::SignedIn(current) => current.as_deref() == Some(expected),
        // Still restoring session right after open_main: forward with `org` intact so
        // shell/route.luau waits until auth settles and enforces the org match.
        crate::auth::OrgAccess::Restoring => true,
        // Confirmed signed out: fail closed immediately.
        crate::auth::OrgAccess::SignedOut => false,
    }
}

thread_local! {
    static WINDOWS: RefCell<Vec<Shared>> = const { RefCell::new(Vec::new()) };
    static SEQ: Cell<u64> = const { Cell::new(0) };
    static LAST: RefCell<Value> = RefCell::new(Value::record([("seq", Value::from(0.0))]));
}

pub fn install(host: &ScriptHost) {
    let last = LAST.with(|l| l.borrow().clone());
    WINDOWS.with(|w| w.borrow_mut().push(host.shared("app.link", last)));
}

pub fn open(url: &str) {
    let access = crate::auth::org_access();
    open_with_access(url, &access);
}

fn open_with_access(url: &str, access: &crate::auth::OrgAccess) {
    let Some((target, workspace)) = parse(url) else {
        eprintln!("zeron-zgx: links: not a Cielon link: {url}");
        return;
    };
    if let Target::Chat { org: Some(ref expected), .. } = target
        && !org_allowed(Some(expected.as_str()), access)
    {
        eprintln!("zeron-zgx: links: this notification belongs to another organization");
        return;
    }
    let Some(workspace) = workspace else {
        tell(target);
        return;
    };
    crate::engine::get().spawn(async move {
        match crate::sessions::current_locator().await {
            Some(current) if current == workspace => tell(target),
            Some(_) => eprintln!("zeron-zgx: links: this conversation link belongs to another workspace"),
            None => eprintln!("zeron-zgx: links: the workspace isn't known yet; the link wasn't opened"),
        }
    });
}

pub fn take_banner_clicks() {
    zeron_notify::on_click(|target| {
        activate();
        clicked(&target);
    });
}

fn clicked(target: &str) {
    open(&zeron_notify::link(target));
}

#[cfg(target_os = "macos")]
pub(crate) fn activate() {
    use objc::{class, msg_send, sel, sel_impl};
    unsafe {
        let app: *mut objc::runtime::Object = msg_send![class!(NSApplication), sharedApplication];
        if !app.is_null() {
            let _: () = msg_send![app, activateIgnoringOtherApps: true];
        }
    }
}

#[cfg(windows)]
pub(crate) fn activate() {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
        SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
    };
    unsafe extern "system" fn visit(hwnd: HWND, pid: LPARAM) -> i32 {
        unsafe {
            let mut owner_pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut owner_pid);
            if owner_pid != pid as u32 || !GetWindow(hwnd, GW_OWNER).is_null() {
                return 1;
            }
            if IsWindowVisible(hwnd) == 0 && IsIconic(hwnd) == 0 {
                return 1;
            }
            ShowWindow(hwnd, if IsIconic(hwnd) != 0 { SW_RESTORE } else { SW_SHOW });
            let _ = SetForegroundWindow(hwnd);
            0
        }
    }
    let pid = unsafe { GetCurrentProcessId() };
    unsafe {
        EnumWindows(Some(visit), pid as LPARAM);
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) fn activate() {}

fn tell(target: Target) {
    let seq = SEQ.with(|s| {
        s.set(s.get() + 1);
        s.get()
    });
    let mut fields = vec![("seq", Value::from(seq as f64))];
    match target {
        Target::Chat {
            id,
            comment,
            message,
            org,
        } => {
            fields.push(("chat", Value::from(id.as_str())));
            if let Some(comment) = comment {
                fields.push(("comment", Value::from(comment.as_str())));
            }
            if let Some(message) = message {
                fields.push(("message", Value::from(message.as_str())));
            }
            if let Some(org) = org {
                fields.push(("org", Value::from(org.as_str())));
            }
        }
        Target::Settings(page) => fields.push(("settings", Value::from(page))),
        Target::JoinTeam { input } => fields.push(("join", Value::from(input.as_str()))),
        Target::PairDevice { input } => fields.push(("pair", Value::from(input.as_str()))),
    }
    let value = Value::record(fields);
    LAST.with(|l| *l.borrow_mut() = value.clone());
    WINDOWS.with(|w| {
        for shared in w.borrow().iter() {
            shared.set(value.clone());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn last() -> (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    ) {
        LAST.with(|l| {
            let l = l.borrow();
            let text = |k: &str| match l.field(k) {
                Some(Value::Str(s)) => Some(s.to_string()),
                Some(Value::Text(s)) => Some(s.to_string()),
                _ => None,
            };
            (
                text("chat"),
                text("comment"),
                text("message"),
                text("org"),
                text("settings"),
            )
        })
    }

    #[test]
    fn a_clicked_banner_opens_its_chat() {
        clicked("chat-42");
        assert_eq!(last(), (Some("chat-42".into()), None, None, None, None));
        clicked(zeron_notify::AGENT_UPDATES_TARGET);
        assert_eq!(last(), (None, None, None, None, Some("providers".into())));
    }

    #[test]
    fn mention_banner_threads_comment_message_and_org() {
        let encoded = zeron_notify::encode_notification_target(&zeron_notify::NotificationTarget {
            chat_id: "sh_1".into(),
            comment_id: Some("c_99".into()),
            message_id: Some("m_12".into()),
            org_id: Some("org_1".into()),
        });
        open_with_access(
            &zeron_notify::link(&encoded),
            &crate::auth::OrgAccess::SignedIn(Some("org_1".into())),
        );
        assert_eq!(
            last(),
            (
                Some("sh_1".into()),
                Some("c_99".into()),
                Some("m_12".into()),
                Some("org_1".into()),
                None,
            )
        );

        // Wrong org, signed-in without org, and confirmed signed-out all fail closed.
        let other = zeron_notify::encode_notification_target(&zeron_notify::NotificationTarget {
            chat_id: "sh_secret".into(),
            comment_id: Some("c_secret".into()),
            message_id: None,
            org_id: Some("org_2".into()),
        });
        open_with_access(
            &zeron_notify::link(&other),
            &crate::auth::OrgAccess::SignedIn(Some("org_1".into())),
        );
        assert_eq!(last().0.as_deref(), Some("sh_1"));

        open_with_access(
            &zeron_notify::link(&other),
            &crate::auth::OrgAccess::SignedIn(None),
        );
        assert_eq!(last().0.as_deref(), Some("sh_1"));

        open_with_access(
            &zeron_notify::link(&other),
            &crate::auth::OrgAccess::SignedOut,
        );
        assert_eq!(last().0.as_deref(), Some("sh_1"));

        // Cold-start while auth is restoring forwards with org intact so UI route gates it.
        open_with_access(
            &zeron_notify::link(&other),
            &crate::auth::OrgAccess::Restoring,
        );
        assert_eq!(
            last(),
            (
                Some("sh_secret".into()),
                Some("c_secret".into()),
                None,
                Some("org_2".into()),
                None,
            )
        );
    }

    #[test]
    fn cold_start_open_with_window_installed_respects_auth_restoring_vs_signed_out() {
        let dir = std::env::temp_dir().join(format!(
            "zeron_links_cold_start_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let script = dir.join("empty.luau");
        std::fs::write(
            &script,
            "local l = ui.shared(\"app.link\", { seq = 0 })\nreturn ui.div { ui.text(function() local v = l:get(); return (v.chat or \"\") .. \"|\" .. (v.comment or \"\") .. \"|\" .. (v.org or \"\") end) }\n",
        )
        .unwrap();

        let mut app = zgx_script::testing::TestApp::new(|runtime| {
            let host = ScriptHost::new(runtime, script.clone());
            install(&host);
            host
        });
        assert!(WINDOWS.with(|w| !w.borrow().is_empty()));

        let url = zeron_notify::link(&zeron_notify::encode_notification_target(
            &zeron_notify::NotificationTarget {
                chat_id: "sh_cold".into(),
                comment_id: Some("c_cold".into()),
                message_id: Some("m_cold".into()),
                org_id: Some("org_cold".into()),
            },
        ));
        let other_url = zeron_notify::link(&zeron_notify::encode_notification_target(
            &zeron_notify::NotificationTarget {
                chat_id: "sh_blocked".into(),
                comment_id: Some("c_blocked".into()),
                message_id: None,
                org_id: Some("org_other".into()),
            },
        ));

        // Cold start right after open_main: window is already installed while auth is still restoring.
        crate::auth::set_test_session(crate::auth::OrgAccess::Restoring, false);
        open(&url);
        app.frames(2);
        assert!(app.tree().contains("sh_cold|c_cold|org_cold"));
        assert_eq!(
            last(),
            (
                Some("sh_cold".into()),
                Some("c_cold".into()),
                Some("m_cold".into()),
                Some("org_cold".into()),
                None,
            )
        );

        // Once restore times out (gave_up = true), confirmed signed-out, or wrong org -> fail closed.
        crate::auth::set_test_session(crate::auth::OrgAccess::Restoring, true);
        open(&other_url);
        app.frames(2);
        assert!(app.tree().contains("sh_cold|c_cold|org_cold"));
        assert_eq!(last().0.as_deref(), Some("sh_cold"));

        crate::auth::set_test_session(crate::auth::OrgAccess::SignedOut, false);
        open(&other_url);
        assert_eq!(last().0.as_deref(), Some("sh_cold"));

        crate::auth::set_test_session(
            crate::auth::OrgAccess::SignedIn(Some("org_cold".into())),
            false,
        );
        open(&other_url);
        assert_eq!(last().0.as_deref(), Some("sh_cold"));

        // Reset test state cleanly.
        crate::auth::set_test_session(crate::auth::OrgAccess::Restoring, false);
        WINDOWS.with(|w| w.borrow_mut().clear());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn banners_and_chat_links_open_where_zeron_s_do() {
        assert_eq!(
            parse(&zeron_notify::link("chat-1")),
            Some((
                Target::Chat {
                    id: "chat-1".into(),
                    comment: None,
                    message: None,
                    org: None,
                },
                None
            ))
        );
        assert_eq!(
            parse("zeron://notification/chat-legacy?comment=c1&message=m1&org=org_1"),
            Some((
                Target::Chat {
                    id: "chat-legacy".into(),
                    comment: Some("c1".into()),
                    message: Some("m1".into()),
                    org: Some("org_1".into()),
                },
                None
            ))
        );
        assert_eq!(
            parse(&zeron_notify::link(zeron_notify::AGENT_UPDATES_TARGET)),
            Some((Target::Settings("providers"), None))
        );
        let link = zeron_notify::links::conversation_link("c 1", "abc");
        assert_eq!(
            parse(&link),
            Some((
                Target::Chat {
                    id: "c 1".into(),
                    comment: None,
                    message: None,
                    org: None,
                },
                Some("abc".into())
            ))
        );
        assert_eq!(parse("https://example.com"), None);
        assert_eq!(parse("zeron://open/chat/id"), None);
        assert_eq!(parse("cielon://notification/chat-1?org="), None);
        assert_eq!(
            parse("cielon://join?edge=https%3A%2F%2Fedge.acme.internal&code=CLN-ABCD-EFGH-JKLM-NPQR-STUV-WXYZ"),
            Some((
                Target::JoinTeam {
                    input: "cielon://join?edge=https%3A%2F%2Fedge.acme.internal&code=CLN-ABCD-EFGH-JKLM-NPQR-STUV-WXYZ".into(),
                },
                None
            ))
        );
        assert_eq!(
            parse("cielon://pair?edge=https%3A%2F%2Fedge.cielon.dev&session=ps_123&pub=abc"),
            Some((
                Target::PairDevice {
                    input: "cielon://pair?edge=https%3A%2F%2Fedge.cielon.dev&session=ps_123&pub=abc".into(),
                },
                None
            ))
        );
    }
}
