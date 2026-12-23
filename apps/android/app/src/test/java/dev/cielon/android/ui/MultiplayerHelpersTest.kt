package dev.cielon.android.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.cielon_core.ConnectivityState
import uniffi.cielon_core.CoreException
import uniffi.cielon_core.OrgShareRole
import uniffi.cielon_core.PresenceMember
import uniffi.cielon_core.PresenceState
import uniffi.cielon_core.SessionHostKind
import uniffi.cielon_core.ShareRole
import uniffi.cielon_core.SharedChatItem

class MultiplayerHelpersTest {
    private fun sharedItem(
        chatId: String = "chat-1",
        ownerUserId: String = "user-maya",
        ownerName: String? = null,
        role: ShareRole = ShareRole.VIEWER,
        hostKind: SessionHostKind = SessionHostKind.LOCAL,
        frozen: Boolean = false,
        readOnly: Boolean = true,
        supportsControlGrants: Boolean = false,
        archived: Boolean = false,
        ownerDrivenReason: String? = null,
    ) = SharedChatItem(
        chatId = chatId,
        rootChatId = chatId,
        orgId = "org-1",
        title = "Shared session",
        ownerUserId = ownerUserId,
        ownerName = ownerName,
        ownerAvatar = null,
        hostDeviceId = "dev-1",
        hostDeviceName = "Maya's Mac",
        hostKind = hostKind,
        role = role,
        orgRole = OrgShareRole.NONE,
        spaceId = null,
        repoId = null,
        githubRepo = null,
        branch = null,
        status = null,
        frozen = frozen,
        readOnly = readOnly,
        localTerminalOptIn = false,
        localWriteOptIn = false,
        ownerOnlyApprovals = true,
        aclVersion = 1uL,
        lastActivityAt = 1_700_000_000_000L,
        memberCount = 2u,
        supportsControlGrants = supportsControlGrants,
        archived = archived,
        ownerDrivenReason = ownerDrivenReason,
    )

    @Test
    fun role_and_host_labels_match_ui_badges() {
        assertEquals("Owner", shareRoleLabel(ShareRole.OWNER))
        assertEquals("Driver", shareRoleLabel(ShareRole.DRIVER))
        assertEquals("Viewer", shareRoleLabel(ShareRole.VIEWER))
        assertEquals("Shared", shareRoleLabel(ShareRole.UNKNOWN))

        assertEquals("Local", hostKindLabel(SessionHostKind.LOCAL))
        assertEquals("Cloud", hostKindLabel(SessionHostKind.PERSONAL_CLOUD))
        assertEquals("Org Cloud", hostKindLabel(SessionHostKind.ORG_CLOUD))
        assertEquals("Remote", hostKindLabel(SessionHostKind.UNKNOWN))
    }

    @Test
    fun presence_excludes_left_members_and_formats_states() {
        val members = listOf(
            PresenceMember("user-maya", "mac-1", PresenceState.TYPING, ShareRole.OWNER, 100L),
            PresenceMember("user-leo", "mac-2", PresenceState.LEFT, ShareRole.DRIVER, 200L),
            PresenceMember("demo", "android-1", PresenceState.COMMENTING, ShareRole.VIEWER, 300L),
        )
        val active = activePresenceMembers(members)
        assertEquals(2, active.size)
        assertEquals(listOf("user-maya", "demo"), active.map { it.userId })
        assertEquals("Viewing", presenceStateLabel(PresenceState.VIEWING))
        assertEquals("Typing", presenceStateLabel(PresenceState.TYPING))
        assertEquals("Commenting", presenceStateLabel(PresenceState.COMMENTING))
    }

    @Test
    fun member_name_resolves_self_owner_and_user_prefix() {
        val item = sharedItem(ownerUserId = "user_01ABC", ownerName = "Maya Lin")
        assertEquals("You", displayMemberName("user_me", currentUserId = "user_me", sharedChat = item))
        assertEquals("Maya Lin", displayMemberName("user_01ABC", currentUserId = "user_me", sharedChat = item))
        assertEquals("Leo", displayMemberName("user-leo", currentUserId = "user_me", sharedChat = item))
        assertEquals("Maya Lin", sharedOwnerLabel(item, currentUserId = "user_me"))
        assertEquals("You", sharedOwnerLabel(sharedItem(ownerUserId = "user_me", ownerName = "Me"), currentUserId = "user_me"))
    }

