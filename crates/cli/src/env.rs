#[cfg(feature = "community")]
pub const DEFAULT_EDGE_URL: &str = match option_env!("CIELON_DEFAULT_EDGE_URL") {
    Some(url) if !url.is_empty() => url,
    _ => "https://edge.cielon.dev",
};
#[cfg(feature = "community")]
pub const DEFAULT_WORKOS_CLIENT_ID: &str = "";

// Default to the Cielon-hosted Edge (overridable via CIELON_DEFAULT_EDGE_URL or CIELON_EDGE_URL).
// Self-hosted builds require an explicit CIELON_DEFAULT_EDGE_URL at compile time and never
// fall back to the public hosted Edge.
#[cfg(not(feature = "community"))]
pub const DEFAULT_EDGE_URL: &str = match option_env!("CIELON_DEFAULT_EDGE_URL") {
    Some(url) if !url.is_empty() => url,
    _ if cfg!(feature = "selfhost") => "https://local.invalid",
    _ => "https://edge.cielon.dev",
};

#[cfg(not(feature = "community"))]
pub const DEFAULT_WORKOS_CLIENT_ID: &str = match option_env!("CIELON_DEFAULT_WORKOS_CLIENT_ID") {
    Some(id) => id,
    None => "",
};

pub const DEFAULT_CALLBACK_PORT: u16 = if cfg!(feature = "selfhost") {
    27642
} else if cfg!(feature = "community") {
    0
} else {
    27661
};

#[cfg(feature = "community")]
fn is_valid_community_edge(url: &str) -> bool {
    url.starts_with("https://")
        || url.starts_with("http://127.0.0.1")
        || url.starts_with("http://localhost")
}

#[cfg(feature = "community")]
pub(crate) fn is_managed_community_child_env(
    managed: Option<&std::ffi::OsStr>,
    data_dir: Option<&std::ffi::OsStr>,
    community_profile: &std::path::Path,
) -> bool {
    managed.is_some_and(|v| v == "1")
        && data_dir.is_some_and(|dir| std::path::Path::new(dir) == community_profile)
}

#[cfg(feature = "community")]
pub(crate) fn is_managed_community_child() -> bool {
    let profile = crate::paths::data_dir();
    is_managed_community_child_env(
        std::env::var_os("CIELON_MANAGED_ENGINE").as_deref(),
        std::env::var_os("CIELON_DATA_DIR").as_deref(),
        &profile,
    )
}

