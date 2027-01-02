package app.vinile.ui

import android.text.format.DateFormat
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import app.vinile.Look
import app.vinile.Sync
import app.vinile.Words
import uniffi.vinile_mobile.Song
import uniffi.vinile_mobile.State

private val Inside = Modifier.padding(horizontal = 14.dp, vertical = 13.dp)

/** The computer it follows, and how the last sync went. */
@Composable
fun ComputerScreen(sync: Sync, look: Look, state: State, back: (() -> Unit)? = null) {
    val computer = state.computer ?: return
    val clock24 = DateFormat.is24HourFormat(LocalContext.current)
    var gone by rememberSaveable { mutableStateOf(false) }
    var unpair by rememberSaveable { mutableStateOf(false) }
    Column(
        Modifier.fillMaxSize().glow(LocalColours.current.tint, 190.dp).verticalScroll(rememberScrollState()).statusBarsPadding().navigationBarsPadding()
            .padding(start = 20.dp, end = 20.dp, top = if (back != null) 52.dp else 22.dp, bottom = 26.dp)
    ) {
        Say(computer, style = Type.title)
        Say("Your library comes from this computer. Only these two devices can read what goes between them.", Modifier.padding(top = 6.dp), colour = Soft)
        val copying = look.copying?.takeIf { it.new > 0u }
        val busy = look.syncing || look.asking || look.again
        Button(
            when {
                look.syncing -> "Syncing…"
                look.asking -> "Looking for $computer…"
                look.again -> "Waiting for $computer…"
                else -> "Sync now"
            },
            Modifier.fillMaxWidth().padding(vertical = 18.dp), main = true, on = !busy,
        ) { sync.syncNow() }
        if (look.again) Say("The connection broke off. What was copied stays, and it goes on by itself once $computer is there again.", Modifier.padding(bottom = 16.dp), colour = Soft)
        look.trouble?.let { Say(Words.sentence(it), Modifier.padding(bottom = 16.dp), colour = Danger) }

        val last = state.last
        Group(
            Modifier,
            if (copying != null) {
                {
                    Column(Inside) {
                        Ends(Modifier.padding(bottom = 9.dp), { Say(Words.songs(copying), style = Type.medium) }, { Say(Words.bytes(copying.bytes, copying.ofBytes), style = Type.small, colour = Soft) })
                        Bar(Words.part(copying))
                        Say("You can lock the phone meanwhile.", Modifier.padding(top = 9.dp), Type.small, Soft)
                    }
                }
            } else null,
            if (last != null) {
                {
                    Column(Inside) {
                        Say("Last sync", style = Type.medium)
                        Say("${Words.time(last.at, clock24)}. ${Words.what(last)}", Modifier.padding(top = 2.dp), Type.small, Soft)
                    }
                }
            } else null,
            // (While songs come in, the row above says how many are here.)
            if (copying == null) {{
                Column(Inside) {
                    val free = state.free
                    Ends(
                        Modifier.padding(bottom = 9.dp),
                        { Say("${Words.many(state.songs, "song")}, ${Words.bytes(state.bytes)}", style = Type.medium) },
                        { if (free != null) Say("${Words.bytes(free)} free", style = Type.small, colour = Soft) },
                    )
                    if (free != null) Bar((state.bytes.toDouble() / (state.bytes + free).toDouble().coerceAtLeast(1.0)).toFloat())
                    Say("To change what is copied, use Settings, then Phone, on the computer.", Modifier.padding(top = 9.dp), Type.small, Soft)
                }
            }} else null,
        )
        if (state.missing > 0u) Group(Modifier.padding(top = 14.dp), {
            Column(Inside) {
                Say(if (state.missing == 1u) "1 song is gone from this phone" else "${Words.n(state.missing)} songs are gone from this phone", style = Type.medium)
                Say(
                    if (state.missing == 1u) "Something else deleted it. It keeps its plays, like and places in playlists." else "Something else deleted them. They keep their plays, likes and places in playlists.",
                    Modifier.padding(top = 2.dp), Type.small, Soft,
                )
                Row(Modifier.padding(top = 12.dp), Arrangement.spacedBy(10.dp)) {
                    Button(if (state.missing == 1u) "Show it" else "Show them", Modifier.weight(1f), height = 42.dp) { gone = true }
                    Button("Copy again", Modifier.weight(1f), on = !busy, height = 42.dp) { sync.copyAgain() }
                }
            }
        })
        Group(
            Modifier.padding(top = 14.dp),
            {
                Column(Inside) {
                    Say("If the computer can't find this phone", style = Type.medium)
                    Say(state.address?.let { "Type this address there: $it" } ?: "This phone isn't on a Wi-Fi network right now.", Modifier.padding(top = 2.dp), Type.small, Soft)
                }
            },
            {
                Say(
                    "Unpair from this computer…",
                    Modifier.fillMaxWidth().clickable(role = Role.Button) { unpair = true }.then(Inside), type(14f, 600), Danger,
                )
            },
        )
    }
    if (back != null) BackSign(back)
    if (gone) GoneSheet(sync) { gone = false }
    if (unpair) AlertDialog(
        { unpair = false }, containerColor = Sheet, shape = RoundedCornerShape(14.dp),
        title = { Say("Unpair from $computer?", style = type(20f, 750, 1.2f, -.01f)) },
        text = { Say("The music and the library stay on this phone. To sync again, scan a new code. On the computer, unpair this phone too.", colour = Soft) },
        confirmButton = { TextButton({ unpair = false; sync.unpair() }) { Say("Unpair", style = Type.button, colour = Danger) } },
        dismissButton = { TextButton({ unpair = false }) { Say("Cancel", style = Type.button) } },
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun GoneSheet(sync: Sync, close: () -> Unit) = ModalBottomSheet(close, containerColor = Sheet) {
    val songs by produceState(emptyList<Song>()) { value = sync.missing() }
    Say("Gone from this phone", Modifier.padding(horizontal = 22.dp), type(20f, 750, 1.2f, -.01f))
    LazyColumn(Modifier.padding(top = 10.dp, bottom = 18.dp)) {
        items(songs, { it.id }) { s ->
            Row(Modifier.fillMaxWidth().padding(horizontal = 22.dp, vertical = 6.dp), Arrangement.spacedBy(12.dp), Alignment.CenterVertically) {
                Cover(s.cover, Modifier.size(44.dp).clip(RoundedCornerShape(4.dp)))
                Column(Modifier.weight(1f)) {
                    Say(s.title, style = Type.medium, lines = 1)
                    Say(s.artist, style = type(12f), colour = Soft, lines = 1)
                }
            }
        }
    }
}