    @Test
    fun read_only_banner_distinguishes_frozen_and_viewer() {
        assertNull(readOnlyBannerText(isFrozen = false, isReadOnly = false))
        assertEquals("Viewer — read-only", readOnlyBannerText(isFrozen = false, isReadOnly = true))
        assertEquals(
            "Frozen shared session — read-only. Fork to continue.",
            readOnlyBannerText(isFrozen = true, isReadOnly = true),
        )
        assertEquals(
            "Frozen shared session — read-only.",
            readOnlyBannerText(isFrozen = true, isReadOnly = true, canFork = false),
        )
        assertEquals(
            "Offline — viewing cached history",
            bannerText(null, null, isCloud = false, ConnectivityState.OFFLINE, true, null, 10_000L, readOnly = true),
        )
    }

    @Test
    fun owned_shared_chats_are_deduplicated_out_of_shared_section() {
        val ownedInLocal = sharedItem(chatId = "chat-owned-local", ownerUserId = "user-me", role = ShareRole.OWNER, readOnly = false)
        val ownedByUserIdInLocal = sharedItem(chatId = "chat-owned-uid", ownerUserId = "user-me", role = ShareRole.DRIVER, readOnly = false)
        val ownedNotYetInLocal = sharedItem(chatId = "chat-owned-remote", ownerUserId = "user-me", role = ShareRole.OWNER, readOnly = false)
        val teammateViewer = sharedItem(chatId = "chat-viewer", ownerUserId = "user-maya", role = ShareRole.VIEWER, readOnly = true)
        val teammateDriver = sharedItem(chatId = "chat-driver", ownerUserId = "user-leo", role = ShareRole.DRIVER, readOnly = false)

        val visible = activeSharedSectionItems(
            sharedChats = listOf(ownedInLocal, ownedByUserIdInLocal, ownedNotYetInLocal, teammateViewer, teammateDriver),
            localChatIds = setOf("chat-owned-local", "chat-owned-uid"),
            currentUserId = "user-me",
        )
        assertEquals(listOf("chat-owned-remote", "chat-viewer", "chat-driver"), visible.map { it.chatId })
    }

    @Test
    fun archived_shared_chats_are_excluded_from_active_shared_lists() {
        val activeTeammate = sharedItem(chatId = "chat-active", role = ShareRole.VIEWER, archived = false)
        val archivedTeammate = sharedItem(chatId = "chat-arch-guest", role = ShareRole.DRIVER, archived = true)
        val archivedOwned = sharedItem(chatId = "chat-arch-owner", ownerUserId = "user-me", role = ShareRole.OWNER, archived = true)
        val locallyArchivedOwned = sharedItem(chatId = "chat-local-arch", ownerUserId = "user-me", role = ShareRole.OWNER, archived = false)

        val section = activeSharedSectionItems(
            sharedChats = listOf(activeTeammate, archivedTeammate, archivedOwned, locallyArchivedOwned),
            localChatIds = setOf("chat-arch-owner", "chat-local-arch"),
            currentUserId = "user-me",
        )
        assertEquals(listOf("chat-active"), section.map { it.chatId })

        val active = activeSharedChats(
            sharedChats = listOf(activeTeammate, archivedTeammate, archivedOwned, locallyArchivedOwned),
            archivedChatIds = setOf("chat-local-arch"),
        )
        assertEquals(listOf("chat-active"), active.map { it.chatId })
    }

