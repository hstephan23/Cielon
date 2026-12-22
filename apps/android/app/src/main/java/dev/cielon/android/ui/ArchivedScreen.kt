package dev.cielon.android.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SegmentedListItem
import androidx.compose.material3.Surface
import androidx.compose.material3.SwipeToDismissBox
import androidx.compose.material3.SwipeToDismissBoxValue
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberSwipeToDismissBoxState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.cielon.android.core.AppModel
import dev.cielon.android.design.ZIcon
import dev.cielon.android.design.ZIcons
import uniffi.cielon_core.SessionRow

@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
fun ArchivedScreen(
    model: AppModel,
    onBack: () -> Unit,
    onOpen: (String) -> Unit,
    onChatDeleted: (String) -> Unit = {},
) {
    val workspace by model.workspace.collectAsState()
    val sharedChats by model.sharedChats.collectAsState()
    val sharedById = remember(sharedChats) { sharedChats.associateBy { it.chatId } }
    val rows = workspace?.archived.orEmpty()
    val list = rememberLazyListState()
    Box(Modifier.fillMaxSize()) {
        LazyColumn(state = list, contentPadding = PaddingValues(bottom = 32.dp), modifier = Modifier.fillMaxSize()) {
            item("header") {
                Column(Modifier.statusBarsPadding()) {
                    Row(Modifier.padding(start = 12.dp, top = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                        TonalCircleButton(ZIcons.Back, "Back", onClick = onBack)
                    }
                    ScreenHeader("Archived", if (rows.isEmpty()) null else "${rows.size} sessions")
                }
            }
            if (rows.isEmpty()) {
                item("empty") {
                    Column(Modifier.fillMaxWidth().padding(48.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                        ZIcon(ZIcons.Archive, null, Modifier.size(40.dp), tint = MaterialTheme.colorScheme.outline)
                        Spacer(Modifier.height(12.dp))
                        Text("Nothing archived", style = MaterialTheme.typography.titleLarge)
                    }
                }
            }
            itemsIndexed(rows, key = { _, r -> r.id }) { i, row ->
                Box(Modifier.animateItem().padding(horizontal = 16.dp).padding(bottom = ListItemDefaults.SegmentedGap)) {
                    ArchivedRow(
                        model = model,
                        row = row,
                        index = i,
                        count = rows.size,
                        isShared = sharedById[row.id] != null,
                        onOpen = onOpen,
                        onDeleted = onChatDeleted,
                    )
                }
            }
        }
        StatusBarScrim(list)
    }
}

@OptIn(ExperimentalMaterial3Api::class, ExperimentalMaterial3ExpressiveApi::class)
@Composable
private fun ArchivedRow(
    model: AppModel,
    row: SessionRow,
    index: Int,
    count: Int,
    isShared: Boolean,
    onOpen: (String) -> Unit,
    onDeleted: (String) -> Unit,
) {
    val state = rememberSwipeToDismissBoxState()
    val shape = segmentedShapes(index, count).shape
    var menu by remember { mutableStateOf(false) }
    var renaming by remember { mutableStateOf(false) }
    var confirmDelete by remember { mutableStateOf(false) }
    val haptics = LocalHapticFeedback.current
    SwipeToDismissBox(
        state = state,
        enableDismissFromStartToEnd = false,
        onDismiss = { if (it == SwipeToDismissBoxValue.EndToStart) model.unarchive(row.id) },
        backgroundContent = {
            Surface(Modifier.fillMaxSize(), shape = shape, color = MaterialTheme.colorScheme.secondaryContainer) {
                Box(Modifier.padding(end = 28.dp), contentAlignment = Alignment.CenterEnd) {
                    ZIcon(ZIcons.Unarchive, "Unarchive", tint = MaterialTheme.colorScheme.onSecondaryContainer)
                }
            }
        },
    ) {
        Box {
            SegmentedListItem(
                onClick = { onOpen(row.id) },
                onLongClick = {
                    haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                    menu = true
                },
                shapes = segmentedShapes(index, count),
                colors = ListItemDefaults.segmentedColors(containerColor = cardColor()),
                leadingContent = { HarnessTile(row) },
                supportingContent = {
                    Text(row.project?.name ?: row.deviceName ?: "No project", maxLines = 1, overflow = TextOverflow.Ellipsis)
                },
                trailingContent = {
                    Column(horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        Text(row.timeLabel, style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.outline)
                        if (isShared) SharedBadge()
                    }
                },
            ) { Text(row.title, style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.Ellipsis) }
            GroupedActionMenu(
                menu,
                { menu = false },
                listOf(
                    listOf(
                        MenuAction("Unarchive", ZIcons.Unarchive) { model.unarchive(row.id) },
                        MenuAction("Rename…", ZIcons.Rename) { renaming = true },
                    ),
                    listOf(
                        MenuAction("Delete", ZIcons.Delete, destructive = true) { confirmDelete = true },
                    ),
                ),
            )
        }
    }
    if (renaming) RenameDialog(row.title, onDismiss = { renaming = false }) { model.rename(row.id, it) }
    if (confirmDelete) {
        val name = row.takeIf { it.hasTitle }?.title ?: "New session"
        AlertDialog(
            onDismissRequest = { confirmDelete = false },
            icon = { ZIcon(ZIcons.Delete, null) },
            title = { Text("Delete session?") },
            text = {
                Text(
                    deleteSessionWarning(
                        title = name,
                        isCloud = row.isCloud,
                        isShared = isShared,
                    ),
                )
            },
            confirmButton = {
                TextButton(onClick = {
                    confirmDelete = false
                    model.delete(row.id)
                    onDeleted(row.id)
                }) { Text("Delete", color = MaterialTheme.colorScheme.error) }
            },
            dismissButton = { TextButton(onClick = { confirmDelete = false }) { Text("Cancel") } },
        )
    }
}
