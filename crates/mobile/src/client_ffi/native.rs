use std::path::PathBuf;

use cielon_client as zc;

use crate::client_ffi::types::CoreResult;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NativeIdentityInfo {
    pub user_id: String,
    pub device_id: String,
    pub tier: String,
    pub has_root_key: bool,
    pub display_name: Option<String>,
    pub title: Option<String>,
    pub default_edge_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NativeTeamInfo {
    pub org_id: String,
    pub name: String,
    pub edge_url: String,
    pub role: Option<String>,
    pub joined_at_ms: i64,
}

impl From<zc::native::NativeTeamEntry> for NativeTeamInfo {
    fn from(t: zc::native::NativeTeamEntry) -> Self {
        Self {
            org_id: t.org_id,
            name: t.name,
            edge_url: t.edge_url,
            role: t.role,
            joined_at_ms: t.joined_at_ms,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NativeInvitePreviewInfo {
    pub org_id: String,
    pub org_name: String,
    pub edge_url: String,
    pub is_custom_edge: bool,
    pub member_count: u32,
    pub role: String,
    pub require_approval: bool,
    pub expires_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NativeRedeemInfo {
    pub status: String,
    pub org_id: String,
    pub name: String,
    pub edge_url: String,
    pub role: String,
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NativePendingPairInfo {
    pub session_id: String,
    pub edge_url: String,
    pub sas: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NativePairResultInfo {
    pub status: String,
    pub user_id: Option<String>,
    pub device_id: Option<String>,
    pub teams_imported: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NativeBookmarksSyncInfo {
    pub version: u64,
    pub teams_count: u32,
    pub imported_from_remote: u32,
}

fn identity_info(dir: &std::path::Path, id: &zc::native::NativeIdentity) -> NativeIdentityInfo {
    let profile = zc::native::load_local_profile(dir);
    let reg = zc::native::load_team_registry(dir, None);
    NativeIdentityInfo {
        user_id: id.user_id().to_owned(),
        device_id: id.device_id().to_owned(),
        tier: id.tier().as_str().to_owned(),
        has_root_key: id.has_root_key(),
        display_name: profile.display_name,
        title: profile.title,
        default_edge_url: reg.default_edge_url,
    }
}

#[uniffi::export]
pub fn native_identity_load_or_create(
    identity_dir: String,
    device_id: String,
    device_name: String,
    platform: String,
) -> CoreResult<NativeIdentityInfo> {
    let dir = PathBuf::from(&identity_dir);
    let id = zc::native::NativeIdentity::load_or_create(&dir, &device_id, &device_name, &platform)?;
    Ok(identity_info(&dir, &id))
}

#[uniffi::export]
pub fn native_identity_export_recovery_key(identity_dir: String) -> CoreResult<String> {
    let dir = PathBuf::from(&identity_dir);
    let id = zc::native::NativeIdentity::load_existing(&dir)?
        .ok_or_else(|| zc::ClientError::Auth("native identity not initialized".into()))?;
    Ok(id.export_recovery_key()?)
}

#[uniffi::export]
pub fn native_identity_restore_recovery_key(
    identity_dir: String,
    device_id: String,
    device_name: String,
    platform: String,
    recovery_key: String,
) -> CoreResult<NativeIdentityInfo> {
    let dir = PathBuf::from(&identity_dir);
    let id = zc::native::NativeIdentity::restore_from_recovery_key(
        &dir,
        &device_id,
        &device_name,
        &platform,
        &recovery_key,
    )?;
    Ok(identity_info(&dir, &id))
}

#[uniffi::export]
pub fn native_identity_update_profile(
    identity_dir: String,
    display_name: Option<String>,
    title: Option<String>,
) -> CoreResult<()> {
    let dir = PathBuf::from(&identity_dir);
    let mut prof = zc::native::load_local_profile(&dir);
    if let Some(name) = display_name {
        let trimmed = name.trim();
        prof.display_name = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    if let Some(t) = title {
        let trimmed = t.trim();
        prof.title = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    zc::native::save_local_profile(&dir, &prof)?;
    Ok(())
}

#[uniffi::export]
pub fn native_teams_list(identity_dir: String) -> Vec<NativeTeamInfo> {
    let dir = PathBuf::from(&identity_dir);
    zc::native::load_team_registry(&dir, None)
        .teams
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn native_team_remove(identity_dir: String, org_id: String) -> CoreResult<()> {
    let dir = PathBuf::from(&identity_dir);
    zc::native::remove_team(&dir, &org_id)?;
    Ok(())
}

#[uniffi::export]
pub async fn native_team_create(
    identity_dir: String,
    device_id: String,
    device_name: String,
    platform: String,
    name: String,
    edge_url: Option<String>,
    server_secret: Option<String>,
) -> CoreResult<NativeTeamInfo> {
    let dir = PathBuf::from(&identity_dir);
    let id = zc::native::NativeIdentity::load_or_create(&dir, &device_id, &device_name, &platform)?;
    let entry = zc::native::create_native_team(
        &dir,
        &id,
        &name,
        edge_url.as_deref(),
        server_secret.as_deref(),
    )
    .await?;
    Ok(entry.into())
}

#[uniffi::export]
pub async fn native_team_preview_invite(
    identity_dir: String,
    device_id: String,
    device_name: String,
    platform: String,
    input: String,
    edge_url: Option<String>,
) -> CoreResult<NativeInvitePreviewInfo> {
    let dir = PathBuf::from(&identity_dir);
    let id = zc::native::NativeIdentity::load_or_create(&dir, &device_id, &device_name, &platform)?;
    let p = zc::native::preview_team_invite(&dir, &id, &input, edge_url.as_deref()).await?;
    Ok(NativeInvitePreviewInfo {
        org_id: p.org_id,
        org_name: p.org_name,
        edge_url: p.edge_url,
        is_custom_edge: p.is_custom_edge,
        member_count: p.member_count,
        role: p.role,
        require_approval: p.require_approval,
        expires_at: p.expires_at,
    })
}

#[uniffi::export]
pub async fn native_team_redeem_invite(
    identity_dir: String,
    device_id: String,
    device_name: String,
    platform: String,
    input: String,
    edge_url: Option<String>,
    display_name: Option<String>,
) -> CoreResult<NativeRedeemInfo> {
    let dir = PathBuf::from(&identity_dir);
    let id = zc::native::NativeIdentity::load_or_create(&dir, &device_id, &device_name, &platform)?;
    let r = zc::native::redeem_team_invite(
        &dir,
        &id,
        &input,
        edge_url.as_deref(),
        display_name.as_deref(),
    )
    .await?;
    Ok(NativeRedeemInfo {
        status: r.status,
        org_id: r.org_id,
        name: r.name,
        edge_url: r.edge_url,
        role: r.role,
        request_id: r.request_id,
    })
}

#[uniffi::export]
pub async fn native_pair_request(
    identity_dir: String,
    device_id: String,
    device_name: String,
    platform: String,
    input: String,
    edge_url: Option<String>,
) -> CoreResult<NativePendingPairInfo> {
    let dir = PathBuf::from(&identity_dir);
    let p = zc::native::request_device_pairing(
        &dir,
        &device_id,
        &device_name,
        &platform,
        &input,
        edge_url.as_deref(),
    )
    .await?;
    Ok(NativePendingPairInfo {
        session_id: p.session_id,
        edge_url: p.edge_url,
        sas: p.sas,
        expires_at: p.expires_at,
    })
}

#[uniffi::export]
pub async fn native_pair_complete(
    identity_dir: String,
    session_id: String,
) -> CoreResult<NativePairResultInfo> {
    let dir = PathBuf::from(&identity_dir);
    let r = zc::native::complete_device_pairing(&dir, &session_id).await?;
    Ok(NativePairResultInfo {
        status: r.status,
        user_id: r.user_id,
        device_id: r.device_id,
        teams_imported: r.teams_imported,
    })
}

#[uniffi::export]
pub async fn native_bookmarks_sync(
    identity_dir: String,
    edge_url: Option<String>,
) -> CoreResult<NativeBookmarksSyncInfo> {
    let dir = PathBuf::from(&identity_dir);
    let id = zc::native::NativeIdentity::load_existing(&dir)?
        .ok_or_else(|| zc::ClientError::Auth("native identity not initialized".into()))?;
    let r = zc::native::sync_encrypted_bookmarks(&dir, &id, edge_url.as_deref()).await?;
    Ok(NativeBookmarksSyncInfo {
        version: r.version,
        teams_count: r.teams_count,
        imported_from_remote: r.imported_from_remote,
    })
}