    @Test
    fun delete_session_warning_includes_cloud_and_shared_teammate_warnings() {
        assertEquals(
            "\u201CFix parser\u201D will be permanently deleted. This can\u2019t be undone.",
            deleteSessionWarning("Fix parser", isCloud = false, isShared = false),
        )
        assertEquals(
            "\u201CFix parser\u201D and its Cloud machine will be permanently deleted, with anything not pushed from it. This can\u2019t be undone.",
            deleteSessionWarning("Fix parser", isCloud = true, isShared = false),
        )
        assertEquals(
            "\u201CFix parser\u201D will be permanently deleted. Teammates will lose access and its Team Notes will be removed. This can\u2019t be undone.",
            deleteSessionWarning("Fix parser", isCloud = false, isShared = true),
        )
        assertEquals(
            "\u201CFix parser\u201D and its Cloud machine will be permanently deleted, with anything not pushed from it. Teammates will lose access and its Team Notes will be removed. This can\u2019t be undone.",
            deleteSessionWarning("Fix parser", isCloud = true, isShared = true),
        )
        assertEquals(
            "\u201CNew session\u201D will be permanently deleted. This can\u2019t be undone.",
            deleteSessionWarning("   ", isCloud = false, isShared = false),
        )
    }

    @Test
    fun deleted_revoked_and_archived_guest_sessions_banner_and_readonly_state() {
        assertTrue(isSessionReadOnly(isReadOnly = false, isFrozen = false, isArchived = false, shareRole = ShareRole.DRIVER, shareRemovalReason = "chat_deleted"))
        assertEquals(
            "This shared chat was deleted",
            readOnlyBannerText(isFrozen = true, isReadOnly = true, isArchived = true, shareRole = ShareRole.DRIVER, shareRemovalReason = "chat_deleted"),
        )
        assertEquals("The owner permanently deleted this conversation.", readOnlyBannerDetail("chat_deleted"))
        assertEquals("This shared chat was deleted", readOnlyComposerPlaceholder(isArchived = false, shareRole = ShareRole.VIEWER, shareRemovalReason = "chat_deleted"))

        assertTrue(isSessionReadOnly(isReadOnly = false, isFrozen = false, isArchived = false, shareRole = ShareRole.DRIVER, shareRemovalReason = "access_revoked"))
        assertEquals(
            "Access removed",
            readOnlyBannerText(isFrozen = false, isReadOnly = true, shareRemovalReason = "access_revoked"),
        )
        assertEquals("You no longer have access to this shared chat.", readOnlyBannerDetail("access_revoked"))
        assertEquals("Access removed", readOnlyComposerPlaceholder(isArchived = false, shareRole = ShareRole.DRIVER, shareRemovalReason = "access_revoked"))

        assertTrue(isSessionReadOnly(isReadOnly = false, isFrozen = false, isArchived = true, shareRole = ShareRole.DRIVER, shareRemovalReason = null))
        assertEquals(
            "This shared chat is archived (read-only)",
            readOnlyBannerText(isFrozen = false, isReadOnly = true, isArchived = true, shareRole = ShareRole.DRIVER),
        )
        assertEquals(
            "This shared chat is archived (read-only)",
            readOnlyComposerPlaceholder(isArchived = true, shareRole = ShareRole.VIEWER, shareRemovalReason = null),
        )

        assertFalse(isSessionReadOnly(isReadOnly = false, isFrozen = false, isArchived = true, shareRole = ShareRole.OWNER, shareRemovalReason = null))
        assertNull(readOnlyBannerText(isFrozen = false, isReadOnly = false, isArchived = true, shareRole = ShareRole.OWNER))
        assertNull(readOnlyBannerDetail(null))
    }

