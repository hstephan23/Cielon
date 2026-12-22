package dev.cielon.android.ui

import android.content.Intent
import android.graphics.BitmapFactory
import android.net.Uri
import androidx.browser.customtabs.CustomTabsIntent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.LoadingIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SegmentedListItem
import androidx.compose.material3.SmallFloatingActionButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.graphics.ImageBitmap
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import dev.cielon.android.core.AppModel
import dev.cielon.android.core.forkChatError
import dev.cielon.android.design.Geist
import dev.cielon.android.design.GeistMono
import dev.cielon.android.design.ZIcon
import dev.cielon.android.design.ZIcons
import dev.cielon.android.transcript.Transcript
import dev.cielon.android.transcript.TranscriptActions
import dev.cielon.android.transcript.TranscriptState
import uniffi.cielon_core.CloudScope
import uniffi.cielon_core.ComposerState
import uniffi.cielon_core.ConnectivityState
import uniffi.cielon_core.ForkTarget
import uniffi.cielon_core.OrgFeatures
import uniffi.cielon_core.OrgPolicies
import uniffi.cielon_core.PresenceMember
import uniffi.cielon_core.PresenceState
import uniffi.cielon_core.ProjectView
import uniffi.cielon_core.SendState
import uniffi.cielon_core.SessionComment
import uniffi.cielon_core.SessionHandle
import uniffi.cielon_core.SessionHostKind
import uniffi.cielon_core.SessionRow
import uniffi.cielon_core.ShareRole
import uniffi.cielon_core.SharedChatItem
import uniffi.cielon_core.SubscriptionState
import uniffi.cielon_core.TranscriptLoad

private data class TextSheet(val title: String, val text: String, val mono: Boolean)

private data class SessionMultiplayerState(
    val shareRole: ShareRole,
    val isReadOnly: Boolean,
    val isFrozen: Boolean,
    val isArchived: Boolean,
    val shareRemovalReason: String?,
    val ownerDrivenReason: String?,
    val supportsControlGrants: Boolean,
    val hostKind: SessionHostKind,
    val presence: List<PresenceMember>,
    val comments: List<SessionComment>,
    val commentsState: SubscriptionState,
)

private fun readMultiplayerState(handle: SessionHandle): SessionMultiplayerState {
    val ownerDrivenReason = normalizedOwnerDrivenReason(runCatching { handle.ownerDrivenReason() }.getOrNull())
    val supportsControlGrants = ownerDrivenReason == null && runCatching { handle.supportsControlGrants() }.getOrDefault(false)
    return SessionMultiplayerState(
        shareRole = runCatching { handle.shareRole() }.getOrDefault(ShareRole.VIEWER),
        isReadOnly = runCatching { handle.isReadOnly() }.getOrDefault(true),
        isFrozen = runCatching { handle.isFrozen() }.getOrDefault(false),
        isArchived = runCatching { handle.isArchived() }.getOrDefault(false),
        shareRemovalReason = runCatching { handle.shareRemovalReason() }.getOrNull(),
        ownerDrivenReason = ownerDrivenReason,
        supportsControlGrants = supportsControlGrants,
        hostKind = runCatching { handle.hostKind() }.getOrDefault(SessionHostKind.LOCAL),
        presence = runCatching { handle.presence() }.getOrDefault(emptyList()),
        comments = runCatching { handle.comments() }.getOrDefault(emptyList()),
        commentsState = runCatching { handle.commentsState() }.getOrDefault(SubscriptionState.UNKNOWN),
    )
}

