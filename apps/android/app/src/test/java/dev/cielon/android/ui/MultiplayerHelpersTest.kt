package dev.cielon.android.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import uniffi.zeron_core.ConnectivityState
import uniffi.zeron_core.OrgShareRole
import uniffi.zeron_core.PresenceMember
import uniffi.zeron_core.PresenceState
import uniffi.zeron_core.SessionHostKind
import uniffi.zeron_core.ShareRole
import uniffi.zeron_core.SharedChatItem

class MultiplayerHelpersTest {
    private fun sharedItem(
        ownerUserId: String = "user-maya",
        ownerName: String? = null,
        role: ShareRole = ShareRole.VIEWER,
        hostKind: SessionHostKind = SessionHostKind.LOCAL,
        frozen: Boolean = false,
        readOnly: Boolean = true,
    ) = SharedChatItem(
        chatId = "chat-1",
        rootChatId = "chat-1",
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
    fun relative_time_handles_seconds_and_milliseconds() {
        val nowMs = 1_700_000_600_000L
        assertEquals("Just now", formatRelativeTime(nowMs - 15_000L, nowMs))
        assertEquals("10m ago", formatRelativeTime(nowMs - 600_000L, nowMs))
        assertEquals("10m ago", formatRelativeTime((nowMs - 600_000L) / 1000L, nowMs))
        assertEquals("2h ago", formatRelativeTime(nowMs - 7_200_000L, nowMs))
        assertEquals("", formatRelativeTime(0L, nowMs))
    }
}
