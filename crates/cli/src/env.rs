#[cfg(feature = "community")]
pub const DEFAULT_EDGE_URL: &str = "https://community.invalid";
#[cfg(feature = "community")]
pub const DEFAULT_WORKOS_CLIENT_ID: &str = "";

// Default to the Cielon-hosted Edge (overridable via CIELON_DEFAULT_EDGE_URL or CIELON_EDGE_URL).
// Do not inherit another application's sign-in service or session from a shell.
#[cfg(not(feature = "community"))]
pub const DEFAULT_EDGE_URL: &str = match option_env!("CIELON_DEFAULT_EDGE_URL") {
    Some(url) if !url.is_empty() => url,
    _ => "https://edge.cielon.dev",
};

#[cfg(not(feature = "community"))]
pub const DEFAULT_WORKOS_CLIENT_ID: &str = match option_env!("CIELON_DEFAULT_WORKOS_CLIENT_ID") {
    Some(id) => id,
    None => "",
};

pub fn edge_url_from_env() -> String {
    if cfg!(feature = "community") {
        return DEFAULT_EDGE_URL.into();
    }
    std::env::var("CIELON_EDGE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_EDGE_URL.into())
}

pub fn auth_mode_from_env(edge_token: &Option<String>) -> Option<String> {
    if cfg!(feature = "community") {
        return None;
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

pub fn ipc_port_from_env() -> u16 {
    ipc_port_from(std::env::var("CIELON_IPC_PORT").ok().as_deref())
}

pub fn ipc_port_from(value: Option<&str>) -> u16 {
    if cfg!(feature = "community") { return DEFAULT_IPC_PORT; }
    value.and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_IPC_PORT)
}

pub const DEFAULT_IPC_PORT: u16 = if cfg!(feature = "community") { 27674 } else { 27684 };
