package dev.cielon.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.Icon
import androidx.compose.material3.LoadingIndicator
import androidx.compose.material3.MaterialShapes
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.toShape
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.cielon.android.design.LocalDarkTheme
import dev.cielon.android.design.ProjectColors
import uniffi.cielon_core.ChatIndicator
import uniffi.cielon_core.PresenceMember
import uniffi.cielon_core.PresenceState
import uniffi.cielon_core.SessionHostKind
import uniffi.cielon_core.SessionRow
import uniffi.cielon_core.ShareRole
import uniffi.cielon_core.SharedChatItem
import uniffi.cielon_core.projectColorIndex
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

fun segmentShape(index: Int, count: Int, outer: Dp = 24.dp, inner: Dp = 6.dp): Shape {
    val top = if (index == 0) outer else inner
    val bottom = if (index == count - 1) outer else inner
    return RoundedCornerShape(topStart = top, topEnd = top, bottomStart = bottom, bottomEnd = bottom)
}

@Composable
fun SectionHeader(text: String, modifier: Modifier = Modifier, trailing: @Composable (() -> Unit)? = null) {
    Box(modifier.fillMaxWidth().padding(start = 20.dp, end = 12.dp, top = 20.dp, bottom = 8.dp)) {
        Text(
            text,
            style = MaterialTheme.typography.labelLarge,
            color = MaterialTheme.colorScheme.primary,
            modifier = Modifier.align(Alignment.CenterStart),
        )
        trailing?.let { Box(Modifier.align(Alignment.CenterEnd)) { it() } }
    }
}

@Composable
fun SegmentedGroup(
    count: Int,
    modifier: Modifier = Modifier,
    item: @Composable (index: Int, shape: Shape) -> Unit,
) {
    Column(modifier.padding(horizontal = 12.dp)) {
        for (i in 0 until count) {
            item(i, segmentShape(i, count))
            if (i < count - 1) Spacer(Modifier.height(2.dp))
        }
    }
}

@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
fun ProjectTile(name: String?, colorIndex: Int, size: Dp = 40.dp, modifier: Modifier = Modifier) {
    val tone = ProjectColors.color(colorIndex, LocalDarkTheme.current)
    val shape = when {
        name == null -> CircleShape
        size < 28.dp -> RoundedCornerShape(size * 0.28f)
        else -> MaterialShapes.Cookie9Sided.toShape()
    }
    Box(
        modifier.size(size).clip(shape).background(tone.copy(alpha = 0.16f)),
        contentAlignment = Alignment.Center,
    ) {
        if (name != null) {
            val fontSize = (size.value * if (size < 28.dp) 0.62f else 0.42f).sp
            Text(
                name.trim().take(1).uppercase(),
                color = tone,
                fontWeight = FontWeight.SemiBold,
                fontSize = fontSize,
                style = androidx.compose.ui.text.TextStyle(
                    lineHeight = fontSize,
                    lineHeightStyle = androidx.compose.ui.text.style.LineHeightStyle(
                        androidx.compose.ui.text.style.LineHeightStyle.Alignment.Center,
                        androidx.compose.ui.text.style.LineHeightStyle.Trim.Both,
                    ),
                ),
            )
        } else {
            dev.cielon.android.design.ZIcon(dev.cielon.android.design.ZIcons.Home, null, Modifier.size(size * 0.5f), tint = tone)
        }
    }
}

fun SessionRow.colorIndex(): Int = (project?.colorIndex ?: projectColorIndex("home")).toInt()

@Composable
fun successColor(): Color = if (LocalDarkTheme.current) Color(0xFF34D399) else Color(0xFF15803D)

@Composable
fun warningColor(): Color = if (LocalDarkTheme.current) Color(0xFFFACC15) else Color(0xFFA16207)

