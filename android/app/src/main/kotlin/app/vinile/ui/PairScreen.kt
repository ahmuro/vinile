package app.vinile.ui

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.provider.Settings
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import app.vinile.Look
import app.vinile.Sync
import app.vinile.Words
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import uniffi.vinile_mobile.State

private val Night = Color(0xFF08080A)

@Composable
fun PairScreen(sync: Sync, look: Look, state: State, back: (() -> Unit)? = null) {
    StayOn()
    var lost by rememberSaveable { mutableStateOf(false) }
    val top = if (back != null) 52.dp else 22.dp
    if (state.invited) Waiting(sync, state, top) else Scan(sync, look, top) { lost = true }
    if (back != null) BackSign(back)
    if (lost) LostSheet(state) { lost = false }
}

@Composable
private fun Scan(sync: Sync, look: Look, top: Dp, lost: () -> Unit) {
    val context = LocalContext.current
    val activity = LocalActivity.current
    val allowed = { context.checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED }
    var camera by remember { mutableStateOf(allowed()) }
    var refused by rememberSaveable { mutableStateOf(false) }
    var asked by rememberSaveable { mutableStateOf(false) }
    var none by remember { mutableStateOf(false) }
    val ask = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { camera = it; refused = !it }
    LaunchedEffect(Unit) {
        if (!camera && !asked) {
            asked = true
            ask.launch(Manifest.permission.CAMERA)
        }
    }
    // (It may have been allowed in Android's settings meanwhile.)
    LifecycleResumeEffect(Unit) { camera = allowed(); onPauseOrDispose { } }

    val scope = rememberCoroutineScope()
    val touch = LocalHapticFeedback.current
    // The code read last: it is in view for many pictures.
    var last by remember { mutableStateOf("") }
    Box(Modifier.fillMaxSize().background(Night)) {
        if (camera && !none) {
            Scanner(Modifier.fillMaxSize(), failed = { none = true }) { code ->
                if (code != last) {
                    last = code
                    scope.launch { if (sync.pair(code)) touch.performHapticFeedback(HapticFeedbackType.Confirm) }
                }
            }
            Box(Modifier.fillMaxSize().drawBehind { frame() })
        } else {
            val text = when {
                none -> "This phone's camera can't be used right now. Close other apps that may be using it, and open Vinile again."
                refused -> "Vinile uses the camera only here, to read the code. No picture is kept."
                else -> ""
            }
            Column(Modifier.align(Alignment.Center).padding(horizontal = 40.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                Say(text, style = Type.large, colour = Soft, align = TextAlign.Center)
                if (refused && !none) Button("Allow the camera", Modifier.padding(top = 18.dp), main = true) {
                    // Refused twice, Android doesn't ask any more.
                    if (activity?.shouldShowRequestPermissionRationale(Manifest.permission.CAMERA) == true) ask.launch(Manifest.permission.CAMERA)
                    else context.startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", context.packageName, null)))
                }
            }
        }
        Column(
            Modifier.align(Alignment.TopStart).fillMaxWidth().background(Brush.verticalGradient(0f to Night, .62f to Night, 1f to Color.Transparent))
                .statusBarsPadding().padding(start = 24.dp, end = 24.dp, top = top, bottom = 60.dp)
        ) {
            Say("Pair with your computer", style = Type.title)
            Say("In Vinile on the computer, open Settings, then Phone, and press “Pair a phone…”. Then point the camera at the code.", Modifier.padding(top = 10.dp), Type.large, Soft)
        }
        Column(
            Modifier.align(Alignment.BottomStart).fillMaxWidth().background(Brush.verticalGradient(0f to Color.Transparent, .34f to Night, 1f to Night))
                .navigationBarsPadding().padding(start = 24.dp, end = 24.dp, top = 84.dp, bottom = 18.dp)
        ) {
            val (text, colour) = when {
                look.network == false -> "This phone isn't on a Wi-Fi network. It has to be on the same one as the computer." to Danger
                look.trouble != null -> Words.sentence(look.trouble) to Danger
                else -> "Both devices have to be on the same network. Your music goes straight from one to the other." to Soft
            }
            Say(text, Modifier.fillMaxWidth().padding(bottom = 16.dp), Type.small, colour, TextAlign.Center)
            Button("The computer can't find this phone", Modifier.fillMaxWidth(), press = lost)
        }
    }
}

/** Dark around the middle, and a line around the code. */
private fun androidx.compose.ui.graphics.drawscope.DrawScope.frame() {
    val middle = Offset(size.width / 2, size.height * .458f)
    drawRect(Brush.radialGradient(0f to Color.Transparent, .78f to Color.Transparent, 1f to Color.Black.copy(alpha = .86f), center = middle, radius = 262.dp.toPx()))
    val side = minOf(305.dp.toPx(), size.width * .8f)
    drawRoundRect(White, middle - Offset(side / 2, side / 2), Size(side, side), CornerRadius(16.dp.toPx()), Stroke(2.dp.toPx()))
}

/** The code was read: now the computer comes. */
@Composable
private fun Waiting(sync: Sync, state: State, top: Dp) {
    var long by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) {
        delay(8_000)
        long = true
        // The code isn't good for ever.
        while (true) { delay(5_000); sync.refreshSoon() }
    }
    Column(
        Modifier.fillMaxSize().background(Ground).glow(LocalColours.current.tint, 260.dp).statusBarsPadding().navigationBarsPadding()
            .padding(start = 24.dp, end = 24.dp, top = top, bottom = 18.dp)
    ) {
        Say("Code read", style = Type.title)
        Say("The computer looks for this phone now. That takes a few seconds.", Modifier.padding(top = 10.dp), Type.large, Soft)
        Spacer(Modifier.height(36.dp))
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(14.dp)) {
            CircularProgressIndicator(Modifier.size(22.dp), LocalColours.current.accent, 2.5.dp)
            Say("Waiting for the computer", style = Type.medium)
        }
        if (long) Group(Modifier.padding(top = 28.dp), { Address(state, "If it doesn't find this phone") })
        Spacer(Modifier.weight(1f))
        Button("Scan again", Modifier.fillMaxWidth()) { sync.stopPairing() }
    }
}