pub fn edge_url_from_env() -> String {
    #[cfg(feature = "community")]
    {
        if is_managed_community_child()
            && let Ok(raw) = std::env::var("CIELON_EDGE_URL")
        {
            let trimmed = raw.trim().trim_end_matches('/');
            if is_valid_community_edge(trimmed) {
                return trimmed.to_owned();
            }
        }
        return DEFAULT_EDGE_URL.into();
    }
    #[cfg(not(feature = "community"))]
    std::env::var("CIELON_EDGE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_EDGE_URL.into())
}

pub fn auth_mode_from_env(edge_token: &Option<String>) -> Option<String> {
    if cfg!(feature = "community") {
        return Some("native".into());
    }
    if let Some(explicit) = std::env::var("CIELON_AUTH_MODE")
        .ok()
        .filter(|s| !s.trim().is_empty())
    {
        return Some(explicit.trim().to_ascii_lowercase());
    }
    if edge_token.is_some() {
        return Some("dev".into());
    }
    if std::env::var("CIELON_WORKOS_CLIENT_ID")
        .ok()
        .is_some_and(|v| !v.trim().is_empty())
        || !DEFAULT_WORKOS_CLIENT_ID.trim().is_empty()
    {
        return Some("workos".into());
    }
    Some("native".into())
}

pub fn workos_client_id_from_env(edge_token: &Option<String>) -> Option<String> {
    if cfg!(feature = "community") || edge_token.is_some() || edge_url_from_env() == "https://local.invalid" {
        return None;
    }
    match std::env::var("CIELON_WORKOS_CLIENT_ID") {
        Ok(v) if v.trim().is_empty() => None,
        Ok(v) => Some(v),
        Err(_) => match auth_mode_from_env(edge_token).as_deref() {
            Some("workos") => (!DEFAULT_WORKOS_CLIENT_ID.trim().is_empty())
                .then(|| DEFAULT_WORKOS_CLIENT_ID.into()),
            _ => None,
        },
    }
}

#[cfg(feature = "community")]
pub(crate) fn community_ipc_port_from(
    managed: Option<&std::ffi::OsStr>,
    data_dir: Option<&std::ffi::OsStr>,
    org_id: Option<&str>,
    ipc_port: Option<&str>,
    community_profile: &std::path::Path,
) -> u16 {
    if is_managed_community_child_env(managed, data_dir, community_profile)
        && org_id.is_some_and(|v| !v.trim().is_empty())
        && let Some(raw) = ipc_port
        && let Ok(port) = raw.trim().parse::<u16>()
    {
        return port;
    }
    DEFAULT_IPC_PORT
}

pub fn ipc_port_from_env() -> u16 {
    #[cfg(feature = "community")]
    {
        let profile = crate::paths::data_dir();
        return community_ipc_port_from(
            std::env::var_os("CIELON_MANAGED_ENGINE").as_deref(),
            std::env::var_os("CIELON_DATA_DIR").as_deref(),
            std::env::var("CIELON_ORG_ID").ok().as_deref(),
            std::env::var("CIELON_IPC_PORT").ok().as_deref(),
            &profile,
        );
    }
    #[cfg(not(feature = "community"))]
    ipc_port_from(std::env::var("CIELON_IPC_PORT").ok().as_deref())
}

pub fn ipc_port_from(value: Option<&str>) -> u16 {
    if cfg!(feature = "community") { return DEFAULT_IPC_PORT; }
    value.and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_IPC_PORT)
}

pub const DEFAULT_IPC_PORT: u16 = if cfg!(feature = "selfhost") {
    27664
} else if cfg!(feature = "community") {
    27674
} else {
    27684
};

#[cfg(all(test, feature = "community"))]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::path::Path;

    #[test]
    fn managed_community_child_requires_matching_community_profile() {
        let profile = Path::new("/Users/ada/.cielon-community");
        assert!(is_managed_community_child_env(
            Some(OsStr::new("1")),
            Some(OsStr::new("/Users/ada/.cielon-community")),
            profile,
        ));
        assert!(is_managed_community_child_env(
            Some(OsStr::new("1")),
            Some(OsStr::new("/Users/ada/.cielon-community/")),
            profile,
        ));
        // Inherited env from Team Cielon.app must never be treated as a Community child engine.
        assert!(!is_managed_community_child_env(
            Some(OsStr::new("1")),
            Some(OsStr::new("/Users/ada/.cielon-app")),
            profile,
        ));
        assert!(!is_managed_community_child_env(
            Some(OsStr::new("1")),
            None,
            profile,
        ));
        assert!(!is_managed_community_child_env(
            None,
            Some(OsStr::new("/Users/ada/.cielon-community")),
            profile,
        ));
    }

    #[test]
    fn community_org_child_preserves_ephemeral_zero_port() {
        let profile = Path::new("/Users/ada/.cielon-community");
        // Detached per-org daemons bind an ephemeral port via CIELON_IPC_PORT=0.
        assert_eq!(
            community_ipc_port_from(
                Some(OsStr::new("1")),
                Some(OsStr::new("/Users/ada/.cielon-community")),
                Some("org_abc"),
                Some("0"),
                profile,
            ),
            0,
        );
        // Primary local daemon (no CIELON_ORG_ID) always stays on Community's default port.
        assert_eq!(
            community_ipc_port_from(
                Some(OsStr::new("1")),
                Some(OsStr::new("/Users/ada/.cielon-community")),
                None,
                Some("0"),
                profile,
            ),
            DEFAULT_IPC_PORT,
        );
        // Team Cielon.app child env must never override Community's port.
        assert_eq!(
            community_ipc_port_from(
                Some(OsStr::new("1")),
                Some(OsStr::new("/Users/ada/.cielon-app")),
                Some("org_team"),
                Some("0"),
                profile,
            ),
            DEFAULT_IPC_PORT,
        );
    }
}