@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
fun StatusLabel(row: SessionRow) {
    @Composable
    fun label(text: String, color: Color, dot: Boolean) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            if (dot) {
                Box(Modifier.size(7.dp).clip(CircleShape).background(color))
            } else {
                dev.cielon.android.design.ZIcon(dev.cielon.android.design.ZIcons.Check, null, Modifier.size(15.dp), tint = color)
            }
            Spacer(Modifier.width(5.dp))
            Text(text, style = MaterialTheme.typography.labelLarge, color = color)
        }
    }
    if (row.sendState == uniffi.cielon_core.SendState.FAILED) return label("Failed", MaterialTheme.colorScheme.error, dot = true)
    when (row.indicator) {
        ChatIndicator.WORKING, ChatIndicator.WAITING -> LoadingIndicator(Modifier.size(26.dp))
        ChatIndicator.AWAITING_INPUT -> label("Input", MaterialTheme.colorScheme.primary, dot = true)
        ChatIndicator.ERRORED -> label("Failed", MaterialTheme.colorScheme.error, dot = true)
        ChatIndicator.COMPLETED, ChatIndicator.IDLE -> if (row.indicator == ChatIndicator.COMPLETED && row.unseen) label("Done", successColor(), dot = false) else Row(verticalAlignment = Alignment.CenterVertically) {
            if (row.unseen) {
                Box(Modifier.size(7.dp).clip(CircleShape).background(MaterialTheme.colorScheme.primary))
                Spacer(Modifier.width(5.dp))
            }
            Text(row.timeLabel, style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.outline)
        }
    }
}

@Composable
fun composerContainer(): Color =
    if (LocalDarkTheme.current) MaterialTheme.colorScheme.surfaceContainerHigh else MaterialTheme.colorScheme.surfaceContainerLowest

@Composable
fun chipContainer(): Color =
    if (LocalDarkTheme.current) MaterialTheme.colorScheme.surfaceContainerHighest else MaterialTheme.colorScheme.surfaceContainer

@Composable
fun segmentedShapes(index: Int, count: Int): androidx.compose.material3.ListItemShapes =
    if (count == 1) {
        androidx.compose.material3.ListItemDefaults.shapes(shape = RoundedCornerShape(24.dp))
    } else {
        androidx.compose.material3.ListItemDefaults.segmentedShapes(index, count)
    }

@Composable
fun DialogSystemBars(lightIcons: Boolean = LocalDarkTheme.current) {
    val view = androidx.compose.ui.platform.LocalView.current
    androidx.compose.runtime.SideEffect {
        val window = (view.parent as? androidx.compose.ui.window.DialogWindowProvider)?.window ?: return@SideEffect
        androidx.core.view.WindowCompat.getInsetsController(window, view).apply {
            isAppearanceLightStatusBars = !lightIcons
            isAppearanceLightNavigationBars = !lightIcons
        }
    }
}

fun shareRoleLabel(role: ShareRole): String = when (role) {
    ShareRole.OWNER -> "Owner"
    ShareRole.DRIVER -> "Driver"
    ShareRole.VIEWER -> "Viewer"
    ShareRole.UNKNOWN -> "Shared"
}

fun hostKindLabel(kind: SessionHostKind): String = when (kind) {
    SessionHostKind.LOCAL -> "Local"
    SessionHostKind.PERSONAL_CLOUD -> "Cloud"
    SessionHostKind.ORG_CLOUD -> "Org Cloud"
    SessionHostKind.UNKNOWN -> "Remote"
}

fun presenceStateLabel(state: PresenceState): String = when (state) {
    PresenceState.VIEWING -> "Viewing"
    PresenceState.TYPING -> "Typing"
    PresenceState.COMMENTING -> "Commenting"
    PresenceState.LEFT -> "Left"
    PresenceState.UNKNOWN -> "Active"
}

fun activePresenceMembers(members: List<PresenceMember>): List<PresenceMember> =
    members.filter { it.state != PresenceState.LEFT }

