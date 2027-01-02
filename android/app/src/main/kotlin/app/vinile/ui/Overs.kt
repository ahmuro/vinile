package app.vinile.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import app.vinile.Library
import app.vinile.Music
import app.vinile.Sync
import app.vinile.Words
import app.vinile.get
import uniffi.vinile_mobile.Place
import uniffi.vinile_mobile.Track

/** What comes up over the page: menus from below, and questions. */
@Composable
fun Overs(music: Music, sync: Sync, liked: Set<Long>) {
    val nav = LocalNav.current
    val l = LocalLibrary.current
    val close = { nav.over = null }
    when (val o = nav.over) {
        null -> {}
        is Over.Song -> l.track(o.track)?.let { SongMenu(l, it, o, music, sync, it.id in liked, close) }
        is Over.AddTo -> AddTo(l, o.tracks, music, close)
        is Over.Info -> l.track(o.track)?.let { Info(l, it, close) }
        is Over.OfAlbum -> l.album(o.album)?.let { a ->
            Menu(close, { ThingHead(a.title, a.artist) { Picture(l, a.picture, 104, it) } }) {
                Item(Icons.Playlist, "Add to playlist…") { nav.over = Over.AddTo(a.tracks.map { l.books.tracks[it].id }) }
                a.by?.let { by -> Item(Icons.Artist, "Go to artist") { nav.go(Kind.Artist, l.books.artists[by].id) } }
                if (nav.here.lastOrNull() != Page(Kind.Album, a.id)) Item(Icons.Library, "Go to album") { nav.go(Kind.Album, a.id) }
            }
        }
        is Over.OfPlaylist -> l.playlist(o.playlist)?.let { p ->
            Menu(close, { ThingHead(p.title, Words.many(p.entries.size.toUInt(), "track")) { Mosaic(l, p.cover, p.pictures, 300, it) } }) {
                Item(Icons.Playlist, "Add to another playlist…") { nav.over = Over.AddTo(p.entries.mapNotNull { it.track }.map { l.books.tracks[it].id }) }
                Item(Icons.Edit, "Rename…") { nav.over = Over.Rename(p.id) }
                Item(Icons.Delete, "Delete…") { nav.over = Over.Delete(p.id) }
            }
        }
        is Over.NewPlaylist -> AskName("New playlist", "", "Create", l.books.playlists.map { it.title }, close) { music.newPlaylist(it, o.tracks) }
        is Over.Rename -> l.playlist(o.playlist)?.let { p ->
            AskName("Rename playlist", p.title, "Rename", l.books.playlists.filter { it.id != p.id }.map { it.title }, close) { music.rename(p.id, it) }
        }
        is Over.Delete -> l.playlist(o.playlist)?.let { p ->
            Ask("Delete “${p.title}”?", "It is deleted on the computer too, at the next sync: there it goes to the trash. Its songs stay.", "Delete", Danger, close) { music.delete(p.id, p.title) }
        }
    }
}

// ---------------------------------------------------------------------- menus

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun Menu(close: () -> Unit, head: @Composable () -> Unit, items: @Composable ColumnScope.() -> Unit) = ModalBottomSheet(
    close, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true), containerColor = Sheet, shape = RoundedCornerShape(topStart = 16.dp, topEnd = 16.dp),
    dragHandle = { Box(Modifier.padding(top = 10.dp, bottom = 12.dp).size(36.dp, 4.dp).clip(RoundedCornerShape(2.dp)).background(Color.White.copy(alpha = .28f))) },
) {
    Column(Modifier.verticalScroll(rememberScrollState()).padding(bottom = 10.dp)) {
        head()
        Box(Modifier.padding(horizontal = 22.dp, vertical = 6.dp).fillMaxWidth().height(1.dp).background(Line))
        items()
    }
}