@Composable
fun Address(state: State, title: String) = Column(Modifier.padding(horizontal = 14.dp, vertical = 13.dp)) {
    Say(title, style = Type.medium)
    val at = state.address
    Say(
        if (at == null) "This phone isn't on a Wi-Fi network right now." else "On the computer, press “The phone isn't found…” and type this address:",
        Modifier.padding(top = 2.dp), Type.small, Soft,
    )
    if (at != null) Say(at, Modifier.padding(top = 8.dp), type(20f, 700, tight = -.01f))
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun LostSheet(state: State, close: () -> Unit) = ModalBottomSheet(close, containerColor = Sheet) {
    Column(Modifier.padding(start = 22.dp, end = 22.dp, bottom = 26.dp)) {
        Say("If the computer can't find this phone", style = type(20f, 750, 1.2f, -.01f))
        val steps = listOf(
            "Both have to be on the same network. A guest Wi-Fi often keeps devices apart.",
            "Leave Vinile open here, and scan the code first.",
            "On the computer, press “The phone isn't found…” under the code" +
                if (state.address == null) ", and type the address this phone shows once it is on the Wi-Fi." else ", and type this address:",
        )
        steps.forEachIndexed { i, s ->
            Row(Modifier.padding(top = 14.dp), Arrangement.spacedBy(12.dp)) {
                Say("${i + 1}", style = Type.medium, colour = LocalColours.current.accent)
                Say(s, colour = Soft)
            }
        }
        state.address?.let { Say(it, Modifier.padding(start = 21.dp, top = 8.dp), type(24f, 750, tight = -.01f)) }
    }
}