fun displayMemberName(
    userId: String,
    currentUserId: String? = null,
    sharedChat: SharedChatItem? = null,
): String {
    if (!currentUserId.isNullOrBlank() && userId == currentUserId) return "You"
    if (sharedChat != null && userId == sharedChat.ownerUserId && !sharedChat.ownerName.isNullOrBlank()) {
        return sharedChat.ownerName!!
    }
    if (userId.startsWith("user-") && userId.length > 5) {
        return userId.removePrefix("user-").replaceFirstChar { it.uppercase() }
    }
    return userId.ifBlank { "Teammate" }
}

fun sharedOwnerLabel(item: SharedChatItem, currentUserId: String? = null): String =
    displayMemberName(item.ownerUserId, currentUserId, item)

fun isOwnedSharedChat(item: SharedChatItem, currentUserId: String? = null): Boolean =
    item.role == ShareRole.OWNER ||
        (!currentUserId.isNullOrBlank() && item.ownerUserId == currentUserId)

fun activeSharedChats(
    sharedChats: List<SharedChatItem>,
    archivedChatIds: Set<String> = emptySet(),
): List<SharedChatItem> = sharedChats.filter { !it.archived && it.chatId !in archivedChatIds }

fun activeSharedSectionItems(
    sharedChats: List<SharedChatItem>,
    localChatIds: Set<String>,
    currentUserId: String? = null,
): List<SharedChatItem> = sharedChats.filter { item ->
    if (item.archived) return@filter false
    !(isOwnedSharedChat(item, currentUserId) && item.chatId in localChatIds)
}

fun deleteSessionWarning(
    title: String,
    isCloud: Boolean,
    isShared: Boolean,
): String {
    val name = title.ifBlank { "New session" }
    val base = if (isCloud) {
        "\u201C$name\u201D and its Cloud machine will be permanently deleted, with anything not pushed from it."
    } else {
        "\u201C$name\u201D will be permanently deleted."
    }
    val sharedNote = if (isShared) {
        " Teammates will lose access and its Team Notes will be removed."
    } else {
        ""
    }
    return "$base$sharedNote This can\u2019t be undone."
}

fun normalizedOwnerDrivenReason(reason: String?): String? =
    reason?.trim()?.ifEmpty { null }

fun ownerDrivenTitle(reason: String?): String = when (normalizedOwnerDrivenReason(reason)) {
    "antigravity_consumer_oauth" -> "Owner-driven · Google Antigravity OAuth"
    "codex_consumer_oauth" -> "Owner-driven · OpenAI Codex OAuth"
    "claude_consumer_oauth" -> "Owner-driven · Claude OAuth"
    "unverified_provider_auth" -> "Owner-driven · Unverified provider auth"
    else -> "Owner-driven session"
}

fun ownerDrivenNotice(reason: String?): String = when (normalizedOwnerDrivenReason(reason)) {
    "antigravity_consumer_oauth" ->
        "Google Antigravity's Terms of Service keep individual OAuth accounts owner-driven. Use Team Notes or Fork & Propose — shared Driver access requires GEMINI_API_KEY, Google Cloud enterprise auth (agent-platform), or an Org Cloud sandbox."
    "codex_consumer_oauth" ->
        "OpenAI's Terms of Use keep individual ChatGPT/Codex OAuth accounts owner-driven. Use Team Notes or Fork & Propose — shared Driver access requires OPENAI_API_KEY or an Org Cloud sandbox."
    "claude_consumer_oauth" ->
        "Anthropic's Consumer Terms keep individual Claude OAuth accounts owner-driven. Use Team Notes or Fork & Propose — shared Driver access requires ANTHROPIC_API_KEY, enterprise auth (Bedrock, Vertex, or Foundry), or an Org Cloud sandbox."
    "unverified_provider_auth" ->
        "This agent's credential provenance cannot be verified as shareable across users, so it stays owner-driven. Use Team Notes or Fork & Propose — shared Driver access requires a verified API key, enterprise auth, or an Org Cloud sandbox."
    else ->
        "This provider's Terms keep individual OAuth accounts owner-driven. Use Team Notes or Fork & Propose — shared Driver access requires an API key, enterprise auth, or an Org Cloud sandbox."
}