    @Test
    fun team_notes_lock_reason_handles_deleted_revoked_archived_and_fail_closed() {
        assertEquals(
            TeamNotesLockReason.Deleted,
            teamNotesLockReason(shareRemovalReason = "chat_deleted", isArchived = false, shareRole = ShareRole.DRIVER),
        )
        assertEquals(
            "This shared chat was deleted. Team Notes are read-only.",
            teamNotesLockNotice(TeamNotesLockReason.Deleted),
        )

        assertEquals(
            TeamNotesLockReason.AccessRevoked,
            teamNotesLockReason(shareRemovalReason = "access_revoked", isArchived = false, shareRole = ShareRole.VIEWER),
        )
        assertEquals(
            "Access removed. Team Notes are read-only.",
            teamNotesLockNotice(TeamNotesLockReason.AccessRevoked),
        )

        assertEquals(
            TeamNotesLockReason.Archived,
            teamNotesLockReason(shareRemovalReason = null, isArchived = true, shareRole = ShareRole.DRIVER),
        )
        assertEquals(
            "This shared chat is archived (read-only). Team Notes are read-only.",
            teamNotesLockNotice(TeamNotesLockReason.Archived),
        )

        assertNull(teamNotesLockReason(shareRemovalReason = null, isArchived = true, shareRole = ShareRole.OWNER))
        assertNull(teamNotesLockReason(shareRemovalReason = null, isArchived = false, shareRole = ShareRole.VIEWER))

        assertEquals(
            TeamNotesLockReason.Unavailable,
            teamNotesLockReason(shareRemovalReason = null, isArchived = false, shareRole = ShareRole.OWNER, handleReadFailed = true),
        )
        assertEquals(
            "Team Notes are read-only.",
            teamNotesLockNotice(TeamNotesLockReason.Unavailable),
        )
    }

    @Test
    fun control_grant_expire_copy_covers_share_archived_and_share_deleted() {
        assertEquals("Control ended — this shared chat was archived", controlGrantExpireMessage("share_archived"))
        assertEquals("Control ended — this shared chat was deleted", controlGrantExpireMessage("share_deleted"))
        assertEquals("Control ended — this shared chat was frozen", controlGrantExpireMessage("share_frozen"))
        assertEquals("Control ended", controlGrantExpireMessage("unknown_reason"))
        assertNull(controlGrantExpireMessage(null))
        assertNull(controlGrantExpireMessage("  "))
        assertEquals(
            "Control ended — Google Antigravity individual OAuth accounts are owner-driven",
            controlGrantExpireMessage("provider_tos_owner_only", ownerDrivenReason = "antigravity_consumer_oauth"),
        )
        assertEquals(
            "Control ended — OpenAI Codex individual OAuth accounts are owner-driven",
            controlGrantExpireMessage("provider_tos_owner_only", ownerDrivenReason = "codex_consumer_oauth"),
        )
        assertEquals(
            "Control ended — Claude individual OAuth accounts are owner-driven",
            controlGrantExpireMessage("provider_tos_owner_only", ownerDrivenReason = "claude_consumer_oauth"),
        )
        assertEquals(
            "Control ended — this agent's credential provenance cannot be verified as shareable",
            controlGrantExpireMessage("provider_tos_owner_only", ownerDrivenReason = "unverified_provider_auth"),
        )
        assertEquals(
            "Control ended — individual OAuth accounts are owner-driven under provider Terms",
            controlGrantExpireMessage("provider_tos_owner_only"),
        )
    }

    @Test
    fun owner_driven_copy_covers_antigravity_codex_claude_and_generic_fallback() {
        assertEquals("Owner-driven · Google Antigravity OAuth", ownerDrivenTitle("antigravity_consumer_oauth"))
        assertTrue(ownerDrivenNotice("antigravity_consumer_oauth").contains("Google Antigravity's Terms of Service"))
        assertTrue(ownerDrivenNotice("antigravity_consumer_oauth").contains("Team Notes"))
        assertTrue(ownerDrivenNotice("antigravity_consumer_oauth").contains("Fork & Propose"))

        assertEquals("Owner-driven · OpenAI Codex OAuth", ownerDrivenTitle("codex_consumer_oauth"))
        assertTrue(ownerDrivenNotice("codex_consumer_oauth").contains("OpenAI's Terms of Use"))
        assertTrue(ownerDrivenNotice("codex_consumer_oauth").contains("OPENAI_API_KEY"))

        assertEquals("Owner-driven · Claude OAuth", ownerDrivenTitle("claude_consumer_oauth"))
        assertTrue(ownerDrivenNotice("claude_consumer_oauth").contains("Anthropic's Consumer Terms"))
        assertTrue(ownerDrivenNotice("claude_consumer_oauth").contains("ANTHROPIC_API_KEY"))

        assertEquals("Owner-driven · Unverified provider auth", ownerDrivenTitle("unverified_provider_auth"))
        assertTrue(ownerDrivenNotice("unverified_provider_auth").contains("credential provenance cannot be verified"))
        assertTrue(ownerDrivenNotice("unverified_provider_auth").contains("Team Notes"))
        assertTrue(ownerDrivenNotice("unverified_provider_auth").contains("Fork & Propose"))
        assertTrue(ownerDrivenNotice("unverified_provider_auth").contains("verified API key"))

        assertEquals("Owner-driven session", ownerDrivenTitle("provider_tos_owner_only"))
        assertTrue(ownerDrivenNotice("future_provider_oauth").contains("This provider's Terms keep individual OAuth accounts owner-driven"))
        assertNull(normalizedOwnerDrivenReason("   "))
    }

