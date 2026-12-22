use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};
use std::task::{Poll, Waker};
use std::thread::ThreadId;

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
    if let Some(target) = cielon_notify::link_target(trimmed) {
        if target == cielon_notify::AGENT_UPDATES_TARGET {
            return Some((Target::Settings("providers"), None));
        }
        let parsed = cielon_notify::parse_notification_target(target)?;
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
    let link = cielon_notify::links::parse_conversation_link(trimmed).ok()?;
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

struct ClickInbox {
    pending: VecDeque<String>,
    wakers: Vec<(u64, Waker)>,
    next_listener: u64,
    ui_thread: Option<ThreadId>,
}

impl ClickInbox {
    const fn new() -> Self {
        Self {
            pending: VecDeque::new(),
            wakers: Vec::new(),
            next_listener: 0,
            ui_thread: None,
        }
    }
}

static INBOX: Mutex<ClickInbox> = Mutex::new(ClickInbox::new());

fn register_ui_thread() {
    let mut inbox = INBOX.lock().unwrap_or_else(PoisonError::into_inner);
    inbox.ui_thread = Some(std::thread::current().id());
}

fn enqueue_if_off_ui_thread(url: &str) -> bool {
    let wakers = {
        let mut inbox = INBOX.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(ui_thread) = inbox.ui_thread else {
            return false;
        };
        if ui_thread == std::thread::current().id() {
            return false;
        }
        inbox.pending.push_back(url.to_string());
        std::mem::take(&mut inbox.wakers)
    };
    for (_, waker) in wakers {
        waker.wake();
    }
    true
}

fn drain_pending_on_ui() {
    loop {
        let urls: Vec<String> = {
            let mut inbox = INBOX.lock().unwrap_or_else(PoisonError::into_inner);
            if inbox.pending.is_empty() {
                return;
            }
            inbox.pending.drain(..).collect()
        };
        for url in urls {
            open_on_ui(&url);
        }
    }
}

fn wait_for_pending(listener_id: u64) -> impl std::future::Future<Output = Vec<String>> {
    std::future::poll_fn(move |cx| {
        let mut inbox = INBOX.lock().unwrap_or_else(PoisonError::into_inner);
        if !inbox.pending.is_empty() {
            return Poll::Ready(inbox.pending.drain(..).collect());
        }
        if let Some((_, slot)) = inbox
            .wakers
            .iter_mut()
            .find(|(existing, _)| *existing == listener_id)
        {
            slot.clone_from(cx.waker());
        } else {
            inbox.wakers.push((listener_id, cx.waker().clone()));
        }
        Poll::Pending
    })
}

async fn pump_pending_clicks() {
    let listener_id = {
        let mut inbox = INBOX.lock().unwrap_or_else(PoisonError::into_inner);
        inbox.next_listener = inbox.next_listener.wrapping_add(1);
        inbox.next_listener
    };
    struct Unregister(u64);
    impl Drop for Unregister {
        fn drop(&mut self) {
            let mut inbox = INBOX.lock().unwrap_or_else(PoisonError::into_inner);
            inbox.wakers.retain(|(id, _)| *id != self.0);
        }
    }
    let _unregister = Unregister(listener_id);
    loop {
        let urls = wait_for_pending(listener_id).await;
        for url in urls {
            open_on_ui(&url);
        }
    }
}

thread_local! {
    static WINDOWS: RefCell<Vec<Shared>> = const { RefCell::new(Vec::new()) };
    static SEQ: Cell<u64> = const { Cell::new(0) };
    static LAST: RefCell<Value> = RefCell::new(Value::record([("seq", Value::from(0.0))]));
}

pub fn install(host: &ScriptHost) {
    register_ui_thread();
    drain_pending_on_ui();
    let last = LAST.with(|l| l.borrow().clone());
    WINDOWS.with(|w| w.borrow_mut().push(host.shared("app.link", last)));
    crate::engine::get().spawn(pump_pending_clicks());
}

pub fn open(url: &str) {
    if enqueue_if_off_ui_thread(url) {
        return;
    }
    open_on_ui(url);
}

fn open_on_ui(url: &str) {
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
    register_ui_thread();
    cielon_notify::on_click(|target| {
        activate();
        clicked(&target);
    });
}

fn clicked(target: &str) {
    open(&cielon_notify::link(target));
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
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn reset_test_state() {
        let mut inbox = INBOX.lock().unwrap_or_else(PoisonError::into_inner);
        inbox.pending.clear();
        inbox.wakers.clear();
        inbox.ui_thread = None;
        WINDOWS.with(|w| w.borrow_mut().clear());
        SEQ.with(|s| s.set(0));
        LAST.with(|l| *l.borrow_mut() = Value::record([("seq", Value::from(0.0))]));
        crate::auth::set_test_session(crate::auth::OrgAccess::Restoring, false);
    }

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
        let _guard = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        reset_test_state();
        clicked("chat-42");
        assert_eq!(last(), (Some("chat-42".into()), None, None, None, None));
        clicked(cielon_notify::AGENT_UPDATES_TARGET);
        assert_eq!(last(), (None, None, None, None, Some("providers".into())));
        reset_test_state();
    }

    #[test]
    fn mention_banner_threads_comment_message_and_org() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        reset_test_state();
        let encoded = cielon_notify::encode_notification_target(&cielon_notify::NotificationTarget {
            chat_id: "sh_1".into(),
            comment_id: Some("c_99".into()),
            message_id: Some("m_12".into()),
            org_id: Some("org_1".into()),
        });
        open_with_access(
            &cielon_notify::link(&encoded),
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
        let other = cielon_notify::encode_notification_target(&cielon_notify::NotificationTarget {
            chat_id: "sh_secret".into(),
            comment_id: Some("c_secret".into()),
            message_id: None,
            org_id: Some("org_2".into()),
        });
        open_with_access(
            &cielon_notify::link(&other),
            &crate::auth::OrgAccess::SignedIn(Some("org_1".into())),
        );
        assert_eq!(last().0.as_deref(), Some("sh_1"));

        open_with_access(
            &cielon_notify::link(&other),
            &crate::auth::OrgAccess::SignedIn(None),
        );
        assert_eq!(last().0.as_deref(), Some("sh_1"));

        open_with_access(
            &cielon_notify::link(&other),
            &crate::auth::OrgAccess::SignedOut,
        );
        assert_eq!(last().0.as_deref(), Some("sh_1"));

        // Cold-start while auth is restoring forwards with org intact so UI route gates it.
        open_with_access(
            &cielon_notify::link(&other),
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
        reset_test_state();
    }

    #[test]
    fn cold_start_open_with_window_installed_respects_auth_restoring_vs_signed_out() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        reset_test_state();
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

        let url = cielon_notify::link(&cielon_notify::encode_notification_target(
            &cielon_notify::NotificationTarget {
                chat_id: "sh_cold".into(),
                comment_id: Some("c_cold".into()),
                message_id: Some("m_cold".into()),
                org_id: Some("org_cold".into()),
            },
        ));
        let other_url = cielon_notify::link(&cielon_notify::encode_notification_target(
            &cielon_notify::NotificationTarget {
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

        reset_test_state();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cross_thread_banner_clicks_wake_and_deliver_to_ui_window() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        reset_test_state();
        let dir = std::env::temp_dir().join(format!(
            "zeron_links_cross_thread_{}_{:?}",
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
        crate::auth::set_test_session(
            crate::auth::OrgAccess::SignedIn(Some("org_win".into())),
            false,
        );

        let wakes = Arc::new(AtomicUsize::new(0));
        let mut executor = zgx::task::LocalExecutor::with_wake({
            let wakes = wakes.clone();
            move || {
                wakes.fetch_add(1, Ordering::Relaxed);
            }
        });
        executor.spawn(pump_pending_clicks());
        executor.tick();
        let wakes_before = wakes.load(Ordering::Relaxed);

        // Simulate a Windows WinRT MTA threadpool callback invoking `clicked` off the UI thread.
        let allowed_target = cielon_notify::encode_notification_target(&cielon_notify::NotificationTarget {
            chat_id: "sh_mta".into(),
            comment_id: Some("c_mta".into()),
            message_id: Some("m_mta".into()),
            org_id: Some("org_win".into()),
        });
        let blocked_target = cielon_notify::encode_notification_target(&cielon_notify::NotificationTarget {
            chat_id: "sh_wrong_org".into(),
            comment_id: Some("c_wrong".into()),
            message_id: None,
            org_id: Some("org_other".into()),
        });
        std::thread::spawn(move || {
            clicked(&allowed_target);
            clicked(&blocked_target);
        })
        .join()
        .unwrap();

        assert!(
            wakes.load(Ordering::Relaxed) > wakes_before,
            "cross-thread click must wake the UI executor"
        );
        executor.tick();
        app.frames(2);

        // Allowed click reached the UI window; wrong-org click was rejected against UI-thread auth.
        assert!(app.tree().contains("sh_mta|c_mta|org_win"), "{}", app.tree());
        assert_eq!(
            last(),
            (
                Some("sh_mta".into()),
                Some("c_mta".into()),
                Some("m_mta".into()),
                Some("org_win".into()),
                None,
            )
        );

        // Also verify cold-start cross-thread clicks arriving before install() are drained on install().
        drop(executor);
        drop(app);
        reset_test_state();
        register_ui_thread();
        std::thread::spawn(|| {
            clicked("chat-pre-install");
        })
        .join()
        .unwrap();
        let mut app2 = zgx_script::testing::TestApp::new(|runtime| {
            let host = ScriptHost::new(runtime, script.clone());
            install(&host);
            host
        });
        app2.frames(2);
        assert!(app2.tree().contains("chat-pre-install||"), "{}", app2.tree());
        assert_eq!(last().0.as_deref(), Some("chat-pre-install"));

        reset_test_state();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn banners_and_chat_links_open_where_zeron_s_do() {
        assert_eq!(
            parse(&cielon_notify::link("chat-1")),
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
            parse("  \t cielon://notification/chat-1?comment=c1&message=m1&org=org_1 \n "),
            Some((
                Target::Chat {
                    id: "chat-1".into(),
                    comment: Some("c1".into()),
                    message: Some("m1".into()),
                    org: Some("org_1".into()),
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
            parse(&cielon_notify::link(cielon_notify::AGENT_UPDATES_TARGET)),
            Some((Target::Settings("providers"), None))
        );
        let link = cielon_notify::links::conversation_link("c 1", "abc");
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
        assert_eq!(
            parse(&format!("  {link}\r\n")),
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
            parse("  https://cielon.dev/join?code=CLN-TEST  "),
            Some((
                Target::JoinTeam {
                    input: "https://cielon.dev/join?code=CLN-TEST".into(),
                },
                None
            ))
        );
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