fun providerTosErrorMessage(reason: String?): String = when (normalizedOwnerDrivenReason(reason)) {
    "antigravity_consumer_oauth" ->
        "Antigravity individual OAuth accounts are owner-driven under Google Antigravity's Terms of Service. Use Team Notes or Fork & Propose, or switch to GEMINI_API_KEY, Google Cloud enterprise auth (agent-platform), or an Org Cloud sandbox."
    "codex_consumer_oauth" ->
        "Codex individual OAuth accounts are owner-driven under OpenAI's Terms of Use. Use Team Notes or Fork & Propose, or switch to OPENAI_API_KEY or an Org Cloud sandbox."
    "claude_consumer_oauth" ->
        "Claude individual OAuth accounts are owner-driven under Anthropic's Consumer Terms. Use Team Notes or Fork & Propose, or switch to ANTHROPIC_API_KEY, enterprise auth (Bedrock, Vertex, or Foundry), or an Org Cloud sandbox."
    "unverified_provider_auth" ->
        "This agent's credential provenance cannot be verified as shareable across users, so it stays owner-driven. Use Team Notes or Fork & Propose, or switch to a verified API key, enterprise auth, or an Org Cloud sandbox."
    else ->
        "Individual OAuth accounts on this provider are owner-driven under its Terms. Use Team Notes or Fork & Propose, or switch to an API key, enterprise auth, or an Org Cloud sandbox."
}

fun detectProviderTosReason(rawMessage: String?, fallbackReason: String? = null): String? {
    val lower = rawMessage?.lowercase(Locale.US) ?: return null
    if (
        lower.contains("antigravity_consumer_oauth") ||
        (lower.contains("antigravity") &&
            (lower.contains("terms of service") || lower.contains("individual antigravity account")))
    ) {
        return "antigravity_consumer_oauth"
    }
    if (
        lower.contains("codex_consumer_oauth") ||
        (lower.contains("openai") && lower.contains("terms of use")) ||
        lower.contains("individual chatgpt/codex account") ||
        lower.contains("individual codex account") ||
        lower.contains("individual chatgpt account")
    ) {
        return "codex_consumer_oauth"
    }
    if (
        lower.contains("claude_consumer_oauth") ||
        (lower.contains("anthropic") && lower.contains("consumer terms")) ||
        lower.contains("individual claude account")
    ) {
        return "claude_consumer_oauth"
    }
    if (
        lower.contains("unverified_provider_auth") ||
        lower.contains("credential provenance cannot be verified") ||
        lower.contains("cannot be verified as shareable across users")
    ) {
        return "unverified_provider_auth"
    }
    if (lower.contains("provider_tos_owner_only")) {
        return normalizedOwnerDrivenReason(fallbackReason) ?: "provider_tos_owner_only"
    }
    return null
}

fun providerTosErrorFromMessage(rawMessage: String?, fallbackReason: String? = null): String? =
    detectProviderTosReason(rawMessage, fallbackReason)?.let(::providerTosErrorMessage)

fun providerTosError(e: Throwable, fallbackReason: String? = null): String? {
    val primary = dev.cielon.android.core.CloudStore.message(e)
    providerTosErrorFromMessage(primary, fallbackReason)?.let { return it }
    val rawMessage = e.message
    if (!rawMessage.isNullOrBlank() && rawMessage != primary) {
        providerTosErrorFromMessage(rawMessage, fallbackReason)?.let { return it }
    }
    val described = e.toString()
    if (described != primary && described != rawMessage) {
        return providerTosErrorFromMessage(described, fallbackReason)
    }
    return null
}

fun formatSendError(e: Throwable, ownerDrivenReason: String? = null): String =
    providerTosError(e, ownerDrivenReason) ?: "Couldn't send: ${dev.cielon.android.core.CloudStore.message(e)}"