    @Test
    fun owner_driven_banner_and_readonly_apply_to_viewers_and_preserved_drivers_not_owners() {
        // Viewer on owner-driven session sees provider-specific notice + Team Notes remain writable.
        assertTrue(
            isSessionReadOnly(
                isReadOnly = true,
                isFrozen = false,
                shareRole = ShareRole.VIEWER,
                ownerDrivenReason = "antigravity_consumer_oauth",
            ),
        )
        assertEquals(
            "Owner-driven · Google Antigravity OAuth",
            readOnlyBannerText(
                isFrozen = false,
                isReadOnly = true,
                shareRole = ShareRole.VIEWER,
                ownerDrivenReason = "antigravity_consumer_oauth",
            ),
        )
        assertTrue(
            readOnlyBannerDetail(
                shareRemovalReason = null,
                shareRole = ShareRole.VIEWER,
                ownerDrivenReason = "antigravity_consumer_oauth",
            )?.contains("Team Notes or Fork & Propose") == true,
        )
        assertEquals(
            "Owner-driven — use Team Notes or Fork",
            readOnlyComposerPlaceholder(
                isArchived = false,
                shareRole = ShareRole.VIEWER,
                shareRemovalReason = null,
                ownerDrivenReason = "antigravity_consumer_oauth",
            ),
        )
        assertNull(teamNotesLockReason(shareRemovalReason = null, isArchived = false, shareRole = ShareRole.VIEWER))

        // Preserved permanent Driver sees owner-driven notice instead of misleading Driver mode.
        assertTrue(
            isSessionReadOnly(
                isReadOnly = false,
                isFrozen = false,
                shareRole = ShareRole.DRIVER,
                ownerDrivenReason = "codex_consumer_oauth",
            ),
        )
        assertEquals(
            "Owner-driven · OpenAI Codex OAuth",
            readOnlyBannerText(
                isFrozen = false,
                isReadOnly = false,
                shareRole = ShareRole.DRIVER,
                ownerDrivenReason = "codex_consumer_oauth",
            ),
        )
        assertTrue(
            readOnlyBannerDetail(
                shareRemovalReason = null,
                shareRole = ShareRole.DRIVER,
                ownerDrivenReason = "codex_consumer_oauth",
            )?.contains("OpenAI's Terms of Use") == true,
        )
        assertNull(teamNotesLockReason(shareRemovalReason = null, isArchived = false, shareRole = ShareRole.DRIVER))

        // Preserved permanent Driver with unverified_provider_auth also sees owner-driven notice.
        assertTrue(
            isSessionReadOnly(
                isReadOnly = false,
                isFrozen = false,
                shareRole = ShareRole.DRIVER,
                ownerDrivenReason = "unverified_provider_auth",
            ),
        )
        assertEquals(
            "Owner-driven · Unverified provider auth",
            readOnlyBannerText(
                isFrozen = false,
                isReadOnly = false,
                shareRole = ShareRole.DRIVER,
                ownerDrivenReason = "unverified_provider_auth",
            ),
        )
        assertTrue(
            readOnlyBannerDetail(
                shareRemovalReason = null,
                shareRole = ShareRole.DRIVER,
                ownerDrivenReason = "unverified_provider_auth",
            )?.contains("credential provenance cannot be verified") == true,
        )
        assertNull(teamNotesLockReason(shareRemovalReason = null, isArchived = false, shareRole = ShareRole.DRIVER))

        // Owner can still drive their own consumer OAuth session normally.
        assertFalse(
            isSessionReadOnly(
                isReadOnly = false,
                isFrozen = false,
                shareRole = ShareRole.OWNER,
                ownerDrivenReason = "claude_consumer_oauth",
            ),
        )
        assertNull(
            readOnlyBannerText(
                isFrozen = false,
                isReadOnly = false,
                shareRole = ShareRole.OWNER,
                ownerDrivenReason = "claude_consumer_oauth",
            ),
        )
        assertNull(
            readOnlyBannerDetail(
                shareRemovalReason = null,
                shareRole = ShareRole.OWNER,
                ownerDrivenReason = "claude_consumer_oauth",
            ),
        )

        // Higher-severity lifecycle states take precedence over owner-driven.
        assertEquals(
            "This shared chat was deleted",
            readOnlyBannerText(
                isFrozen = false,
                isReadOnly = true,
                shareRole = ShareRole.DRIVER,
                shareRemovalReason = "chat_deleted",
                ownerDrivenReason = "antigravity_consumer_oauth",
            ),
        )
        assertEquals(
            "Frozen shared session — read-only. Fork to continue.",
            readOnlyBannerText(
                isFrozen = true,
                isReadOnly = true,
                shareRole = ShareRole.VIEWER,
                ownerDrivenReason = "antigravity_consumer_oauth",
            ),
        )
    }

