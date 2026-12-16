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
}

pub fn parse(url: &str) -> Option<(Target, Option<String>)> {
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

fn org_allowed(
    expected_org: Option<&str>,
    signed_in_org: Option<Option<&str>>,
    has_windows: bool,
) -> bool {
    let Some(expected) = expected_org else {
        return true;
    };
    match signed_in_org {
        Some(current) => current == Some(expected),
        // Fail closed once a live window exists while signed out; during cold start
        // before auth initializes, forward with `org` intact so the UI gate checks it.
        None => !has_windows,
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
    let signed_in = crate::auth::signed_in();
    let signed_in_org = signed_in
        .as_ref()
        .map(|(_, org)| org.as_deref());
    let has_windows = WINDOWS.with(|w| !w.borrow().is_empty());
    open_with_context(url, signed_in_org, has_windows);
}

fn open_with_context(url: &str, signed_in_org: Option<Option<&str>>, has_windows: bool) {
    let Some((target, workspace)) = parse(url) else {
        eprintln!("zeron-zgx: links: not a Cielon link: {url}");
        return;
    };
    if let Target::Chat { org: Some(ref expected), .. } = target
        && !org_allowed(Some(expected.as_str()), signed_in_org, has_windows)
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
fn activate() {
    use objc::{class, msg_send, sel, sel_impl};
    unsafe {
        let app: *mut objc::runtime::Object = msg_send![class!(NSApplication), sharedApplication];
        if !app.is_null() {
            let _: () = msg_send![app, activateIgnoringOtherApps: true];
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn activate() {}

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
        open_with_context(
            &zeron_notify::link(&encoded),
            Some(Some("org_1")),
            true,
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

        // Wrong org and signed-out live window fail closed without updating app.link.
        let other = zeron_notify::encode_notification_target(&zeron_notify::NotificationTarget {
            chat_id: "sh_secret".into(),
            comment_id: Some("c_secret".into()),
            message_id: None,
            org_id: Some("org_2".into()),
        });
        open_with_context(&zeron_notify::link(&other), Some(Some("org_1")), true);
        assert_eq!(last().0.as_deref(), Some("sh_1"));

        open_with_context(&zeron_notify::link(&other), None, true);
        assert_eq!(last().0.as_deref(), Some("sh_1"));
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
    }
}