@OptIn(ExperimentalMaterial3Api::class, ExperimentalMaterial3ExpressiveApi::class)
@Composable
fun SessionScreen(
    model: AppModel,
    chatId: String,
    onBack: () -> Unit,
    onOpenVoice: () -> Unit = {},
    onVoiceSettings: () -> Unit = {},
    onOpenSideChat: (String) -> Unit = {},
    onOpenChat: (String) -> Unit = {},
    onOpenTerminal: (chatId: String, terminalId: String?) -> Unit = { _, _ -> },
    onOpenSubagent: (parentId: String, docId: String, title: String, running: Boolean) -> Unit = { _, _, _, _ -> },
    openCompanion: String? = null,
    sendOnOpen: String? = null,
    onOpenAccounts: (AccountsTarget, signIn: Boolean) -> Unit = { _, _ -> },
    onOpenBilling: () -> Unit = {},
    onShowCompanions: ((CompanionSection?) -> Unit)? = null,
) {
    val client by model.client.collectAsState()
    val core = client ?: return
    val handle: SessionHandle = remember(chatId) { runCatching { core.openSession(chatId) }.getOrNull() } ?: run {
        LaunchedEffect(chatId) {
            model.toast("Couldn't open session. Try again.")
            onBack()
        }
        return
    }
    val transcript = remember(chatId) { TranscriptState() }
    val density = LocalDensity.current.density
    var composer by remember(chatId) { mutableStateOf(handle.composer()) }
    var multiplayer by remember(chatId, handle) { mutableStateOf(readMultiplayerState(handle)) }
    val workspace by model.workspace.collectAsState()
    val sharedChats by model.sharedChats.collectAsState()
    val orgPolicies by model.orgPolicies.collectAsState()
    val orgFeatures by model.orgFeatures.collectAsState()
    val connectivity by model.connectivity.collectAsState()
    val row = remember(workspace, chatId) { model.row(chatId) }
    val sharedChat = remember(sharedChats, chatId) { sharedChats.firstOrNull { it.chatId == chatId } }
    val currentUserId = remember(workspace, sharedChats) { model.currentUserId() }
    val isArchived = multiplayer.isArchived || sharedChat?.archived == true || row?.archived == true
    val shareRemovalReason = multiplayer.shareRemovalReason
    val ownerDrivenReason = normalizedOwnerDrivenReason(multiplayer.ownerDrivenReason ?: sharedChat?.ownerDrivenReason)
    val isOwnerDrivenGuest = ownerDrivenReason != null && multiplayer.shareRole != ShareRole.OWNER
    val isRemoved = !shareRemovalReason.isNullOrBlank()
    val isArchivedGuest = isArchived && multiplayer.shareRole != ShareRole.OWNER
    val isShared = sharedChat != null ||
        multiplayer.shareRole != ShareRole.OWNER ||
        multiplayer.isReadOnly ||
        multiplayer.isFrozen ||
        isRemoved ||
        ownerDrivenReason != null ||
        multiplayer.presence.isNotEmpty() ||
        multiplayer.comments.isNotEmpty()
    val readOnlySession = isSessionReadOnly(
        isReadOnly = multiplayer.isReadOnly,
        isFrozen = multiplayer.isFrozen,
        isArchived = isArchived,
        shareRole = multiplayer.shareRole,
        shareRemovalReason = shareRemovalReason,
        ownerDrivenReason = ownerDrivenReason,
    )
    val canForkSession = orgFeatures.driving && !isRemoved

    DisposableEffect(chatId) {
        transcript.engine.attach(core, chatId)
        val deviceId = model.chatDeviceId(chatId) ?: handle.composer().host.deviceId.takeIf { it.isNotEmpty() }
        deviceId?.let { transcript.setVisualSource(core, it, maxOf(2f, density)) }
        handle.setViewAttached(true)
        model.markSeen(chatId)
        model.openChats.add(chatId)
        onDispose {
            model.openChats.remove(chatId)
            handle.setViewAttached(false)
            transcript.close()
            model.markSeen(chatId)
            val unused = runCatching { handle.transcriptStatus().let { it.entryCount == 0u && it.pendingCount == 0u } && handle.composer().queue.isEmpty() }.getOrDefault(false)
            if (model.isFreshSideChat(chatId) && unused && model.drafts.load(chatId).isEmpty() && model.row(chatId)?.preview == null) {
                model.forgetFreshSideChat(chatId)
                model.delete(chatId)
            }
        }
    }

    DisposableEffect(chatId, isShared, isRemoved, isArchivedGuest) {
        if (isShared && !isRemoved && !isArchivedGuest) {
            model.setPresenceBestEffort(handle, PresenceState.VIEWING)
        }
        onDispose {
            if (isShared && !isRemoved && !isArchivedGuest) {
                model.setPresenceBestEffort(handle, PresenceState.LEFT)
            }
        }
    }

    LaunchedEffect(chatId, handle) {
        composer = handle.composer()
        multiplayer = readMultiplayerState(handle)
        model.sessionEvents.collect {
            if (it == chatId) {
                composer = handle.composer()
                multiplayer = readMultiplayerState(handle)
            }
        }
    }
    LaunchedEffect(chatId, sharedChats, workspace) {
        multiplayer = readMultiplayerState(handle)
    }
    LaunchedEffect(chatId) { model.workspace.collect { runCatching { transcript.engine.workspaceChanged() } } }
    LaunchedEffect(chatId, readOnlySession) {
        val text = sendOnOpen ?: return@LaunchedEffect
        if (readOnlySession) return@LaunchedEffect
        runCatching { handle.send(uniffi.cielon_core.SendRequest(text, emptyList(), null, uniffi.cielon_core.BusyPolicy.QUEUE)) }
        model.noteDeliveryActivity()
    }
    LaunchedEffect(composer.transferProgress) { transcript.uploadProgress = composer.transferProgress }

    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var sheet by remember { mutableStateOf<TextSheet?>(null) }
    var viewing by remember { mutableStateOf<ImageBitmap?>(null) }
    val actions = remember(chatId) {
        suspend fun load(ref: String): ImageBitmap? {
            val device = handle.composer().host.deviceId
            return runCatching {
                val bytes = core.readAttachment(device, ref)
                withContext(Dispatchers.Default) { BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap() }
            }.getOrNull()
        }
        val open: (String) -> Unit = { ref -> scope.launch { load(ref)?.let { viewing = it } } }
        TranscriptActions(
            openUrl = { url ->
                val uri = Uri.parse(url)
                when (uri.scheme) {
                    "http", "https" -> CustomTabsIntent.Builder().build().launchUrl(context, uri)
                    "cielon-preview", "zeron-preview" -> uri.getQueryParameter("ref")?.let(open)
                    "cielon-chat", "zeron-chat" -> uri.getQueryParameter("id")?.takeIf { it != chatId }?.let(onOpenChat)
                    else -> runCatching { context.startActivity(Intent(Intent.ACTION_VIEW, uri)) }
                }
            },
            loadImage = ::load,
            showText = { title, text, mono -> sheet = TextSheet(title, text, mono) },
            openImage = open,
            openSubagent = { doc, title, running -> onOpenSubagent(chatId, doc, title, running) },
            act = { action -> if (action == "sign-in") signInTarget(model, chatId)?.let { onOpenAccounts(it, true) } },
        )
    }
    val draft = remember(chatId) { ComposerModel(model.drafts.load(chatId)) }
    DisposableEffect(chatId) {
        model.composerSinks[chatId] = { text ->
            val current = draft.text
            draft.setText(if (current.isEmpty()) text else current + (if (current.endsWith("\n")) "" else "\n") + text)
            model.drafts.save(chatId, draft.text)
        }
        onDispose { model.composerSinks.remove(chatId) }
    }

    val parentId = row?.parentChatId
    val openPicker = remember(chatId) { openCompanion == "model-picker" }
    val isPersonalCloud = row?.isCloud == true || multiplayer.hostKind == SessionHostKind.PERSONAL_CLOUD
    val cloudOutOfCredits = isPersonalCloud && model.cloud.outOfCredits
    var nudges by remember { mutableIntStateOf(0) }
    LaunchedEffect(isPersonalCloud) { if (isPersonalCloud && model.cloud.info == null) model.cloud.refresh() }
    val companions = rememberCompanions(model, chatId, includeSideChats = parentId == null)
    var companionsSheet by remember { mutableStateOf<CompanionSection?>(null) }
    var showCompanions by remember { mutableStateOf(false) }
    var showTeamNotes by remember { mutableStateOf(false) }
    var showFork by remember { mutableStateOf(false) }
    var confirmDelete by remember { mutableStateOf(false) }
    var providerTosAlert by remember(chatId) { mutableStateOf<String?>(null) }
    val activePresence = remember(multiplayer.presence) { activePresenceMembers(multiplayer.presence) }
    val activeNotesCount = remember(multiplayer.comments) { multiplayer.comments.count { it.deletedAt == null } }
    val desiredPresence = when {
        showTeamNotes -> PresenceState.COMMENTING
        !readOnlySession && draft.hasContent -> PresenceState.TYPING
        else -> PresenceState.VIEWING
    }
    var lastSentPresence by remember(chatId) { mutableStateOf<PresenceState?>(null) }
    LaunchedEffect(chatId, isShared, isRemoved, isArchivedGuest, desiredPresence) {
        if (!isShared || isRemoved || isArchivedGuest) return@LaunchedEffect
        if (lastSentPresence == null && desiredPresence == PresenceState.VIEWING) {
            lastSentPresence = PresenceState.VIEWING
            return@LaunchedEffect
        }
        if (lastSentPresence != desiredPresence) {
            lastSentPresence = desiredPresence
            model.setPresenceBestEffort(handle, desiredPresence)
        }
    }
    val view = androidx.compose.ui.platform.LocalView.current
    fun openTeamNotes() {
        if (onShowCompanions != null) {
            onShowCompanions(CompanionSection.TeamNotes)
        } else {
            showTeamNotes = true
        }
    }
    fun newSideChat() {
        val id = model.createSideChat(parentId ?: chatId) ?: return model.toast("Couldn't start a side chat")
        onOpenSideChat(id)
    }
    fun fork() {
        model.toast("Forking…")
        scope.launch {
            try {
                val id = model.forkSideChat(chatId)
                view.performHapticFeedback(android.view.HapticFeedbackConstants.CONFIRM)
                onOpenSideChat(id)
            } catch (e: Exception) {
                model.toast(forkError(e, ownerDrivenReason))
            }
        }
    }
    fun openTerminal() = onOpenTerminal(chatId, model.terminals.tabs(chatId).firstOrNull { it.isLive }?.ref?.id)
    LaunchedEffect(chatId) {
        val which = openCompanion ?: return@LaunchedEffect
        delay(800)
        when {
            which == "team-notes" -> openTeamNotes()
            which == "companions" -> onShowCompanions?.invoke(null) ?: run { showCompanions = true }
            which == "terminal" -> onOpenTerminal(chatId, null)
            which.startsWith("side-chat:") -> onOpenSideChat(which.removePrefix("side-chat:"))
            which.startsWith("subagent:") -> {
                val tool = which.removePrefix("subagent:")
                model.sessionSubagents(chatId).firstOrNull { it.id == tool || it.docId?.endsWith(tool) == true }?.let { a ->
                    a.chatId?.let(onOpenSideChat) ?: a.docId?.let { onOpenSubagent(chatId, it, a.title, a.state == uniffi.cielon_core.SubagentState.RUNNING) }
                }
            }
        }
    }

    val project = row?.project?.name
        ?: sharedChat?.let { item ->
            val owner = sharedOwnerLabel(item, currentUserId)
            listOfNotNull(
                "Shared by $owner",
                item.branch?.takeIf { it.isNotBlank() },
            ).joinToString(" · ")
        }
        ?: "No project"
    val parentTitle = remember(workspace, parentId) { parentId?.let { model.row(it)?.title } }
    val headerTitle = if (parentId != null) childHeading(row) else composer.title.ifBlank { sharedChat?.title ?: "Session" }
    val subtitle = parentTitle ?: composer.host.name?.let { "$project @ $it" } ?: project
    var overflow by remember { mutableStateOf(false) }
    val clipboard = LocalClipboardManager.current

    val scrolled by remember { derivedStateOf { transcript.offset > 1f } }
    val headerColor by animateColorAsState(
        if (scrolled) MaterialTheme.colorScheme.surfaceContainerHigh else MaterialTheme.colorScheme.background,
        MaterialTheme.motionScheme.defaultEffectsSpec(),
        label = "header",
    )
    Column(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) {
        Surface(color = headerColor) {
            Column(Modifier.fillMaxWidth().statusBarsPadding()) {
                Row(
                    Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 12.dp, vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    TonalCircleButton(ZIcons.Back, "Back", onClick = onBack, container = MaterialTheme.colorScheme.surfaceContainerHighest)
                    Column(Modifier.weight(1f).padding(horizontal = 12.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                        Text(headerTitle, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.titleMediumEmphasized)
                        Text(subtitle, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                    if (dev.cielon.android.voice.rememberVoiceVisible(model.voice)) {
                        dev.cielon.android.voice.VoiceHeaderButton(model.voice, onOpenStage = onOpenVoice, onOpenSettings = onVoiceSettings)
                        Spacer(Modifier.size(8.dp))
                    }
                    if (isShared || activeNotesCount > 0) {
                        androidx.compose.material3.BadgedBox(
                            badge = {
                                if (activeNotesCount > 0) {
                                    androidx.compose.material3.Badge(containerColor = MaterialTheme.colorScheme.primary) { Text("$activeNotesCount") }
                                }
                            },
                        ) {
                            TonalCircleButton(
                                ZIcons.Chat,
                                "Team Notes",
                                onClick = ::openTeamNotes,
                                size = 44.dp,
                                container = MaterialTheme.colorScheme.surfaceContainerHighest,
                            )
                        }
                        Spacer(Modifier.size(8.dp))
                    }
                    androidx.compose.material3.BadgedBox(
                        badge = {
                            if (companions.askingAgents > 0) {
                                androidx.compose.material3.Badge(containerColor = warningColor(), contentColor = MaterialTheme.colorScheme.surface) { Text("${companions.askingAgents}") }
                            } else if (companions.runningAgents > 0) {
                                androidx.compose.material3.Badge(containerColor = MaterialTheme.colorScheme.primary) { Text("${companions.runningAgents}") }
                            }
                        },
                    ) {
                        TonalCircleButton(ZIcons.Companions, "Agents, side chats and terminals", onClick = { onShowCompanions?.invoke(null) ?: run { showCompanions = true } }, container = MaterialTheme.colorScheme.surfaceContainerHighest)
                    }
                    Spacer(Modifier.size(8.dp))
                    Box {
                        TonalCircleButton(ZIcons.More, "More", onClick = { overflow = true }, container = MaterialTheme.colorScheme.surfaceContainerHighest)
                        GroupedActionMenu(
                            overflow,
                            { overflow = false },
                            listOf(
                                listOfNotNull(
                                    if (!readOnlySession) MenuAction("New side chat", ZIcons.SideChats) { newSideChat() } else null,
                                    if (!readOnlySession) MenuAction("Fork into side chat", ZIcons.Fork) { fork() } else null,
                                    if (canForkSession) MenuAction("Fork session…", ZIcons.Fork) { showFork = true } else null,
                                    if (isShared || activeNotesCount > 0) MenuAction("Team Notes", ZIcons.Chat) { openTeamNotes() } else null,
                                    if (!readOnlySession) MenuAction("Terminal", ZIcons.Terminal) { openTerminal() } else null,
                                ),
                                listOfNotNull(
                                    row?.let { r -> MenuAction(if (r.pinned) "Unpin" else "Pin", ZIcons.Pin) { model.setPinned(chatId, !r.pinned) } },
                                    MenuAction("Copy transcript", ZIcons.Copy) { transcript.frame?.let { clipboard.setText(AnnotatedString(it.plainText())) } },
                                    row?.let { r ->
                                        if (r.archived) {
                                            MenuAction("Unarchive", ZIcons.Unarchive) { model.unarchive(chatId) }
                                        } else {
                                            MenuAction("Archive", ZIcons.Archive) {
                                                model.archive(chatId)
                                                onBack()
                                            }
                                        }
                                    },
                                ),
                                listOfNotNull(row?.let { MenuAction("Delete", ZIcons.Delete, destructive = true) { confirmDelete = true } }),
                            ),
                        )
                    }
                }
                if (activePresence.isNotEmpty()) {
                    PresenceHeaderRow(activePresence, currentUserId, sharedChat)
                }
            }
        }
        Box(Modifier.weight(1f).fillMaxWidth()) {
            val density = LocalDensity.current
            var stack by remember { mutableStateOf(0.dp) }
            LaunchedEffect(stack) { transcript.bottomInset = stack.value + 12f }
            Transcript(transcript, actions, Modifier.fillMaxSize())
            androidx.compose.animation.Crossfade(
                EmptyNotice.of(composer.transcriptLoad),
                Modifier.align(Alignment.Center).padding(bottom = stack),
                MaterialTheme.motionScheme.defaultEffectsSpec(),
                label = "empty notice",
            ) { notice -> notice?.let { EmptyTranscriptNotice(it) } }
            val page = MaterialTheme.colorScheme.background
            Box(
                Modifier
                    .align(Alignment.BottomCenter)
                    .fillMaxWidth()
                    .height(stack + FADE)
                    .background(Brush.verticalGradient(0f to page.copy(alpha = 0f), FADE / (stack + FADE) to page.copy(alpha = 0.94f), 1f to page)),
            )
            val showJump by remember { derivedStateOf { !transcript.following && transcript.distanceFromBottom > 400f } }
            androidx.compose.animation.AnimatedVisibility(
                showJump,
                enter = fadeIn() + scaleIn(),
                exit = fadeOut() + scaleOut(),
                modifier = Modifier.align(Alignment.BottomCenter).padding(bottom = stack + 12.dp),
            ) {
                SmallFloatingActionButton(
                    onClick = { transcript.scrollToBottom() },
                    shape = CircleShape,
                    containerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
                    contentColor = MaterialTheme.colorScheme.onSurface,
                ) { ZIcon(ZIcons.ArrowDown, "Jump to latest", Modifier.size(22.dp)) }
            }
            Column(
                Modifier
                    .align(Alignment.BottomCenter)
                    .fillMaxWidth()
                    .onSizeChanged { stack = with(density) { it.height.toDp() } }
                    .imePadding()
                    .navigationBarsPadding(),
            ) {
                androidx.compose.animation.AnimatedVisibility(cloudOutOfCredits) {
                    CloudCreditsNotice(nudges, onAddCredits = onOpenBilling)
                }
                val readOnlyText = readOnlyBannerText(
                    isFrozen = multiplayer.isFrozen,
                    isReadOnly = multiplayer.isReadOnly,
                    canFork = canForkSession,
                    isArchived = isArchived,
                    shareRole = multiplayer.shareRole,
                    shareRemovalReason = shareRemovalReason,
                    ownerDrivenReason = ownerDrivenReason,
                )
                if (readOnlyText != null) {
                    ReadOnlySessionBanner(
                        text = readOnlyText,
                        detail = readOnlyBannerDetail(
                            shareRemovalReason = shareRemovalReason,
                            isFrozen = multiplayer.isFrozen,
                            isArchived = isArchived,
                            shareRole = multiplayer.shareRole,
                            ownerDrivenReason = ownerDrivenReason,
                        ),
                        frozen = multiplayer.isFrozen,
                        archived = isArchivedGuest,
                        removed = isRemoved,
                        deleted = shareRemovalReason == "chat_deleted",
                        ownerDriven = isOwnerDrivenGuest && !isRemoved && !isArchivedGuest && !multiplayer.isFrozen,
                        notesCount = activeNotesCount,
                        onOpenNotes = ::openTeamNotes,
                        onFork = { showFork = true },
                        onClose = onBack,
                        canFork = canForkSession,
                    )
                }
                Row(Modifier.fillMaxWidth().padding(end = 16.dp), verticalAlignment = Alignment.CenterVertically) {
                    Box(Modifier.weight(1f)) {
                        Banner(
                            composer,
                            connectivity?.state,
                            onRetry = { runCatching { handle.retryDelivery() } },
                            cloud = if (isPersonalCloud) model.cloud else null,
                            chatId = chatId,
                            deviceId = row?.deviceId ?: sharedChat?.hostDeviceId,
                            readOnly = readOnlySession,
                        )
                    }
                    CompanionStrip(
                        companions,
                        onTap = { section ->
                            if (section == CompanionSection.TeamNotes && onShowCompanions == null) {
                                showTeamNotes = true
                            } else {
                                onShowCompanions?.invoke(section) ?: run { companionsSheet = section; showCompanions = true }
                            }
                        },
                        modifier = if (companions.isEmpty) Modifier else Modifier.padding(vertical = 6.dp),
                    )
                }
                val input = composer.openInput
                if (input != null && !readOnlySession) {
                    QuestionPanel(input) { answers -> runCatching { handle.respondInput(input.requestId, answers) } }
                } else {
                    Composer(
                        model,
                        core,
                        handle,
                        composer,
                        row,
                        transcript,
                        draft,
                        openModelPicker = openPicker,
                        readOnly = readOnlySession,
                        readOnlyPlaceholder = readOnlyComposerPlaceholder(
                            isArchived = isArchived,
                            shareRole = multiplayer.shareRole,
                            shareRemovalReason = shareRemovalReason,
                            ownerDrivenReason = ownerDrivenReason,
                        ),
                        ownerDrivenReason = ownerDrivenReason,
                        onProviderTosError = { providerTosAlert = it },
                        beforeSend = {
                            if (readOnlySession) return@Composer false
                            if (cloudOutOfCredits) nudges++
                            !cloudOutOfCredits
                        },
                    )
                }
            }
        }
    }

    viewing?.let { ImageViewer(it) { viewing = null } }

    if (showCompanions) {
        CompanionsSheet(
            model,
            chatId,
            title = if (parentId != null) childHeading(row) else composer.title.ifBlank { sharedChat?.title ?: "Session" },
            initialSection = companionsSheet,
            onDismiss = {
                showCompanions = false
                companionsSheet = null
            },
            onOpenSubagent = { a -> a.docId?.let { onOpenSubagent(chatId, it, a.title, a.state == uniffi.cielon_core.SubagentState.RUNNING) } },
            onOpenSideChat = onOpenSideChat,
            onOpenTerminal = { tab -> onOpenTerminal(chatId, tab?.ref?.id) },
            onOpenTeamNotes = { showTeamNotes = true },
        )
    }

    if (showTeamNotes) {
        TeamNotesSheet(
            model = model,
            chatId = chatId,
            handle = handle,
            onDismiss = { showTeamNotes = false },
        )
    }

    if (showFork && canForkSession) {
        ForkSessionSheet(
            model = model,
            chatId = chatId,
            row = row,
            sharedChat = sharedChat,
            projects = workspace?.projects.orEmpty(),
            orgPolicies = orgPolicies,
            orgFeatures = orgFeatures,
            onDismiss = { showFork = false },
            onForked = { forkedChatId ->
                showFork = false
                view.performHapticFeedback(android.view.HapticFeedbackConstants.CONFIRM)
                onOpenChat(forkedChatId)
            },
        )
    }

    providerTosAlert?.let { message ->
        androidx.compose.material3.AlertDialog(
            onDismissRequest = { providerTosAlert = null },
            icon = { ZIcon(ZIcons.Info, null) },
            title = { Text("Owner-driven session") },
            text = { Text(message) },
            confirmButton = {
                if (canForkSession) {
                    TextButton(onClick = {
                        providerTosAlert = null
                        showFork = true
                    }) { Text("Fork") }
                } else {
                    TextButton(onClick = { providerTosAlert = null }) { Text("OK") }
                }
            },
            dismissButton = {
                Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    TextButton(onClick = {
                        providerTosAlert = null
                        openTeamNotes()
                    }) { Text("Team Notes") }
                    if (canForkSession) {
                        TextButton(onClick = { providerTosAlert = null }) { Text("OK") }
                    }
                }
            },
        )
    }

    if (confirmDelete) {
        val name = row?.takeIf { it.hasTitle }?.title ?: "New session"
        androidx.compose.material3.AlertDialog(
            onDismissRequest = { confirmDelete = false },
            icon = { ZIcon(ZIcons.Delete, null) },
            title = { Text("Delete session?") },
            text = {
                Text(
                    deleteSessionWarning(
                        title = name,
                        isCloud = row?.isCloud == true,
                        isShared = isShared,
                    ),
                )
            },
            confirmButton = {
                androidx.compose.material3.TextButton(onClick = {
                    confirmDelete = false
                    model.delete(chatId)
                    onBack()
                }) { Text("Delete", color = MaterialTheme.colorScheme.error) }
            },
            dismissButton = { androidx.compose.material3.TextButton(onClick = { confirmDelete = false }) { Text("Cancel") } },
        )
    }

    sheet?.let { s ->
        ModalBottomSheet(onDismissRequest = { sheet = null }) {
            Text(s.title, style = MaterialTheme.typography.titleMedium, modifier = Modifier.padding(horizontal = 24.dp))
            SelectionContainer {
                Text(
                    s.text,
                    fontFamily = if (s.mono) GeistMono else Geist,
                    style = if (s.mono) MaterialTheme.typography.bodySmall else MaterialTheme.typography.bodyLarge,
                    modifier = Modifier
                        .fillMaxWidth()
                        .verticalScroll(rememberScrollState())
                        .padding(24.dp),
                )
            }
        }
    }
}

internal fun childHeading(row: uniffi.cielon_core.SessionRow?): String = if (row?.delegated == true) "Subagent" else "Side chat"

private val FADE = 44.dp

@Composable
private fun Banner(
    c: ComposerState,
    connectivity: ConnectivityState?,
    onRetry: () -> Unit,
    cloud: dev.cielon.android.core.CloudStore? = null,
    chatId: String = "",
    deviceId: String? = null,
    readOnly: Boolean = false,
) {
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    val retryAt = c.room.retryAtMs
    if (!c.room.connected && retryAt != null) {
        LaunchedEffect(retryAt) {
            while (true) {
                now = System.currentTimeMillis()
                delay(1_000)
            }
        }
    }
    if (cloud != null && c.sendState == SendState.FAILED) {
        LaunchedEffect(Unit) { cloud.refreshSessions() }
        if (cloud.outOfCredits) return
        cloud.sessionError(chatId, deviceId)?.let { return StatusBanner("Cloud machine: $it", "Retry" to onRetry) }
    }
    val text = bannerText(c.sendState, c.host.name, isCloud = cloud != null, connectivity, c.room.connected, retryAt, now, readOnly = readOnly) ?: return
    StatusBanner(text, if (c.sendState == SendState.FAILED) "Retry" to onRetry else null)
}

internal fun bannerText(
    send: SendState?,
    hostName: String?,
    isCloud: Boolean,
    connectivity: ConnectivityState?,
    roomConnected: Boolean,
    retryAtMs: Long?,
    nowMs: Long,
    readOnly: Boolean = false,
): String? = when {
    send == SendState.FAILED -> "Not delivered"
    connectivity == ConnectivityState.OFFLINE -> if (readOnly) "Offline — viewing cached history" else "Offline — sends are saved"
    send == SendState.QUEUED -> if (isCloud) null else "${hostName ?: "Host"} is offline — will send when it's back"
    send == SendState.SENDING -> "Sending to host…"
    !roomConnected && retryAtMs != null -> "Reconnecting in ${maxOf(1L, (retryAtMs - nowMs) / 1000)}s"
    else -> null
}

internal enum class EmptyNotice(val text: String, val working: Boolean) {
    Syncing("Syncing…", true),
    Reconnecting("Reconnecting…", true),
    Offline("Offline — this chat loads when you're back online", false),
    HostAway("This chat lives on another device — it loads when that device is back online", false);

    companion object {
        fun of(load: TranscriptLoad): EmptyNotice? = when (load) {
            TranscriptLoad.READY -> null
            TranscriptLoad.SYNCING -> Syncing
            TranscriptLoad.RECONNECTING -> Reconnecting
            TranscriptLoad.OFFLINE -> Offline
            TranscriptLoad.HOST_AWAY -> HostAway
        }
    }
}

@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
private fun EmptyTranscriptNotice(notice: EmptyNotice) {
    Row(
        Modifier.padding(horizontal = 32.dp).semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite },
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = androidx.compose.foundation.layout.Arrangement.spacedBy(8.dp),
    ) {
        if (notice.working) {
            LoadingIndicator(Modifier.size(24.dp))
        } else {
            Box(Modifier.size(7.dp).background(warningColor(), CircleShape))
        }
        Text(
            notice.text,
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            textAlign = TextAlign.Center,
        )
    }
}

fun signInTarget(model: AppModel, chatId: String): AccountsTarget? {
    val row = model.row(chatId) ?: return null
    val harness = row.harness ?: "claude-code"
    if (row.isCloud) return dev.cielon.android.core.CloudStore.agents.firstOrNull { it.harness == harness }?.let { AccountsTarget.Cloud(it) }
    val label = row.harnessLabel ?: uniffi.cielon_core.agentLoginRules(harness).name.ifEmpty { harness }
    return AccountsTarget.Device(row.deviceId, model.deviceName(row.deviceId), harness, label)
}

@Composable
private fun CloudCreditsNotice(nudges: Int, onAddCredits: () -> Unit) {
    val shake = remember { androidx.compose.animation.core.Animatable(0f) }
    val view = androidx.compose.ui.platform.LocalView.current
    LaunchedEffect(nudges) {
        if (nudges == 0) return@LaunchedEffect
        view.performHapticFeedback(android.view.HapticFeedbackConstants.REJECT)
        for (x in listOf(-8f, 8f, -5f, 5f, -2f, 0f)) shake.animateTo(x, androidx.compose.animation.core.tween(50))
    }
    Surface(
        shape = androidx.compose.foundation.shape.RoundedCornerShape(50),
        color = MaterialTheme.colorScheme.errorContainer,
        contentColor = MaterialTheme.colorScheme.onErrorContainer,
        modifier = Modifier
            .padding(horizontal = 16.dp, vertical = 6.dp)
            .graphicsLayer { translationX = shake.value * density },
    ) {
        Row(Modifier.padding(start = 16.dp, end = 6.dp, top = 4.dp, bottom = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            ZIcon(ZIcons.Warning, null, Modifier.size(18.dp))
            androidx.compose.foundation.layout.Spacer(Modifier.size(10.dp))
            Text(dev.cielon.android.core.CloudStore.OUT_OF_CREDITS, style = MaterialTheme.typography.labelLarge, modifier = Modifier.weight(1f))
            androidx.compose.material3.Button(onClick = onAddCredits, contentPadding = androidx.compose.foundation.layout.PaddingValues(horizontal = 14.dp)) { Text("Add credits") }
        }
    }
}

@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
private fun PresenceHeaderRow(
    members: List<PresenceMember>,
    currentUserId: String?,
    sharedChat: SharedChatItem?,
) {
    val scheme = MaterialTheme.colorScheme
    Row(
        Modifier
            .fillMaxWidth()
            .horizontalScroll(rememberScrollState())
            .padding(start = 16.dp, end = 16.dp, bottom = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        for (member in members) {
            val dotColor = when (member.state) {
                PresenceState.VIEWING -> successColor()
                PresenceState.TYPING -> scheme.primary
                PresenceState.COMMENTING -> warningColor()
                PresenceState.LEFT, PresenceState.UNKNOWN -> scheme.outline
            }
            val name = displayMemberName(member.userId, currentUserId, sharedChat)
            val stateLabel = presenceStateLabel(member.state)
            val roleLabel = member.role?.takeIf { it != ShareRole.UNKNOWN }?.let(::shareRoleLabel)
            val text = if (roleLabel != null) "$name · $stateLabel · $roleLabel" else "$name · $stateLabel"
            Surface(
                shape = CircleShape,
                color = chipContainer(),
                contentColor = scheme.onSurfaceVariant,
            ) {
                Row(
                    Modifier.padding(horizontal = 10.dp, vertical = 4.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Box(Modifier.size(7.dp).clip(CircleShape).background(dotColor))
                    Text(text, style = MaterialTheme.typography.labelMedium, maxLines = 1)
                }
            }
        }
    }
}

@OptIn(ExperimentalMaterial3ExpressiveApi::class, ExperimentalLayoutApi::class)
@Composable
private fun ReadOnlySessionBanner(
    text: String,
    detail: String? = null,
    frozen: Boolean,
    archived: Boolean = false,
    removed: Boolean = false,
    deleted: Boolean = false,
    ownerDriven: Boolean = false,
    notesCount: Int,
    onOpenNotes: () -> Unit,
    onFork: () -> Unit,
    onClose: () -> Unit = {},
    canFork: Boolean = true,
) {
    val scheme = MaterialTheme.colorScheme
    val (container, content, icon) = when {
        removed -> Triple(
            scheme.errorContainer,
            scheme.onErrorContainer,
            if (deleted) ZIcons.Delete else ZIcons.Warning,
        )
        archived -> Triple(
            scheme.secondaryContainer,
            scheme.onSecondaryContainer,
            ZIcons.Archive,
        )
        frozen -> Triple(
            warningColor().copy(alpha = 0.14f),
            warningColor(),
            ZIcons.Warning,
        )
        ownerDriven -> Triple(
            warningColor().copy(alpha = 0.14f),
            warningColor(),
            ZIcons.Info,
        )
        else -> Triple(
            scheme.secondaryContainer,
            scheme.onSecondaryContainer,
            ZIcons.Info,
        )
    }
    Surface(
        shape = RoundedCornerShape(20.dp),
        color = container,
        contentColor = content,
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 12.dp, vertical = 4.dp),
    ) {
        Column(
            Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                ZIcon(icon, null, Modifier.size(18.dp))
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(text, style = MaterialTheme.typography.labelLarge)
                    if (!detail.isNullOrBlank()) {
                        Text(detail, style = MaterialTheme.typography.bodySmall, color = content.copy(alpha = 0.85f))
                    }
                }
            }
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                if (!removed || notesCount > 0) {
                    FilledTonalButton(
                        onClick = onOpenNotes,
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 4.dp),
                    ) {
                        ZIcon(ZIcons.Chat, null, Modifier.size(16.dp))
                        Spacer(Modifier.width(6.dp))
                        Text(if (notesCount > 0) "Team Notes ($notesCount)" else "Team Notes")
                    }
                }
                if (removed) {
                    Button(
                        onClick = onClose,
                        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 4.dp),
                    ) {
                        Text("Close")
                    }
                } else if (canFork) {
                    Button(
                        onClick = onFork,
                        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 4.dp),
                    ) {
                        ZIcon(ZIcons.Fork, null, Modifier.size(16.dp))
                        Spacer(Modifier.width(6.dp))
                        Text("Fork")
                    }
                }
            }
        }
    }
}