    @Test
    fun request_control_disabled_when_owner_driven_reason_is_present() {
        assertTrue(
            canRequestControl(
                shareRole = ShareRole.VIEWER,
                isFrozen = false,
                isArchived = false,
                shareRemovalReason = null,
                supportsControlGrants = true,
                ownerDrivenReason = null,
                drivingEnabled = true,
            ),
        )
        assertFalse(
            canRequestControl(
                shareRole = ShareRole.VIEWER,
                isFrozen = false,
                isArchived = false,
                shareRemovalReason = null,
                supportsControlGrants = true,
                ownerDrivenReason = "antigravity_consumer_oauth",
                drivingEnabled = true,
            ),
        )
        assertFalse(
            canRequestControl(
                shareRole = ShareRole.VIEWER,
                isFrozen = false,
                isArchived = false,
                shareRemovalReason = null,
                supportsControlGrants = true,
                ownerDrivenReason = "unverified_provider_auth",
                drivingEnabled = true,
            ),
        )
        assertFalse(
            canRequestControl(
                shareRole = ShareRole.VIEWER,
                isFrozen = false,
                isArchived = false,
                shareRemovalReason = null,
                supportsControlGrants = false,
                ownerDrivenReason = null,
                drivingEnabled = true,
            ),
        )
        assertFalse(
            canRequestControl(
                shareRole = ShareRole.DRIVER,
                isFrozen = false,
                isArchived = false,
                shareRemovalReason = null,
                supportsControlGrants = true,
                ownerDrivenReason = null,
                drivingEnabled = true,
            ),
        )
    }