fun canRequestControl(
    shareRole: ShareRole,
    isFrozen: Boolean,
    isArchived: Boolean,
    shareRemovalReason: String?,
    supportsControlGrants: Boolean,
    ownerDrivenReason: String?,
    drivingEnabled: Boolean = true,
): Boolean =
    drivingEnabled &&
        shareRole == ShareRole.VIEWER &&
        !isFrozen &&
        !isArchived &&
        shareRemovalReason.isNullOrBlank() &&
        supportsControlGrants &&
        normalizedOwnerDrivenReason(ownerDrivenReason) == null

fun isSessionReadOnly(
    isReadOnly: Boolean,
    isFrozen: Boolean,
    isArchived: Boolean = false,
    shareRole: ShareRole = ShareRole.VIEWER,
    shareRemovalReason: String? = null,
    ownerDrivenReason: String? = null,
): Boolean = isReadOnly ||
    isFrozen ||
    !shareRemovalReason.isNullOrBlank() ||
    (isArchived && shareRole != ShareRole.OWNER) ||
    (shareRole != ShareRole.OWNER && normalizedOwnerDrivenReason(ownerDrivenReason) != null)

fun readOnlyBannerText(
    isFrozen: Boolean,
    isReadOnly: Boolean,
    canFork: Boolean = true,
    isArchived: Boolean = false,
    shareRole: ShareRole = ShareRole.VIEWER,
    shareRemovalReason: String? = null,
    ownerDrivenReason: String? = null,
): String? {
    val odr = normalizedOwnerDrivenReason(ownerDrivenReason)
    return when {
        shareRemovalReason == "chat_deleted" -> "This shared chat was deleted"
        !shareRemovalReason.isNullOrBlank() -> "Access removed"
        isArchived && shareRole != ShareRole.OWNER -> "This shared chat is archived (read-only)"
        isFrozen -> if (canFork) "Frozen shared session — read-only. Fork to continue." else "Frozen shared session — read-only."
        shareRole != ShareRole.OWNER && odr != null -> ownerDrivenTitle(odr)
        isReadOnly -> "Viewer — read-only"
        else -> null
    }
}

fun readOnlyBannerDetail(
    shareRemovalReason: String?,
    isFrozen: Boolean = false,
    isArchived: Boolean = false,
    shareRole: ShareRole = ShareRole.VIEWER,
    ownerDrivenReason: String? = null,
): String? {
    val odr = normalizedOwnerDrivenReason(ownerDrivenReason)
    return when {
        shareRemovalReason == "chat_deleted" -> "The owner permanently deleted this conversation."
        !shareRemovalReason.isNullOrBlank() -> "You no longer have access to this shared chat."
        isArchived && shareRole != ShareRole.OWNER -> null
        isFrozen -> null
        shareRole != ShareRole.OWNER && odr != null -> ownerDrivenNotice(odr)
        else -> null
    }
}

fun readOnlyComposerPlaceholder(
    isArchived: Boolean,
    shareRole: ShareRole,
    shareRemovalReason: String?,
    ownerDrivenReason: String? = null,
): String = when {
    shareRemovalReason == "chat_deleted" -> "This shared chat was deleted"
    !shareRemovalReason.isNullOrBlank() -> "Access removed"
    isArchived && shareRole != ShareRole.OWNER -> "This shared chat is archived (read-only)"
    shareRole != ShareRole.OWNER && normalizedOwnerDrivenReason(ownerDrivenReason) != null ->
        "Owner-driven — use Team Notes or Fork"
    else -> "Read-only session"
}

enum class TeamNotesLockReason {
    Deleted,
    AccessRevoked,
    Archived,
    Unavailable,
}

fun teamNotesLockReason(
    shareRemovalReason: String?,
    isArchived: Boolean,
    shareRole: ShareRole,
    handleReadFailed: Boolean = false,
): TeamNotesLockReason? = when {
    handleReadFailed -> TeamNotesLockReason.Unavailable
    shareRemovalReason == "chat_deleted" -> TeamNotesLockReason.Deleted
    !shareRemovalReason.isNullOrBlank() -> TeamNotesLockReason.AccessRevoked
    isArchived && shareRole != ShareRole.OWNER -> TeamNotesLockReason.Archived
    else -> null
}