private enum class ForkMode { Local, Cloud }

@OptIn(ExperimentalMaterial3Api::class, ExperimentalMaterial3ExpressiveApi::class, ExperimentalLayoutApi::class)
@Composable
private fun ForkSessionSheet(
    model: AppModel,
    chatId: String,
    row: SessionRow?,
    sharedChat: SharedChatItem?,
    projects: List<ProjectView>,
    orgPolicies: OrgPolicies,
    orgFeatures: OrgFeatures,
    onDismiss: () -> Unit,
    onForked: (String) -> Unit,
) {
    val sheet = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val scope = rememberCoroutineScope()
    val scheme = MaterialTheme.colorScheme

    val localProjects = remember(projects) { projects.filter { !it.isCloud } }
    var mode by remember(chatId) {
        mutableStateOf(
            if (localProjects.isNotEmpty() && sharedChat?.hostKind != SessionHostKind.ORG_CLOUD && sharedChat?.hostKind != SessionHostKind.PERSONAL_CLOUD) {
                ForkMode.Local
            } else if (localProjects.isEmpty()) {
                ForkMode.Cloud
            } else {
                ForkMode.Local
            },
        )
    }
    var selectedSpaceId by remember(chatId, localProjects) {
        mutableStateOf(
            localProjects.firstOrNull { it.id == (sharedChat?.spaceId ?: row?.project?.id) }?.id
                ?: localProjects.firstOrNull { it.deviceOnline }?.id
                ?: localProjects.firstOrNull()?.id,
        )
    }
    var localBranch by remember(chatId) { mutableStateOf("") }
    var createWorktree by remember(chatId) { mutableStateOf(false) }

    val allowOrgCloud = orgPolicies.orgCloudEnabled && orgFeatures.orgCloud
    var cloudScope by remember(chatId, allowOrgCloud) {
        mutableStateOf(
            if (allowOrgCloud && sharedChat?.hostKind == SessionHostKind.ORG_CLOUD) {
                CloudScope.ORG
            } else {
                CloudScope.PERSONAL
            },
        )
    }
    var repoUrl by remember(chatId) {
        val repo = sharedChat?.githubRepo ?: projects.firstOrNull { it.id == row?.project?.id }?.githubRepo
        mutableStateOf(repo?.let { if (it.contains("://")) it else "https://github.com/$it" } ?: "")
    }
    var cloudBranch by remember(chatId) {
        mutableStateOf(sharedChat?.branch ?: row?.branch ?: "")
    }
    var forking by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }

    fun submit() {
        if (forking) return
        val target = when (mode) {
            ForkMode.Local -> {
                val spaceId = selectedSpaceId
                if (spaceId == null) {
                    error = "Choose a local project to fork into."
                    return
                }
                ForkTarget.LocalSpace(
                    spaceId = spaceId,
                    branch = localBranch.trim().ifEmpty { null },
                    createWorktree = if (localProjects.firstOrNull { it.id == spaceId }?.gitDetected != false) createWorktree else false,
                )
            }
            ForkMode.Cloud -> ForkTarget.Cloud(
                repoUrl = repoUrl.trim().ifEmpty { null },
                branch = cloudBranch.trim().ifEmpty { null },
                scope = if (cloudScope == CloudScope.ORG && allowOrgCloud) CloudScope.ORG else CloudScope.PERSONAL,
            )
        }
        forking = true
        error = null
        scope.launch {
            val result = model.forkChatResult(chatId, target, null)
            forking = false
            result.onSuccess { forked ->
                onForked(forked.chatId)
            }.onFailure { err ->
                error = forkChatError(err, sharedChat?.ownerDrivenReason)
            }
        }
    }

    ModalBottomSheet(
        onDismissRequest = { if (!forking) onDismiss() },
        sheetState = sheet,
        containerColor = scheme.surfaceContainerLow,
    ) {
        Column(
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 20.dp)
                .imePadding()
                .navigationBarsPadding()
                .padding(bottom = 20.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text("Fork session", style = MaterialTheme.typography.headlineSmallEmphasized)
                Text(
                    "Create your own editable copy of this conversation in a local project or Cloud sandbox.",
                    style = MaterialTheme.typography.bodyMedium,
                    color = scheme.onSurfaceVariant,
                )
            }

            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Pill("Local project", mode == ForkMode.Local, onClick = { if (!forking) { mode = ForkMode.Local; error = null } }, icon = ZIcons.Laptop)
                Pill("Cloud", mode == ForkMode.Cloud, onClick = { if (!forking) { mode = ForkMode.Cloud; error = null } }, icon = ZIcons.Cloud)
            }

            if (mode == ForkMode.Local) {
                val selectedProject = localProjects.firstOrNull { it.id == selectedSpaceId }
                if (localProjects.isEmpty()) {
                    Surface(
                        shape = RoundedCornerShape(16.dp),
                        color = scheme.surfaceContainerHigh,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Column(Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            Text("No local projects", style = MaterialTheme.typography.titleSmallEmphasized)
                            Text(
                                "Add a local project on one of your computers first, or switch to Cloud to fork this session.",
                                style = MaterialTheme.typography.bodySmall,
                                color = scheme.onSurfaceVariant,
                            )
                        }
                    }
                } else {
                    LazyColumn(
                        Modifier.fillMaxWidth().heightIn(max = 220.dp),
                        verticalArrangement = Arrangement.spacedBy(ListItemDefaults.SegmentedGap),
                    ) {
                        itemsIndexed(localProjects, key = { _, p -> p.id }) { i, project ->
                            val selected = project.id == selectedSpaceId
                            SegmentedListItem(
                                onClick = { if (!forking) selectedSpaceId = project.id },
                                shapes = segmentedShapes(i, localProjects.size),
                                colors = ListItemDefaults.segmentedColors(
                                    containerColor = if (selected) scheme.secondaryContainer else cardColor(),
                                ),
                                leadingContent = { ProjectTile(project.name, project.colorIndex.toInt(), 36.dp) },
                                supportingContent = {
                                    Text(
                                        listOfNotNull(project.deviceName, project.path).joinToString(" · "),
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                },
                                trailingContent = {
                                    if (selected) {
                                        ZIcon(ZIcons.Check, "Selected", Modifier.size(20.dp), tint = scheme.primary)
                                    }
                                },
                            ) {
                                Text(project.name, style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                            }
                        }
                    }
                    OutlinedTextField(
                        value = localBranch,
                        onValueChange = { localBranch = it },
                        label = { Text("Branch (optional)") },
                        placeholder = { Text("e.g. feat/my-fork") },
                        singleLine = true,
                        enabled = !forking,
                        shape = RoundedCornerShape(16.dp),
                        modifier = Modifier.fillMaxWidth(),
                    )
                    if (selectedProject?.gitDetected != false) {
                        Surface(
                            shape = RoundedCornerShape(16.dp),
                            color = cardColor(),
                            border = BorderStroke(1.dp, scheme.outlineVariant),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Row(
                                Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Column(Modifier.weight(1f).padding(end = 12.dp)) {
                                    Text("Create git worktree", style = MaterialTheme.typography.titleSmallEmphasized)
                                    Text(
                                        "Check out an isolated git worktree in this project.",
                                        style = MaterialTheme.typography.bodySmall,
                                        color = scheme.onSurfaceVariant,
                                    )
                                }
                                Switch(
                                    checked = createWorktree,
                                    onCheckedChange = { createWorktree = it },
                                    enabled = !forking,
                                )
                            }
                        }
                    }
                }
            } else {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text("Cloud environment", style = MaterialTheme.typography.labelLarge, color = scheme.onSurfaceVariant)
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Pill(
                            "Personal Cloud",
                            cloudScope == CloudScope.PERSONAL,
                            onClick = { if (!forking) cloudScope = CloudScope.PERSONAL },
                        )
                        if (allowOrgCloud) {
                            Pill(
                                "Org Cloud",
                                cloudScope == CloudScope.ORG,
                                onClick = { if (!forking) cloudScope = CloudScope.ORG },
                            )
                        }
                    }
                    OutlinedTextField(
                        value = repoUrl,
                        onValueChange = { repoUrl = it },
                        label = { Text("Repository URL (optional)") },
                        placeholder = { Text("https://github.com/org/repo") },
                        singleLine = true,
                        enabled = !forking,
                        shape = RoundedCornerShape(16.dp),
                        modifier = Modifier.fillMaxWidth(),
                    )
                    OutlinedTextField(
                        value = cloudBranch,
                        onValueChange = { cloudBranch = it },
                        label = { Text("Branch (optional)") },
                        placeholder = { Text("e.g. feat/my-fork") },
                        singleLine = true,
                        enabled = !forking,
                        shape = RoundedCornerShape(16.dp),
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
            }

            error?.let { msg ->
                Text(msg, style = MaterialTheme.typography.bodySmall, color = scheme.error)
            }

            Row(
                Modifier.fillMaxWidth().padding(top = 4.dp),
                horizontalArrangement = Arrangement.End,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                TextButton(onClick = onDismiss, enabled = !forking) { Text("Cancel") }
                Spacer(Modifier.width(8.dp))
                Button(
                    onClick = ::submit,
                    enabled = !forking && (mode == ForkMode.Cloud || selectedSpaceId != null),
                    shapes = ButtonDefaults.shapes(),
                ) {
                    if (forking) {
                        LoadingIndicator(Modifier.size(18.dp), color = androidx.compose.material3.LocalContentColor.current)
                        Spacer(Modifier.width(8.dp))
                        Text("Forking…")
                    } else {
                        ZIcon(ZIcons.Fork, null, Modifier.size(18.dp))
                        Spacer(Modifier.width(8.dp))
                        Text("Fork session")
                    }
                }
            }
        }
    }
}