    @Test
    fun provider_tos_error_mapping_handles_tagged_json_raw_and_generic_fallback() {
        val agyTagged = providerTosErrorFromMessage("provider_tos_owner_only:antigravity_consumer_oauth")
        assertTrue(agyTagged?.contains("Google Antigravity's Terms of Service") == true)

        val codexJson = providerTosErrorFromMessage(
            """HTTP 403 Forbidden: {"error":"provider_tos_owner_only","reason":"codex_consumer_oauth"}""",
        )
        assertTrue(codexJson?.contains("OpenAI's Terms of Use") == true)

        val claudeRaw = providerTosErrorFromMessage(
            "Anthropic Consumer Terms do not allow sharing an individual Claude account across users.",
        )
        assertTrue(claudeRaw?.contains("Anthropic's Consumer Terms") == true)

        val unverifiedTagged = providerTosErrorFromMessage("provider_tos_owner_only:unverified_provider_auth")
        assertTrue(unverifiedTagged?.contains("credential provenance cannot be verified") == true)

        val unverifiedJson = providerTosErrorFromMessage(
            """HTTP 403 Forbidden: {"error":"provider_tos_owner_only","reason":"unverified_provider_auth"}""",
        )
        assertTrue(unverifiedJson?.contains("credential provenance cannot be verified") == true)

        val unverifiedRaw = providerTosErrorFromMessage(
            "This agent's credential provenance cannot be verified as shareable across users. Keep teammates as Viewers (Team Notes and Fork & Propose remain available), or use a verified API key / enterprise auth / Org Cloud for shared driving.",
        )
        assertTrue(unverifiedRaw?.contains("verified API key") == true)

        val unverifiedFallback = providerTosErrorFromMessage(
            "provider_tos_owner_only",
            fallbackReason = "unverified_provider_auth",
        )
        assertTrue(unverifiedFallback?.contains("credential provenance cannot be verified") == true)

        val bareWithFallback = providerTosErrorFromMessage(
            "provider_tos_owner_only",
            fallbackReason = "claude_consumer_oauth",
        )
        assertTrue(bareWithFallback?.contains("Anthropic's Consumer Terms") == true)

        val bareGeneric = providerTosErrorFromMessage("provider_tos_owner_only")
        assertTrue(bareGeneric?.contains("Individual OAuth accounts on this provider are owner-driven") == true)

        assertNull(providerTosErrorFromMessage("network timeout"))

        val hostErr = CoreException.HostException("provider_tos_owner_only:codex_consumer_oauth")
        val mappedSend = formatSendError(hostErr)
        assertTrue(mappedSend.contains("OpenAI's Terms of Use"))
        assertFalse(mappedSend.contains("Couldn't send"))

        val regularErr = CoreException.Network("offline")
        assertEquals("Couldn't send: offline", formatSendError(regularErr))

        val ownerDrivenShare = sharedItem(
            chatId = "chat-agy",
            role = ShareRole.DRIVER,
            readOnly = false,
            supportsControlGrants = false,
            ownerDrivenReason = "antigravity_consumer_oauth",
        )
        assertEquals("antigravity_consumer_oauth", ownerDrivenShare.ownerDrivenReason)
    }

    @Test
    fun tablet_shell_clears_selection_and_inspector_when_selected_chat_removed() {
        val shell = TabletShellState()
        shell.select("chat-1")
        shell.toggleCompanions("chat-1", null)
        assertEquals("chat-1", shell.selected)
        assertTrue(shell.inspectorShown)

        shell.clearIfSelected("chat-other")
        assertEquals("chat-1", shell.selected)
        assertTrue(shell.inspectorShown)

        shell.clearIfSelected("chat-1")
        assertNull(shell.selected)
        assertFalse(shell.inspectorShown)

        shell.select("chat-2")
        shell.push("chat-2", InspectorPage.SideChat("side-1"))
        shell.clearIfSelected("side-1")
        assertEquals("chat-2", shell.selected)
        assertTrue(shell.inspector.none { it is InspectorPage.SideChat && it.id == "side-1" })
    }

    @Test
    fun relative_time_handles_seconds_and_milliseconds() {
        val nowMs = 1_700_000_600_000L
        assertEquals("Just now", formatRelativeTime(nowMs - 15_000L, nowMs))
        assertEquals("10m ago", formatRelativeTime(nowMs - 600_000L, nowMs))
        assertEquals("10m ago", formatRelativeTime((nowMs - 600_000L) / 1000L, nowMs))
        assertEquals("2h ago", formatRelativeTime(nowMs - 7_200_000L, nowMs))
        assertEquals("", formatRelativeTime(0L, nowMs))
    }
}
