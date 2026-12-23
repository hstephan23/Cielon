use std::ops::Range;

use crate::file_mentions::escape_mention_label;

pub const FLEET_ROLE_MENTION_SCHEME: &str = "zeron-role:";
pub const CIELON_FLEET_ROLE_MENTION_SCHEME: &str = "cielon-role:";
pub const NAVIGATOR_MENTION_SCHEME: &str = "zeron-navigator:";
pub const CIELON_NAVIGATOR_MENTION_SCHEME: &str = "cielon-navigator:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleMentionLink {
    pub range: Range<usize>,
    pub label: String,
    pub role: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavigatorMentionLink {
    pub range: Range<usize>,
    pub label: String,
    pub chat_id: String,
}

pub fn valid_role_slug(role: &str) -> bool {
    let bytes = role.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_'))
}

fn valid_chat_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn clean_role_label(role: &str, label: Option<&str>) -> String {
    let cleaned = label
        .map(|raw| raw.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    let stripped = cleaned.strip_prefix('@').unwrap_or(&cleaned).trim();
    if stripped.is_empty() {
        format!("@{role}")
    } else {
        format!("@{stripped}")
    }
}

fn clean_navigator_label(label: Option<&str>) -> String {
    let cleaned = label
        .map(|raw| raw.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    if cleaned.is_empty() {
        "@navigator".into()
    } else {
        cleaned
    }
}

fn role_mention_link_with_scheme(
    role: &str,
    label: Option<&str>,
    scheme: &str,
) -> Option<String> {
    valid_role_slug(role).then(|| {
        format!(
            "[{}]({scheme}{role})",
            escape_mention_label(&clean_role_label(role, label))
        )
    })
}

pub fn role_mention_link(role: &str, label: Option<&str>) -> Option<String> {
    role_mention_link_with_scheme(role, label, FLEET_ROLE_MENTION_SCHEME)
}

pub fn role_mention_links(text: &str) -> Vec<RoleMentionLink> {
    if !text.contains(FLEET_ROLE_MENTION_SCHEME) && !text.contains(CIELON_FLEET_ROLE_MENTION_SCHEME) {
        return Vec::new();
    }
    let mut image_depth = 0;
    let mut open: Option<(Range<usize>, String, &'static str)> = None;
    let mut label = String::new();
    let mut links = Vec::new();
    for (event, range) in pulldown_cmark::Parser::new(text).into_offset_iter() {
        match &event {
            pulldown_cmark::Event::Start(pulldown_cmark::Tag::Image { .. }) => image_depth += 1,
            pulldown_cmark::Event::End(pulldown_cmark::TagEnd::Image) => image_depth -= 1,
            _ => {}
        }
        if image_depth > 0 {
            continue;
        }
        match event {
            pulldown_cmark::Event::Start(pulldown_cmark::Tag::Link { dest_url, .. }) => {
                if let Some((scheme, role)) = [
                    FLEET_ROLE_MENTION_SCHEME,
                    CIELON_FLEET_ROLE_MENTION_SCHEME,
                ]
                .into_iter()
                .find_map(|scheme| dest_url.strip_prefix(scheme).map(|role| (scheme, role)))
                    && valid_role_slug(role)
                {
                    open = Some((range, role.to_owned(), scheme));
                    label.clear();
                }
            }
            pulldown_cmark::Event::Text(chunk) | pulldown_cmark::Event::Code(chunk)
                if open.is_some() =>
            {
                label.push_str(&chunk);
            }
            pulldown_cmark::Event::End(pulldown_cmark::TagEnd::Link) => {
                if let Some((range, role, scheme)) = open.take()
                    && !label.trim().is_empty()
                    && role_mention_link_with_scheme(&role, Some(&label), scheme).as_deref()
                        == Some(&text[range.clone()])
                {
                    links.push(RoleMentionLink {
                        range,
                        label: clean_role_label(&role, Some(&label)),
                        role,
                    });
                }
            }
            _ => {}
        }
    }
    links
}

fn navigator_mention_link_with_scheme(
    chat_id: &str,
    label: Option<&str>,
    scheme: &str,
) -> Option<String> {
    valid_chat_id(chat_id).then(|| {
        format!(
            "[{}]({scheme}{chat_id})",
            escape_mention_label(&clean_navigator_label(label))
        )
    })
}

pub fn navigator_mention_link(chat_id: &str, label: Option<&str>) -> Option<String> {
    navigator_mention_link_with_scheme(chat_id, label, NAVIGATOR_MENTION_SCHEME)
}

pub fn navigator_mention_links(text: &str) -> Vec<NavigatorMentionLink> {
    if !text.contains(NAVIGATOR_MENTION_SCHEME) && !text.contains(CIELON_NAVIGATOR_MENTION_SCHEME) {
        return Vec::new();
    }
    let mut image_depth = 0;
    let mut open: Option<(Range<usize>, String, &'static str)> = None;
    let mut label = String::new();
    let mut links = Vec::new();
    for (event, range) in pulldown_cmark::Parser::new(text).into_offset_iter() {
        match &event {
            pulldown_cmark::Event::Start(pulldown_cmark::Tag::Image { .. }) => image_depth += 1,
            pulldown_cmark::Event::End(pulldown_cmark::TagEnd::Image) => image_depth -= 1,
            _ => {}
        }
        if image_depth > 0 {
            continue;
        }
        match event {
            pulldown_cmark::Event::Start(pulldown_cmark::Tag::Link { dest_url, .. }) => {
                if let Some((scheme, chat_id)) = [
                    NAVIGATOR_MENTION_SCHEME,
                    CIELON_NAVIGATOR_MENTION_SCHEME,
                ]
                .into_iter()
                .find_map(|scheme| dest_url.strip_prefix(scheme).map(|id| (scheme, id)))
                    && valid_chat_id(chat_id)
                {
                    open = Some((range, chat_id.to_owned(), scheme));
                    label.clear();
                }
            }
            pulldown_cmark::Event::Text(chunk) | pulldown_cmark::Event::Code(chunk)
                if open.is_some() =>
            {
                label.push_str(&chunk);
            }
            pulldown_cmark::Event::End(pulldown_cmark::TagEnd::Link) => {
                if let Some((range, chat_id, scheme)) = open.take()
                    && !label.trim().is_empty()
                    && navigator_mention_link_with_scheme(&chat_id, Some(&label), scheme).as_deref()
                        == Some(&text[range.clone()])
                {
                    links.push(NavigatorMentionLink {
                        range,
                        label: clean_navigator_label(Some(&label)),
                        chat_id,
                    });
                }
            }
            _ => {}
        }
    }
    links
}

enum FleetReplacement {
    Role(RoleMentionLink),
    Navigator(NavigatorMentionLink),
}

impl FleetReplacement {
    fn range(&self) -> &Range<usize> {
        match self {
            FleetReplacement::Role(link) => &link.range,
            FleetReplacement::Navigator(link) => &link.range,
        }
    }
}

pub fn fleet_mention_prompt(text: &str) -> String {
    if !text.contains(FLEET_ROLE_MENTION_SCHEME)
        && !text.contains(CIELON_FLEET_ROLE_MENTION_SCHEME)
        && !text.contains(NAVIGATOR_MENTION_SCHEME)
        && !text.contains(CIELON_NAVIGATOR_MENTION_SCHEME)
    {
        return text.to_owned();
    }
    let mut items: Vec<FleetReplacement> = role_mention_links(text)
        .into_iter()
        .map(FleetReplacement::Role)
        .chain(
            navigator_mention_links(text)
                .into_iter()
                .map(FleetReplacement::Navigator),
        )
        .collect();
    if items.is_empty() {
        return text.to_owned();
    }
    items.sort_by_key(|item| item.range().start);
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for item in items {
        let range = item.range();
        if range.start < at {
            continue;
        }
        out.push_str(&text[at..range.start]);
        match &item {
            FleetReplacement::Role(link) => {
                out.push_str(&format!(
                    "Fleet role `{}` (dispatch this specialist with `role: \"{}\"` via `create_chat`/`create_chats`)",
                    link.role, link.role
                ));
            }
            FleetReplacement::Navigator(link) => {
                out.push_str(&format!(
                    "the parent Navigator chat \"{}\" (chat id {})",
                    link.label, link.chat_id
                ));
            }
        }
        at = range.end;
    }
    out.push_str(&text[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_mentions_round_trip_and_expand_for_agents() {
        let default_link = role_mention_link("ui-and-visual-specialist", None).unwrap();
        assert_eq!(
            default_link,
            "[@ui-and-visual-specialist](zeron-role:ui-and-visual-specialist)"
        );
        let custom_label =
            role_mention_link("ui-and-visual-specialist", Some("UI & Visual")).unwrap();
        assert_eq!(
            custom_label,
            "[@UI & Visual](zeron-role:ui-and-visual-specialist)"
        );
        let already_at =
            role_mention_link("ui-and-visual-specialist", Some("@visual")).unwrap();
        assert_eq!(
            already_at,
            "[@visual](zeron-role:ui-and-visual-specialist)"
        );

        let text = format!("Ask {custom_label} and {default_link} to polish the header");
        let links = role_mention_links(&text);
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].role, "ui-and-visual-specialist");
        assert_eq!(links[0].label, "@UI & Visual");
        assert_eq!(&text[links[0].range.clone()], custom_label);
        assert_eq!(links[1].role, "ui-and-visual-specialist");
        assert_eq!(links[1].label, "@ui-and-visual-specialist");

        assert_eq!(
            fleet_mention_prompt(&format!("Have {custom_label} fix spacing")),
            "Have Fleet role `ui-and-visual-specialist` (dispatch this specialist with `role: \"ui-and-visual-specialist\"` via `create_chat`/`create_chats`) fix spacing"
        );

        let escaped = role_mention_link("reviewer", Some("Review [v2] `fast`")).unwrap();
        let parsed = role_mention_links(&escaped);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].label, "@Review [v2] `fast`");
        assert_eq!(parsed[0].role, "reviewer");
    }

    #[test]
    fn navigator_mentions_round_trip_and_expand_for_agents() {
        let default_link = navigator_mention_link("nav-01_ab", None).unwrap();
        assert_eq!(default_link, "[@navigator](zeron-navigator:nav-01_ab)");
        let named_link =
            navigator_mention_link("nav-01_ab", Some("Mission  Alpha\nRun")).unwrap();
        assert_eq!(named_link, "[Mission Alpha Run](zeron-navigator:nav-01_ab)");

        let text = format!("Ping {default_link} or {named_link} now");
        let links = navigator_mention_links(&text);
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].label, "@navigator");
        assert_eq!(links[0].chat_id, "nav-01_ab");
        assert_eq!(links[1].label, "Mission Alpha Run");
        assert_eq!(links[1].chat_id, "nav-01_ab");

        assert_eq!(
            fleet_mention_prompt(&format!("Route to {named_link}")),
            "Route to the parent Navigator chat \"Mission Alpha Run\" (chat id nav-01_ab)"
        );

        let escaped = navigator_mention_link("nav-1", Some("Mission [x] `y`")).unwrap();
        let parsed = navigator_mention_links(&escaped);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].label, "Mission [x] `y`");
    }

    #[test]
    fn mixed_role_and_navigator_mentions_expand_in_order() {
        let nav = navigator_mention_link("nav-42", None).unwrap();
        let role = role_mention_link("tester", Some("tester")).unwrap();
        let text = format!("{nav} please assign {role} to verify");
        assert_eq!(
            fleet_mention_prompt(&text),
            "the parent Navigator chat \"@navigator\" (chat id nav-42) please assign Fleet role `tester` (dispatch this specialist with `role: \"tester\"` via `create_chat`/`create_chats`) to verify"
        );
        let cielon_text = "[@navigator](cielon-navigator:nav-42) please assign [@tester](cielon-role:tester) to verify";
        assert_eq!(
            fleet_mention_prompt(cielon_text),
            "the parent Navigator chat \"@navigator\" (chat id nav-42) please assign Fleet role `tester` (dispatch this specialist with `role: \"tester\"` via `create_chat`/`create_chats`) to verify"
        );
    }

    #[test]
    fn invalid_slugs_and_literal_markdown_examples_are_ignored() {
        assert!(role_mention_link("", None).is_none());
        assert!(role_mention_link("-leading-dash", None).is_none());
        assert!(role_mention_link("_leading_underscore", None).is_none());
        assert!(role_mention_link("UpperCase", None).is_none());
        assert!(role_mention_link("bad/slug", None).is_none());
        assert!(role_mention_link("bad slug", None).is_none());
        assert!(role_mention_link(&"a".repeat(65), None).is_none());
        assert!(role_mention_link(&"a".repeat(64), None).is_some());
        assert!(role_mention_link("0_valid-role_1", None).is_some());

        assert!(navigator_mention_link("", None).is_none());
        assert!(navigator_mention_link("../bad", None).is_none());
        assert!(navigator_mention_link("a b", None).is_none());
        assert!(navigator_mention_link(&"a".repeat(129), None).is_none());
        assert!(navigator_mention_link(&"a".repeat(128), None).is_some());

        let role = role_mention_link("reviewer", None).unwrap();
        let nav = navigator_mention_link("nav-1", None).unwrap();
        for literal in [
            format!("`{role}`"),
            format!("```\n{role}\n```"),
            format!("\\{role}"),
            format!("![alt {role}](img.png)"),
            "[](zeron-role:reviewer)".to_owned(),
            "[@](zeron-role:reviewer)".to_owned(),
            "[reviewer](zeron-role:reviewer)".to_owned(),
            "[@x](zeron-role:BadRole)".to_owned(),
            "[@x](zeron-role:a/b)".to_owned(),
            format!("`{nav}`"),
            format!("```\n{nav}\n```"),
            format!("\\{nav}"),
            format!("![alt {nav}](img.png)"),
            "[](zeron-navigator:nav-1)".to_owned(),
            "[@navigator](zeron-navigator:../x)".to_owned(),
        ] {
            assert!(role_mention_links(&literal).is_empty(), "{literal}");
            assert!(navigator_mention_links(&literal).is_empty(), "{literal}");
            assert_eq!(fleet_mention_prompt(&literal), literal);
        }
    }
}
