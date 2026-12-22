package dev.cielon.android.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.LoadingIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import dev.cielon.android.core.AppModel
import dev.cielon.android.core.CloudStore
import dev.cielon.android.design.GeistMono
import dev.cielon.android.design.ZIcon
import dev.cielon.android.design.ZIcons
import uniffi.cielon_core.SessionComment
import uniffi.cielon_core.SessionHandle
import uniffi.cielon_core.ShareRole
import uniffi.cielon_core.SharedChatItem
import uniffi.cielon_core.SubscriptionState

internal const val TEAM_NOTES_BANNER =
    "Team Notes — Human-only discussion. Not visible to the coding agent."

private data class TeamNotesHandleState(
    val comments: List<SessionComment>,
    val commentsState: SubscriptionState,
    val shareRole: ShareRole,
    val isArchived: Boolean,
    val shareRemovalReason: String?,
    val readFailed: Boolean,
)

private fun readTeamNotesHandleState(handle: SessionHandle): TeamNotesHandleState {
    val roleResult = runCatching { handle.shareRole() }
    val archivedResult = runCatching { handle.isArchived() }
    val removalResult = runCatching { handle.shareRemovalReason() }
    val failed = roleResult.isFailure || archivedResult.isFailure || removalResult.isFailure
    return TeamNotesHandleState(
        comments = runCatching { handle.comments() }.getOrDefault(emptyList()),
        commentsState = runCatching { handle.commentsState() }.getOrDefault(SubscriptionState.UNKNOWN),
        shareRole = roleResult.getOrDefault(ShareRole.VIEWER),
        isArchived = archivedResult.getOrDefault(false),
        shareRemovalReason = removalResult.getOrNull(),
        readFailed = failed,
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun TeamNotesSheet(
    model: AppModel,
    chatId: String,
    handle: SessionHandle,
    initialReplyToMessageId: String? = null,
    onDismiss: () -> Unit,
) {
    val sheet = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheet,
        containerColor = MaterialTheme.colorScheme.surfaceContainerLow,
    ) {
        TeamNotesPanel(
            model = model,
            chatId = chatId,
            handle = handle,
            initialReplyToMessageId = initialReplyToMessageId,
            modifier = Modifier.fillMaxWidth().fillMaxHeight(0.86f),
        )
    }
}

@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
fun TeamNotesPanel(
    model: AppModel,
    chatId: String,
    handle: SessionHandle,
    modifier: Modifier = Modifier,
    initialReplyToMessageId: String? = null,
    showHeader: Boolean = true,
) {
    val workspace by model.workspace.collectAsState()
    val sharedChats by model.sharedChats.collectAsState()
    val sharedChat = remember(sharedChats, chatId) { sharedChats.firstOrNull { it.chatId == chatId } }
    val currentUserId = remember(workspace, sharedChats) { model.currentUserId() }

    var handleState by remember(chatId, handle) {
        mutableStateOf(readTeamNotesHandleState(handle))
    }

    fun syncFromHandle() {
        handleState = readTeamNotesHandleState(handle)
    }

    LaunchedEffect(chatId, handle) {
        syncFromHandle()
        model.sessionEvents.collect { if (it == chatId) syncFromHandle() }
    }
    LaunchedEffect(sharedChats, workspace) {
        syncFromHandle()
    }

    val comments = handleState.comments
    val commentsState = handleState.commentsState
    val shareRole = handleState.shareRole
    val effectiveArchived = handleState.isArchived || sharedChat?.archived == true
    val lockReason = teamNotesLockReason(
        shareRemovalReason = handleState.shareRemovalReason,
        isArchived = effectiveArchived,
        shareRole = shareRole,
        handleReadFailed = handleState.readFailed,
    )
    val notesReadOnly = lockReason != null

    var nowMs by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(Unit) {
        while (true) {
            delay(30_000L)
            nowMs = System.currentTimeMillis()
        }
    }

    var body by remember(chatId) { mutableStateOf("") }
    var replyToMessageId by remember(chatId, initialReplyToMessageId) { mutableStateOf(initialReplyToMessageId) }
    var posting by remember { mutableStateOf(false) }
    var deletingId by remember { mutableStateOf<String?>(null) }
    var editingComment by remember { mutableStateOf<SessionComment?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()
    val listState = rememberLazyListState()

    LaunchedEffect(notesReadOnly) {
        if (notesReadOnly) {
            replyToMessageId = null
            editingComment = null
        }
    }

    val activeCount = remember(comments) { comments.count { it.deletedAt == null } }
    LaunchedEffect(comments.size) {
        if (comments.isNotEmpty()) {
            runCatching { listState.animateScrollToItem(comments.lastIndex) }
        }
    }

    fun sendNote() {
        if (notesReadOnly) return
        val text = body.trim()
        if (text.isEmpty() || posting) return
        posting = true
        error = null
        val reply = replyToMessageId?.takeIf { it.isNotBlank() }
        scope.launch {
            try {
                handle.postComment(text, reply)
                body = ""
                replyToMessageId = null
                syncFromHandle()
            } catch (e: Exception) {
                error = CloudStore.message(e)
            } finally {
                posting = false
            }
        }
    }

    fun deleteNote(commentId: String) {
        if (notesReadOnly || deletingId != null) return
        deletingId = commentId
        error = null
        scope.launch {
            try {
                handle.deleteComment(commentId)
                syncFromHandle()
            } catch (e: Exception) {
                error = CloudStore.message(e)
            } finally {
                deletingId = null
            }
        }
    }

    val scheme = MaterialTheme.colorScheme
    Column(
        modifier = modifier
            .padding(horizontal = 16.dp)
            .imePadding()
            .navigationBarsPadding(),
    ) {
        if (showHeader) {
            Row(
                Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 8.dp, vertical = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text(
                    "Team Notes",
                    style = MaterialTheme.typography.headlineSmallEmphasized,
                    modifier = Modifier.weight(1f),
                )
                if (activeCount > 0) {
                    MultiplayerBadge(
                        "$activeCount",
                        scheme.primaryContainer,
                        scheme.onPrimaryContainer,
                    )
                }
            }
            Spacer(Modifier.height(8.dp))
        }

        Surface(
            shape = RoundedCornerShape(16.dp),
            color = scheme.secondaryContainer,
            contentColor = scheme.onSecondaryContainer,
            modifier = Modifier.fillMaxWidth(),
        ) {
            Row(
                Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                ZIcon(ZIcons.Info, null, Modifier.size(18.dp))
                Text(
                    TEAM_NOTES_BANNER,
                    style = MaterialTheme.typography.labelLarge,
                )
            }
        }

        lockReason?.let { reason ->
            TeamNotesLockBanner(reason, Modifier.padding(top = 8.dp))
        }

        CommentsStatusNotice(commentsState, Modifier.padding(top = 8.dp))

        Box(Modifier.weight(1f).fillMaxWidth().padding(top = 10.dp)) {
            if (comments.isEmpty() && commentsState != SubscriptionState.LOADING) {
                Column(
                    Modifier
                        .fillMaxSize()
                        .padding(horizontal = 24.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.Center,
                ) {
                    ZIcon(ZIcons.Chat, null, Modifier.size(36.dp), tint = scheme.outline)
                    Spacer(Modifier.height(10.dp))
                    Text("No team notes yet", style = MaterialTheme.typography.titleMedium)
                    Spacer(Modifier.height(4.dp))
                    Text(
                        "Leave notes for teammates without adding anything to the coding agent's context.",
                        style = MaterialTheme.typography.bodyMedium,
                        color = scheme.onSurfaceVariant,
                        textAlign = TextAlign.Center,
                    )
                }
            } else {
                LazyColumn(
                    state = listState,
                    contentPadding = PaddingValues(vertical = 4.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier.fillMaxSize(),
                ) {
                    itemsIndexed(comments, key = { _, c -> c.id }) { _, comment ->
                        val canDelete = !notesReadOnly && comment.deletedAt == null && (
                            (!currentUserId.isNullOrBlank() && comment.authorUserId == currentUserId) ||
                                shareRole == ShareRole.OWNER ||
                                model.isDemo
                            )
                        val canEdit = !notesReadOnly && comment.deletedAt == null && (
                            (!currentUserId.isNullOrBlank() && comment.authorUserId == currentUserId) ||
                                (model.isDemo && comment.authorUserId == "demo")
                            )
                        TeamNoteCard(
                            comment = comment,
                            allComments = comments,
                            currentUserId = currentUserId,
                            sharedChat = sharedChat,
                            nowMs = nowMs,
                            canReply = !notesReadOnly && comment.deletedAt == null,
                            canEdit = canEdit,
                            canDelete = canDelete,
                            deleting = deletingId == comment.id,
                            onReply = { replyToMessageId = comment.id },
                            onEdit = { editingComment = comment },
                            onDelete = { deleteNote(comment.id) },
                        )
                    }
                }
            }
        }

        error?.let { msg ->
            Text(
                msg,
                color = scheme.error,
                style = MaterialTheme.typography.bodySmall,
                modifier = Modifier.padding(horizontal = 4.dp, vertical = 4.dp),
            )
        }

        if (!notesReadOnly) {
            replyToMessageId?.let { targetId ->
                Surface(
                    shape = RoundedCornerShape(12.dp),
                    color = chipContainer(),
                    modifier = Modifier.fillMaxWidth().padding(bottom = 6.dp),
                ) {
                    Row(
                        Modifier.padding(start = 12.dp, end = 4.dp, top = 4.dp, bottom = 4.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        ZIcon(ZIcons.Chat, null, Modifier.size(14.dp), tint = scheme.primary)
                        Spacer(Modifier.width(8.dp))
                        Text(
                            "Replying to $targetId",
                            style = MaterialTheme.typography.labelMedium,
                            color = scheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                        IconButton(onClick = { replyToMessageId = null }, modifier = Modifier.size(28.dp)) {
                            ZIcon(ZIcons.Close, "Clear reply", Modifier.size(14.dp))
                        }
                    }
                }
            }
        }

        Row(
            Modifier
                .fillMaxWidth()
                .padding(top = 6.dp, bottom = 12.dp),
            verticalAlignment = Alignment.Bottom,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            OutlinedTextField(
                value = body,
                onValueChange = { if (!notesReadOnly) body = it },
                enabled = !notesReadOnly,
                readOnly = notesReadOnly,
                placeholder = {
                    Text(
                        if (lockReason != null) "Team Notes are read-only" else "Write a team note…",
                    )
                },
                maxLines = 4,
                shape = RoundedCornerShape(24.dp),
                modifier = Modifier.weight(1f),
            )
            FilledIconButton(
                onClick = ::sendNote,
                enabled = !notesReadOnly && body.isNotBlank() && !posting,
                shapes = IconButtonDefaults.shapes(),
                colors = IconButtonDefaults.filledIconButtonColors(
                    contentColor = Color.White,
                    disabledContainerColor = scheme.surfaceContainerHighest,
                    disabledContentColor = scheme.onSurfaceVariant.copy(alpha = 0.5f),
                ),
                modifier = Modifier.padding(bottom = 4.dp).size(44.dp),
            ) {
                if (posting) {
                    LoadingIndicator(Modifier.size(20.dp), color = androidx.compose.material3.LocalContentColor.current)
                } else {
                    ZIcon(ZIcons.Send, "Post team note", Modifier.size(20.dp))
                }
            }
        }
    }

    editingComment?.let { target ->
        var editedText by remember(target.id) { mutableStateOf(target.body) }
        var saving by remember(target.id) { mutableStateOf(false) }
        AlertDialog(
            onDismissRequest = { if (!saving) editingComment = null },
            icon = { ZIcon(ZIcons.Rename, null) },
            title = { Text("Edit team note") },
            text = {
                OutlinedTextField(
                    value = editedText,
                    onValueChange = { editedText = it },
                    minLines = 2,
                    maxLines = 6,
                    shape = RoundedCornerShape(16.dp),
                    modifier = Modifier.fillMaxWidth(),
                )
            },
            confirmButton = {
                TextButton(
                    onClick = {
                        val trimmed = editedText.trim()
                        if (notesReadOnly || trimmed.isEmpty() || saving) return@TextButton
                        saving = true
                        scope.launch {
                            try {
                                handle.editComment(target.id, trimmed)
                                editingComment = null
                                syncFromHandle()
                            } catch (e: Exception) {
                                error = CloudStore.message(e)
                            } finally {
                                saving = false
                            }
                        }
                    },
                    enabled = !notesReadOnly && editedText.isNotBlank() && !saving,
                ) { Text("Save") }
            },
            dismissButton = {
                TextButton(onClick = { editingComment = null }, enabled = !saving) { Text("Cancel") }
            },
        )
    }
}

@Composable
private fun TeamNotesLockBanner(reason: TeamNotesLockReason, modifier: Modifier = Modifier) {
    val scheme = MaterialTheme.colorScheme
    val (bg, fg, icon) = when (reason) {
        TeamNotesLockReason.Deleted -> Triple(scheme.errorContainer, scheme.onErrorContainer, ZIcons.Delete)
        TeamNotesLockReason.AccessRevoked -> Triple(scheme.errorContainer, scheme.onErrorContainer, ZIcons.Warning)
        TeamNotesLockReason.Archived -> Triple(scheme.surfaceContainerHigh, scheme.onSurfaceVariant, ZIcons.Archive)
        TeamNotesLockReason.Unavailable -> Triple(scheme.surfaceContainerHigh, scheme.onSurfaceVariant, ZIcons.Info)
    }
    Surface(
        shape = RoundedCornerShape(12.dp),
        color = bg,
        contentColor = fg,
        modifier = modifier.fillMaxWidth(),
    ) {
        Row(
            Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            ZIcon(icon, null, Modifier.size(16.dp))
            Text(teamNotesLockNotice(reason), style = MaterialTheme.typography.labelMedium)
        }
    }
}

@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
private fun CommentsStatusNotice(state: SubscriptionState, modifier: Modifier = Modifier) {
    val scheme = MaterialTheme.colorScheme
    when (state) {
        SubscriptionState.LOADING -> Surface(
            shape = RoundedCornerShape(12.dp),
            color = scheme.surfaceContainerHigh,
            modifier = modifier.fillMaxWidth(),
        ) {
            Row(
                Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                LoadingIndicator(Modifier.size(16.dp), color = scheme.primary)
                Text("Loading team notes…", style = MaterialTheme.typography.labelMedium, color = scheme.onSurfaceVariant)
            }
        }
        SubscriptionState.DISCONNECTED -> Surface(
            shape = RoundedCornerShape(12.dp),
            color = warningColor().copy(alpha = 0.14f),
            contentColor = warningColor(),
            modifier = modifier.fillMaxWidth(),
        ) {
            Row(
                Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                ZIcon(ZIcons.Offline, null, Modifier.size(16.dp))
                Text("Disconnected — showing cached team notes", style = MaterialTheme.typography.labelMedium)
            }
        }
        SubscriptionState.FAILED -> Surface(
            shape = RoundedCornerShape(12.dp),
            color = scheme.errorContainer,
            contentColor = scheme.onErrorContainer,
            modifier = modifier.fillMaxWidth(),
        ) {
            Row(
                Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                ZIcon(ZIcons.Warning, null, Modifier.size(16.dp))
                Text("Couldn't load team notes", style = MaterialTheme.typography.labelMedium)
            }
        }
        SubscriptionState.READY, SubscriptionState.UNKNOWN -> Unit
    }
}

@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
private fun TeamNoteCard(
    comment: SessionComment,
    allComments: List<SessionComment>,
    currentUserId: String?,
    sharedChat: SharedChatItem?,
    nowMs: Long,
    canReply: Boolean,
    canEdit: Boolean,
    canDelete: Boolean,
    deleting: Boolean,
    onReply: () -> Unit,
    onEdit: () -> Unit,
    onDelete: () -> Unit,
) {
    val scheme = MaterialTheme.colorScheme
    val author = displayMemberName(comment.authorUserId, currentUserId, sharedChat)
    val time = formatRelativeTime(comment.createdAt, nowMs)
    val isDeleted = comment.deletedAt != null

    if (isDeleted) {
        Surface(
            shape = RoundedCornerShape(16.dp),
            color = scheme.surfaceContainer,
            modifier = Modifier.fillMaxWidth(),
        ) {
            Row(
                Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text(
                    "Deleted note",
                    style = MaterialTheme.typography.bodyMedium,
                    fontStyle = FontStyle.Italic,
                    color = scheme.onSurfaceVariant.copy(alpha = 0.75f),
                    modifier = Modifier.weight(1f),
                )
                Text(
                    listOf(author, time).filter { it.isNotEmpty() }.joinToString(" · "),
                    style = MaterialTheme.typography.labelSmall,
                    color = scheme.outline,
                )
            }
        }
        return
    }

    Surface(
        shape = RoundedCornerShape(18.dp),
        color = cardColor(),
        border = BorderStroke(1.dp, scheme.outlineVariant),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Column(
            Modifier.padding(start = 14.dp, end = 8.dp, top = 10.dp, bottom = 12.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Row(
                    Modifier.weight(1f),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Text(
                        author,
                        style = MaterialTheme.typography.titleSmallEmphasized,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    if (time.isNotEmpty()) {
                        Text(
                            time,
                            style = MaterialTheme.typography.labelSmall,
                            color = scheme.onSurfaceVariant,
                        )
                    }
                    if (comment.editedAt != null) {
                        Text(
                            "(edited)",
                            style = MaterialTheme.typography.labelSmall,
                            color = scheme.outline,
                        )
                    }
                }
                if (canReply) {
                    IconButton(onClick = onReply, modifier = Modifier.size(30.dp)) {
                        ZIcon(ZIcons.Chat, "Reply to note", Modifier.size(16.dp), tint = scheme.onSurfaceVariant)
                    }
                }
                if (canEdit) {
                    IconButton(onClick = onEdit, modifier = Modifier.size(30.dp)) {
                        ZIcon(ZIcons.Rename, "Edit note", Modifier.size(16.dp), tint = scheme.onSurfaceVariant)
                    }
                }
                if (canDelete) {
                    IconButton(
                        onClick = onDelete,
                        enabled = !deleting,
                        modifier = Modifier.size(30.dp),
                    ) {
                        if (deleting) {
                            LoadingIndicator(Modifier.size(14.dp))
                        } else {
                            ZIcon(ZIcons.Delete, "Delete note", Modifier.size(16.dp), tint = scheme.error)
                        }
                    }
                }
            }

            comment.replyToMessageId?.takeIf { it.isNotBlank() }?.let { refId ->
                val parentNote = allComments.firstOrNull { it.id == refId && it.deletedAt == null }
                Surface(
                    shape = RoundedCornerShape(10.dp),
                    color = chipContainer(),
                    modifier = Modifier.fillMaxWidth().padding(end = 6.dp),
                ) {
                    Row(
                        Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        ZIcon(ZIcons.Chat, null, Modifier.size(13.dp), tint = scheme.primary)
                        Text(
                            if (parentNote != null) {
                                "${displayMemberName(parentNote.authorUserId, currentUserId, sharedChat)}: ${parentNote.body}"
                            } else {
                                "Reply to $refId"
                            },
                            style = MaterialTheme.typography.labelMedium,
                            fontFamily = if (parentNote == null) GeistMono else null,
                            color = scheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }

            SelectionContainer {
                Text(
                    comment.body,
                    style = MaterialTheme.typography.bodyMedium,
                    color = scheme.onSurface,
                    modifier = Modifier.padding(end = 6.dp),
                )
            }
        }
    }
}
