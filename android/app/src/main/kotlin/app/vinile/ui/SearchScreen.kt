package app.vinile.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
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
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.unit.dp
import app.vinile.Library
import app.vinile.Words
import app.vinile.get
import kotlinx.coroutines.delay
import uniffi.vinile_mobile.Hits
import uniffi.vinile_mobile.Top

@Composable
fun SearchScreen() {
    val l = LocalLibrary.current
    val focus = LocalFocusManager.current
    val field = remember { FocusRequester() }
    var query by rememberSaveable { mutableStateOf("") }
    var all by rememberSaveable { mutableStateOf(false) }
    var hits by remember { mutableStateOf<Hits?>(null) }
    val list = rememberLazyListState()
    LaunchedEffect(l, query) {
        if (query.isBlank()) { hits = null; return@LaunchedEffect }
        if (hits != null) delay(60)
        hits = l.search(query)
    }
    LaunchedEffect(Unit) { if (query.isEmpty()) field.requestFocus() }
    val top = hits?.top?.let { of(l, it) }
    Coloured(top?.colours) {
        Column(Modifier.fillMaxSize().glow(LocalColours.current.tint, 300.dp).statusBarsPadding().imePadding()) {
            Row(
                Modifier.padding(horizontal = Edge, vertical = 8.dp).fillMaxWidth().height(48.dp).clip(RoundedCornerShape(8.dp)).background(Color.White.copy(alpha = .12f)).padding(start = 14.dp, end = 2.dp),
                Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
            ) {
                Sign(Icons.Search, 17.dp, White)
                Box(Modifier.weight(1f)) {
                    if (query.isEmpty()) Say("Songs, albums, artists, playlists", style = type(15.5f), colour = Soft, lines = 1)
                    BasicTextField(
                        query, { query = it; all = false; list.requestScrollToItem(0) }, Modifier.fillMaxWidth().focusRequester(field),
                        textStyle = type(15.5f, 500).copy(color = White), singleLine = true, cursorBrush = SolidColor(LocalColours.current.accent),
                        keyboardOptions = KeyboardOptions(KeyboardCapitalization.None, autoCorrectEnabled = false, imeAction = ImeAction.Search),
                        keyboardActions = KeyboardActions(onSearch = { focus.clearFocus() }),
                    )
                }
                if (query.isNotEmpty()) Tap(Icons.Clear, "Clear", size = 14.dp, colour = Soft) { query = ""; field.requestFocus() } else Box(Modifier.size(1.dp))
            }
            // (What is scrolled through isn't typed over.)
            LaunchedEffect(list.isScrollInProgress) { if (list.isScrollInProgress) focus.clearFocus() }
            val h = hits ?: return@Column
            val b = l.books
            if (h.top == null) {
                Say("Nothing like “${query.trim()}” in your library.", Modifier.padding(horizontal = Edge, vertical = 18.dp), Type.large, Soft)
                return@Column
            }
            LazyColumn(Modifier.fillMaxSize(), list, PaddingValues(bottom = 24.dp)) {
                item("top") { top?.let { Best(it) } }
                if (h.tracks.isNotEmpty()) {
                    item("tracks") { Heading("Tracks", more = if (h.tracks.size > FEW && !all) "Show all" else null) { all = true } }
                    items(if (all) h.tracks else h.tracks.take(FEW), { b.tracks[it].id }, { "song" }) { SongRow(l, b.tracks[it]) }
                }
                if (h.albums.isNotEmpty()) item("albums") {
                    Heading("Albums")
                    Sideways(h.albums, { b.albums[it].id }) { i, m -> AlbumTile(l, b.albums[i], m) }
                }
                if (h.artists.isNotEmpty()) item("artists") {
                    Heading("Artists")
                    Sideways(h.artists, { b.artists[it].id }) { i, m -> ArtistTile(l, b.artists[i], m) }
                }
                if (h.playlists.isNotEmpty()) {
                    item("playlists") { Heading("Playlists") }
                    items(h.playlists, { "p" + b.playlists[it].id }) {
                        val nav = LocalNav.current
                        PlaylistRow(l, b.playlists[it]) { nav.go(Kind.Playlist, b.playlists[it].id) }
                    }
                }
                if (h.genres.isNotEmpty()) item("genres") {
                    Heading("Genres")
                    Sideways(h.genres, { b.genres[it].id }) { i, m -> GenreTile(l, b.genres[i], m) }
                }
            }
        }
    }
}

private const val FEW = 5

private class Found(val title: String, val sub: String, val colours: Colours?, val round: Boolean, val open: (Nav) -> Unit, val picture: @Composable (Modifier) -> Unit)

private fun of(l: Library, top: Top): Found {
    val b = l.books
    return when (top) {
        is Top.Track -> b.tracks[top.at].let { t ->
            Found(t.title, "Song, ${t.artist}", l.colours(t.picture), false, { it.over = Over.Song(t.id) }) { Picture(l, t.picture, 300, it, Icons.Track) }
        }
        is Top.Album -> b.albums[top.at].let { a ->
            Found(a.title, "Album, ${a.artist}", l.colours(a.picture), false, { it.go(Kind.Album, a.id) }) { Picture(l, a.picture, 300, it) }
        }
        is Top.Artist -> b.artists[top.at].let { a ->
            Found(a.name, "Artist, ${Words.many(a.tracks.size.toUInt(), "track")}", l.colours(a.picture), true, { it.go(Kind.Artist, a.id) }) { Picture(l, a.picture, 300, it, Icons.Artist) }
        }
        is Top.Genre -> b.genres[top.at].let { g ->
            Found(g.name, "Genre, ${Words.many(g.tracks.size.toUInt(), "track")}", l.colours(g.pictures.firstOrNull()), false, { it.go(Kind.Genre, g.id) }) { Mosaic(l, null, g.pictures, 300, it, Icons.Genre) }
        }
        is Top.Playlist -> b.playlists[top.at].let { p ->
            Found(p.title, "Playlist, ${Words.many(p.entries.size.toUInt(), "track")}", l.colours(p.pictures.firstOrNull()), false, { it.go(Kind.Playlist, p.id) }) { Mosaic(l, p.cover, p.pictures, 300, it) }
        }
    }
}

/** What was most likely meant. */
@Composable
private fun Best(f: Found) {
    val nav = LocalNav.current
    Row(Modifier.fillMaxWidth().clickable { f.open(nav) }.padding(horizontal = Edge, vertical = 10.dp), Arrangement.spacedBy(14.dp), Alignment.CenterVertically) {
        f.picture(Modifier.size(76.dp).clip(if (f.round) CircleShape else RoundedCornerShape(6.dp)))
        Column(Modifier.weight(1f)) {
            Say(f.title, style = type(22f, 800, 1.15f, -.02f), lines = 2)
            Say(f.sub, Modifier.padding(top = 2.dp), Type.small, Soft, lines = 1)
        }
    }
}