@Composable
private fun ThingHead(title: String, sub: String, end: @Composable () -> Unit = {}, picture: @Composable (Modifier) -> Unit) =
    Row(Modifier.fillMaxWidth().padding(start = 22.dp, end = 12.dp, bottom = 8.dp), Arrangement.spacedBy(13.dp), Alignment.CenterVertically) {
        picture(Modifier.size(50.dp).clip(RoundedCornerShape(4.dp)))
        Column(Modifier.weight(1f)) {
            Say(title, style = type(15.5f, 650), lines = 2)
            Say(sub, style = Type.small, colour = Soft, lines = 1)
        }
        end()
    }

@Composable
private fun Item(icon: ImageVector, text: String, press: () -> Unit) =
    Row(
        Modifier.fillMaxWidth().heightIn(min = 50.dp).clickable(role = Role.Button, onClick = press).padding(horizontal = 22.dp), Arrangement.spacedBy(18.dp), Alignment.CenterVertically,
    ) {
        Sign(icon, 20.dp, Soft)
        Say(text, style = type(15f, 500), lines = 1)
    }

@Composable
private fun SongMenu(l: Library, t: Track, o: Over.Song, music: Music, sync: Sync, liked: Boolean, close: () -> Unit) {
    val nav = LocalNav.current
    Coloured(l.colours(t.picture)) {
        Menu(close, { ThingHead(t.title, t.artist, { Heart(liked, size = 22.dp) { music.like(t.id, !liked) } }) { Picture(l, t.picture, 104, it, Icons.Track) } }) {
            if (t.place == Place.GONE) Item(Icons.Down, "Copy it to this phone again") { close(); sync.copyAgain(listOf(t.id)) }
            Item(Icons.Playlist, "Add to playlist…") { nav.over = Over.AddTo(listOf(t.id)) }
            if (o.playlist != null) l.playlist(o.playlist)?.let { p -> Item(Icons.Delete, "Remove from this playlist") { close(); music.removeFrom(p.id, p.title, o.at, o.location) } }
            val album = t.album?.let { l.books.albums[it] }
            if (album != null && nav.here.lastOrNull() != Page(Kind.Album, album.id)) Item(Icons.Library, "Go to album") { nav.go(Kind.Album, album.id) }
            val people = t.credits.mapNotNull { c -> c.artist?.let { l.books.artists[it] } }.filter { nav.here.lastOrNull() != Page(Kind.Artist, it.id) }
            for (a in people.take(4)) Item(Icons.Artist, if (t.credits.size == 1) "Go to artist" else "Go to ${a.name}") { nav.go(Kind.Artist, a.id) }
            Item(Icons.Info, "Track info") { nav.over = Over.Info(t.id) }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun AddTo(l: Library, tracks: List<Long>, music: Music, close: () -> Unit) = ModalBottomSheet(close, containerColor = Sheet) {
    val nav = LocalNav.current
    Say("Add to playlist", Modifier.padding(start = 22.dp, bottom = 6.dp), type(20f, 750, 1.2f, -.01f))
    LazyColumn(Modifier.padding(bottom = 10.dp)) {
        item("new") { ThingRow("New playlist…", Words.many(tracks.size.toUInt(), "track") + " in it", press = { nav.over = Over.NewPlaylist(tracks) }) { NoCover(Icons.Add, it) } }
        items(l.books.playlists, { it.id }) { p ->
            val in_ = remember(p, tracks) { p.entries.mapNotNull { it.track }.map { l.books.tracks[it].id }.toSet().let { has -> tracks.count { it in has } } }
            val sub = when {
                in_ == 0 -> Words.many(p.entries.size.toUInt(), "track")
                tracks.size == 1 -> "It is already in there"
                else -> "$in_ of them are already in there"
            }
            ThingRow(p.title, sub, press = { close(); music.addTo(p.id, p.title, tracks) }) { Mosaic(l, p.cover, p.pictures, 300, it) }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun Info(l: Library, t: Track, close: () -> Unit) = ModalBottomSheet(close, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true), containerColor = Sheet) {
    val album = t.album?.let { l.books.albums[it] }
    Column(Modifier.verticalScroll(rememberScrollState()).padding(start = 22.dp, end = 22.dp, bottom = 20.dp)) {
        Say(t.title, Modifier.padding(bottom = 10.dp), type(20f, 750, 1.2f, -.01f))
        val facts = listOf(
            "Artist" to t.artist,
            "Album" to album?.title,
            "Track" to t.number?.let { n -> t.disc?.takeIf { it > 1u }?.let { "$n, on disc $it" } ?: "$n" },
            "Year" to t.year?.toString(),
            "Genre" to t.genre?.let { l.books.genres[it].name },
            "Length" to Words.time(t.ms),
            "Quality" to t.quality.replace(" · ", ", "),
            "Size" to Words.bytes(t.size),
            "Played" to if (t.plays == 0u) "Not yet" else if (t.plays == 1u) "Once" else "${Words.n(t.plays)} times",
            "File" to t.path,
            "Here" to when (t.place) {
                Place.HERE -> "On this phone"
                Place.GONE -> "Something else on this phone deleted it"
                Place.AWAY -> "Only on your computer"
            },
        )
        for ((name, value) in facts) if (!value.isNullOrEmpty()) Row(Modifier.padding(vertical = 5.dp)) {
            Say(name, Modifier.width(82.dp), colour = Faint)
            Say(value, Modifier.weight(1f))
        }
    }
}

// ---------------------------------------------------------------------- questions

@Composable
fun Ask(title: String, text: String, yes: String, colour: Color = White, close: () -> Unit, press: () -> Unit) = AlertDialog(
    close, containerColor = Sheet, shape = RoundedCornerShape(14.dp),
    title = { Say(title, style = type(20f, 750, 1.2f, -.01f)) }, text = { Say(text, colour = Soft) },
    confirmButton = { TextButton({ close(); press() }) { Say(yes, style = Type.button, colour = colour) } },
    dismissButton = { TextButton(close) { Say("Cancel", style = Type.button) } },
)

/** `taken`: names there already, for which it is a file with the same name on the computer. */
@Composable
private fun AskName(title: String, first: String, yes: String, taken: List<String>, close: () -> Unit, press: (String) -> Unit) {
    var name by rememberSaveable(stateSaver = TextFieldValue.Saver) { mutableStateOf(TextFieldValue(first, TextRange(0, first.length))) }
    val field = remember { FocusRequester() }
    val text = name.text.trim()
    val twice = taken.any { it.equals(text, ignoreCase = true) }
    val good = text.isNotEmpty() && !twice
    val done = { if (good) { close(); if (text != first) press(text) } }
    LaunchedEffect(Unit) { field.requestFocus() }
    AlertDialog(
        close, containerColor = Sheet, shape = RoundedCornerShape(14.dp),
        title = { Say(title, style = type(20f, 750, 1.2f, -.01f)) },
        text = {
            Column {
                Box(Modifier.fillMaxWidth().clip(RoundedCornerShape(8.dp)).background(Color.White.copy(alpha = .1f)).padding(horizontal = 14.dp, vertical = 13.dp)) {
                    if (name.text.isEmpty()) Say("Name", style = type(15.5f), colour = Faint)
                    BasicTextField(
                        name, { name = it }, Modifier.fillMaxWidth().focusRequester(field), textStyle = type(15.5f, 500).copy(color = White), singleLine = true,
                        cursorBrush = SolidColor(LocalColours.current.accent), keyboardActions = KeyboardActions(onDone = { done() }),
                        keyboardOptions = KeyboardOptions(KeyboardCapitalization.Sentences, imeAction = ImeAction.Done),
                    )
                }
                Say(if (twice) "You have a playlist with this name." else "", Modifier.padding(top = 8.dp), Type.small, Danger)
            }
        },
        confirmButton = { TextButton(done, enabled = good) { Say(yes, style = Type.button, colour = if (good) LocalColours.current.accent else Faint) } },
        dismissButton = { TextButton(close) { Say("Cancel", style = Type.button) } },
    )
}
