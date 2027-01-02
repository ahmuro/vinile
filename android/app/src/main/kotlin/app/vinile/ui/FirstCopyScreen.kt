package app.vinile.ui

import android.Manifest
import android.os.Build
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.ColorMatrix
import androidx.compose.ui.unit.dp
import app.vinile.Look
import app.vinile.Sync
import app.vinile.Words
import uniffi.vinile_mobile.State

/** Grey and dark: its songs aren't here yet. */
private val Later = ColorFilter.colorMatrix(ColorMatrix().apply {
    setToSaturation(0f)
    timesAssign(ColorMatrix().apply { setToScale(.28f, .28f, .28f, 1f) })
})

/** From being paired to the end of the first sync. `open`: to the library, once there is one. */
@Composable
fun FirstCopyScreen(sync: Sync, look: Look, state: State, open: (() -> Unit)?) {
    val copying = look.copying
    val reached = look.reached
    val computer = state.computer ?: return
    if (copying == null) StayOn()
    val part = (copying?.takeIf { it.new > 0u } ?: reached)?.let(Words::part) ?: 0f
    val begun = copying != null && copying.new > 0u
    Notify(begun)
    Box(Modifier.fillMaxSize().glow(LocalColours.current.tint, 260.dp)) {
        look.wall?.let { Covers(it.covers, part) }
        Box(Modifier.fillMaxWidth().height(70.dp).background(Brush.verticalGradient(listOf(Color.Black.copy(alpha = .7f), Color.Transparent))))
        Column(
            Modifier.align(Alignment.BottomStart).fillMaxWidth().background(Brush.verticalGradient(0f to Color.Transparent, .17f to Ground, 1f to Ground))
                .navigationBarsPadding().padding(start = 24.dp, end = 24.dp, top = 84.dp, bottom = 26.dp)
        ) {
            when {
                copying != null && copying.new > 0u -> {
                    Say("Copying your music", style = Type.title)
                    Ends(Modifier.padding(top = 20.dp, bottom = 8.dp), { Say(Words.songs(copying), style = Type.medium) }, { Say(Words.bytes(copying.bytes, copying.ofBytes), colour = Soft) })
                    Bar(part)
                    Say("If the connection breaks, it goes on from here. You can lock the phone meanwhile.", Modifier.padding(top = 16.dp), colour = Soft)
                    if (open != null) Button("Open my library", Modifier.fillMaxWidth().padding(top = 22.dp), press = open)
                }
                look.syncing -> {
                    Say("Getting your library", style = Type.title)
                    Say("Its lists and covers come first, and then the music.", Modifier.padding(top = 10.dp), Type.large, Soft)
                }
                look.again -> {
                    Say("The connection broke off", style = Type.title)
                    Say("What was copied stays. It goes on by itself as soon as $computer is there again.", Modifier.padding(top = 10.dp), Type.large, Soft)
                }
                reached != null -> {
                    Say("Not all of it is here yet", style = Type.title)
                    look.trouble?.let { Say(Words.sentence(it), Modifier.padding(top = 10.dp), Type.large, Soft) }
                    val here = "${Words.n(minOf(state.songs, reached.ofSongs))} of ${Words.n(reached.ofSongs)} songs came."
                    Say("$here They stay, and the next sync goes on from there.", Modifier.padding(top = 10.dp), Type.large, Soft)
                    Button(
                        if (look.asking) "Looking for $computer…" else "Go on",
                        Modifier.fillMaxWidth().padding(top = 22.dp), main = true, on = !look.asking,
                    ) { sync.syncNow() }
                }
                else -> {
                    Say("Paired with $computer", style = Type.title)
                    Say("Now choose there what to copy, in Settings, then Phone, and press “Sync now”. Leave Vinile open here until it begins.", Modifier.padding(top = 10.dp), Type.large, Soft)
                    val trouble = look.trouble ?: if (look.network == false) "This phone isn't on a Wi-Fi network." else null
                    trouble?.let { Say(Words.sentence(it), Modifier.padding(top = 14.dp), colour = Danger) }
                    Group(Modifier.padding(top = 22.dp), {
                        Column(Modifier.padding(horizontal = 14.dp, vertical = 13.dp)) {
                            Say("If the computer can't find this phone", style = Type.medium)
                            Say(state.address?.let { "Type this address there: $it" } ?: "Connect this phone to the computer's Wi-Fi.", Modifier.padding(top = 2.dp), Type.small, Soft)
                        }
                    })
                }
            }
        }
    }
}

/** Once a copy runs, its notification is worth asking for. */
@Composable
private fun Notify(begun: Boolean) {
    if (Build.VERSION.SDK_INT < 33) return
    val ask = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { }
    var asked by rememberSaveable { mutableStateOf(false) }
    LaunchedEffect(begun) {
        if (!begun || asked) return@LaunchedEffect
        asked = true
        ask.launch(Manifest.permission.POST_NOTIFICATIONS)
    }
}

/** The covers of what is played most: in colour, as far as the songs have come. */
@Composable
private fun Covers(files: List<String>, part: Float) = Column {
    files.chunked(4).filterIndexed { i, r -> i == 0 || r.size == 4 }.forEachIndexed { row, four ->
        Row {
            four.forEachIndexed { i, f ->
                Cover(f, Modifier.weight(1f).aspectRatio(1f), if (row * 4 + i < files.size * part) null else Later)
            }
        }
    }
}