fun teamNotesLockNotice(reason: TeamNotesLockReason): String = when (reason) {
    TeamNotesLockReason.Deleted -> "This shared chat was deleted. Team Notes are read-only."
    TeamNotesLockReason.AccessRevoked -> "Access removed. Team Notes are read-only."
    TeamNotesLockReason.Archived -> "This shared chat is archived (read-only). Team Notes are read-only."
    TeamNotesLockReason.Unavailable -> "Team Notes are read-only."
}

fun controlGrantExpireMessage(reason: String?, ownerDrivenReason: String? = null): String? {
    val trimmed = reason?.trim()?.ifEmpty { null } ?: return null
    detectProviderTosReason(trimmed, ownerDrivenReason)?.let { tosReason ->
        return when (tosReason) {
            "antigravity_consumer_oauth" -> "Control ended — Google Antigravity individual OAuth accounts are owner-driven"
            "codex_consumer_oauth" -> "Control ended — OpenAI Codex individual OAuth accounts are owner-driven"
            "claude_consumer_oauth" -> "Control ended — Claude individual OAuth accounts are owner-driven"
            "unverified_provider_auth" -> "Control ended — this agent's credential provenance cannot be verified as shareable"
            else -> "Control ended — individual OAuth accounts are owner-driven under provider Terms"
        }
    }
    return when (trimmed) {
        "turn_consumed" -> "Control ended after the turn finished"
        "time_elapsed" -> "Control timed out"
        "share_frozen" -> "Control ended — this shared chat was frozen"
        "share_deleted" -> "Control ended — this shared chat was deleted"
        "share_archived" -> "Control ended — this shared chat was archived"
        "policy_denied" -> "Control ended by organization policy"
        "host_incompatible" -> "Control ended — host doesn't support control grants"
        "superseded" -> "Control transferred to another teammate"
        else -> "Control ended"
    }
}

fun formatRelativeTime(epochTimestamp: Long, nowMs: Long = System.currentTimeMillis()): String {
    if (epochTimestamp <= 0L) return ""
    val tsMs = if (epochTimestamp < 10_000_000_000L) epochTimestamp * 1000L else epochTimestamp
    val diffSec = ((nowMs - tsMs) / 1000L).coerceAtLeast(0L)
    return when {
        diffSec < 60L -> "Just now"
        diffSec < 3600L -> "${diffSec / 60L}m ago"
        diffSec < 86400L -> "${diffSec / 3600L}h ago"
        diffSec < 7L * 86400L -> "${diffSec / 86400L}d ago"
        else -> SimpleDateFormat("MMM d", Locale.getDefault()).format(Date(tsMs))
    }
}

@Composable
fun SharedBadge(modifier: Modifier = Modifier) {
    val scheme = MaterialTheme.colorScheme
    MultiplayerBadge(
        text = "Shared",
        containerColor = scheme.primaryContainer,
        contentColor = scheme.onPrimaryContainer,
        modifier = modifier,
        icon = dev.cielon.android.design.ZIcons.Share,
    )
}

@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
fun MultiplayerBadge(
    text: String,
    containerColor: Color,
    contentColor: Color,
    modifier: Modifier = Modifier,
    @androidx.annotation.DrawableRes icon: Int? = null,
) {
    Surface(
        shape = RoundedCornerShape(8.dp),
        color = containerColor,
        contentColor = contentColor,
        modifier = modifier,
    ) {
        Row(
            Modifier.padding(horizontal = 7.dp, vertical = 2.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (icon != null) {
                dev.cielon.android.design.ZIcon(icon, null, Modifier.size(12.dp))
                Spacer(Modifier.width(4.dp))
            }
            Text(text, style = MaterialTheme.typography.labelMediumEmphasized, maxLines = 1)
        }
    }
}
