package dev.cielon.android.ui

import android.net.Uri
import androidx.browser.customtabs.CustomTabsIntent
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialShapes
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.toShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.colorResource
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import dev.cielon.android.R
import dev.cielon.android.core.AppModel

@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
fun SignInScreen(model: AppModel) {
    val context = LocalContext.current
    val error by model.signInError.collectAsState()
    val orgs by model.orgChoice.collectAsState()
    val pairingSas by model.pairingSas.collectAsState()
    val busy by model.authBusy.collectAsState()

    var showPairDialog by remember { mutableStateOf(false) }
    var pairCode by remember { mutableStateOf("") }
    var showJoinDialog by remember { mutableStateOf(false) }
    var joinCode by remember { mutableStateOf("") }
    var joinName by remember { mutableStateOf("") }
    var showCreateDialog by remember { mutableStateOf(false) }
    var teamName by remember { mutableStateOf("") }
    var customEdge by remember { mutableStateOf("") }

    Column(
        Modifier.fillMaxSize().safeDrawingPadding().padding(horizontal = 28.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        Image(
            painterResource(R.drawable.ic_launcher_foreground),
            null,
            Modifier.size(132.dp)
                .clip(MaterialShapes.Cookie12Sided.toShape())
                .background(colorResource(R.color.icon_background)),
        )
        Spacer(Modifier.height(28.dp))
        Text("Cielon", style = MaterialTheme.typography.displayMedium)
        Spacer(Modifier.height(10.dp))
        Text(
            "Create or join teams with no account required — or pair with your computer.",
            style = MaterialTheme.typography.bodyLarge,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            textAlign = TextAlign.Center,
        )
        Spacer(Modifier.height(32.dp))
        Button(
            onClick = { showPairDialog = true },
            enabled = !busy,
            modifier = Modifier.fillMaxWidth().heightIn(min = ButtonDefaults.MediumContainerHeight),
            shapes = ButtonDefaults.shapes(),
            contentPadding = ButtonDefaults.contentPaddingFor(ButtonDefaults.MediumContainerHeight),
        ) {
            Text("Pair with existing device", style = ButtonDefaults.textStyleFor(ButtonDefaults.MediumContainerHeight))
        }
        Spacer(Modifier.height(10.dp))
        OutlinedButton(
            onClick = { showJoinDialog = true },
            enabled = !busy,
            modifier = Modifier.fillMaxWidth().heightIn(min = ButtonDefaults.MediumContainerHeight),
            shapes = ButtonDefaults.shapes(),
        ) {
            Text("Join team with invite code", style = ButtonDefaults.textStyleFor(ButtonDefaults.MediumContainerHeight))
        }
        Spacer(Modifier.height(10.dp))
        OutlinedButton(
            onClick = { showCreateDialog = true },
            enabled = !busy,
            modifier = Modifier.fillMaxWidth().heightIn(min = ButtonDefaults.MediumContainerHeight),
            shapes = ButtonDefaults.shapes(),
        ) {
            Text("Create a team", style = ButtonDefaults.textStyleFor(ButtonDefaults.MediumContainerHeight))
        }
        Spacer(Modifier.height(16.dp))
        if (model.signInAvailable) {
            TextButton(
                onClick = {
                    val url = model.beginSignIn()
                    CustomTabsIntent.Builder().setShowTitle(true).build().launchUrl(context, Uri.parse(url))
                },
                enabled = !busy,
            ) {
                Text("Sign in with WorkOS account")
            }
        }
        TextButton(onClick = { model.startDemo() }, enabled = !busy) {
            Text("Explore the demo")
        }
        error?.let {
            Spacer(Modifier.height(16.dp))
            Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodyMedium, textAlign = TextAlign.Center)
        }
    }

    if (showPairDialog) {
        AlertDialog(
            onDismissRequest = { showPairDialog = false },
            title = { Text("Pair with existing device") },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text("Enter the 8-character pairing code or cielon://pair link from your computer.")
                    OutlinedTextField(
                        value = pairCode,
                        onValueChange = { pairCode = it },
                        label = { Text("Pairing code or link") },
                        singleLine = true,
                    )
                }
            },
            confirmButton = {
                TextButton(onClick = {
                    val code = pairCode
                    showPairDialog = false
                    model.pairWithDevice(code)
                }) { Text("Connect") }
            },
            dismissButton = { TextButton(onClick = { showPairDialog = false }) { Text("Cancel") } },
        )
    }

    pairingSas?.let { sas ->
        AlertDialog(
            onDismissRequest = {},
            title = { Text("Confirm code: $sas") },
            text = {
                Text("Verify this exact 6-digit code matches on your existing Cielon device and approve it there.")
            },
            confirmButton = {},
        )
    }

    if (showJoinDialog) {
        AlertDialog(
            onDismissRequest = { showJoinDialog = false },
            title = { Text("Join a team") },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedTextField(
                        value = joinCode,
                        onValueChange = { joinCode = it },
                        label = { Text("Invite code or cielon://join link") },
                        singleLine = true,
                    )
                    OutlinedTextField(
                        value = joinName,
                        onValueChange = { joinName = it },
                        label = { Text("Display name (optional)") },
                        singleLine = true,
                    )
                }
            },
            confirmButton = {
                TextButton(onClick = {
                    val code = joinCode
                    val name = joinName
                    showJoinDialog = false
                    model.joinNativeTeam(code, name)
                }) { Text("Join") }
            },
            dismissButton = { TextButton(onClick = { showJoinDialog = false }) { Text("Cancel") } },
        )
    }

    if (showCreateDialog) {
        AlertDialog(
            onDismissRequest = { showCreateDialog = false },
            title = { Text("Create a team") },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedTextField(
                        value = teamName,
                        onValueChange = { teamName = it },
                        label = { Text("Team name") },
                        singleLine = true,
                    )
                    OutlinedTextField(
                        value = customEdge,
                        onValueChange = { customEdge = it },
                        label = { Text("Custom Edge URL (optional)") },
                        singleLine = true,
                    )
                }
            },
            confirmButton = {
                TextButton(onClick = {
                    val name = teamName
                    val edge = customEdge
                    showCreateDialog = false
                    model.createNativeTeam(name, edge)
                }) { Text("Create") }
            },
            dismissButton = { TextButton(onClick = { showCreateDialog = false }) { Text("Cancel") } },
        )
    }

    orgs?.let { (list, choice) ->
        AlertDialog(
            onDismissRequest = { choice.complete(null) },
            title = { Text("Choose an organization") },
            text = {
                Column {
                    for (org in list) {
                        ListItem(
                            headlineContent = { Text(org.name) },
                            trailingContent = {
                                TextButton(onClick = { choice.complete(org) }) { Text("Open") }
                            },
                        )
                    }
                }
            },
            confirmButton = {},
            dismissButton = { TextButton(onClick = { choice.complete(null) }) { Text("Cancel") } },
        )
    }
}
