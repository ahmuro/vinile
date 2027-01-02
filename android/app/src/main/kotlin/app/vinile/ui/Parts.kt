package app.vinile.ui

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.vinile.Library
import app.vinile.Words
import app.vinile.get
import uniffi.vinile_mobile.Album
import uniffi.vinile_mobile.Artist
import uniffi.vinile_mobile.Genre
import uniffi.vinile_mobile.Place
import uniffi.vinile_mobile.Playlist
import uniffi.vinile_mobile.Track

// What the library's pages are put together from.

/** From the edge of the screen. */
val Edge = 20.dp

/** For what isn't on this phone. */
const val AWAY = .45f

fun Library.colours(at: UInt?): Colours? = picture(at)?.let { p -> colour(p.tint)?.let { t -> colour(p.accent)?.let { Colours(t, it) } } }

/** Everything under it takes the colours of this cover. */
@Composable
fun Coloured(colours: Colours?, content: @Composable () -> Unit) =
    CompositionLocalProvider(LocalColours provides (colours ?: LocalColours.current)) { content() }

@Composable
fun Sign(icon: ImageVector, size: Dp, colour: Color = White, modifier: Modifier = Modifier, label: String? = null) =
    Icon(icon, label, modifier.size(size), colour)

/** A sign to press, with room around it for a finger. */
@Composable
fun Tap(icon: ImageVector, label: String, modifier: Modifier = Modifier, size: Dp = 20.dp, colour: Color = White, press: () -> Unit) =
    Box(modifier.size(44.dp).clip(CircleShape).clickable(role = Role.Button, onClick = press), Alignment.Center) { Sign(icon, size, colour, label = label) }

@Composable
fun Heart(liked: Boolean, modifier: Modifier = Modifier, size: Dp = 18.dp, press: () -> Unit) =
    Tap(if (liked) Icons.HeartFilled else Icons.Heart, if (liked) "Liked. Take the like back" else "Like", modifier, size, if (liked) LocalColours.current.accent else Faint, press)

@Composable
fun Chips(all: List<String>, on: String, modifier: Modifier = Modifier, choose: (String) -> Unit) {
    val chosen = remember { BringIntoViewRequester() }
    val room = with(LocalDensity.current) { Rect(-Edge.toPx(), 0f, 120.dp.toPx(), 36.dp.toPx()) }
    LaunchedEffect(on) { chosen.bringIntoView(room) }
    Row(modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = Edge), Arrangement.spacedBy(8.dp)) {
        for (c in all) Box(
            (if (c == on) Modifier.bringIntoViewRequester(chosen) else Modifier).height(36.dp).clip(RoundedCornerShape(18.dp)).background(if (c == on) Color(0xFFF3F3F3) else Color.White.copy(alpha = .085f))
                .clickable { choose(c) }.semantics { role = Role.Tab; selected = c == on }.padding(horizontal = 14.dp),
            Alignment.Center,
        ) { Say(c, style = type(13.5f, 600), colour = if (c == on) Color(0xFF111111) else Soft, lines = 1) }
    }
}

/** "By artist ▾" */
@Composable
fun Choice(all: List<String>, on: String, modifier: Modifier = Modifier, choose: (String) -> Unit) = Box(modifier) {
    var open by remember { mutableStateOf(false) }
    Row(
        Modifier.clip(RoundedCornerShape(6.dp)).clickable(role = Role.DropdownList) { open = true }.padding(horizontal = 6.dp, vertical = 8.dp),
        Arrangement.spacedBy(6.dp), Alignment.CenterVertically,
    ) {
        Say(on, style = type(13f, 600))
        Sign(Icons.Down, 12.dp)
    }
    DropdownMenu(open, { open = false }, containerColor = Color(0xFF242429), shape = RoundedCornerShape(10.dp)) {
        for (c in all) DropdownMenuItem(
            { Say(c, style = type(14.5f, if (c == on) 650 else 450)) }, { open = false; choose(c) },
            trailingIcon = if (c == on) ({ Sign(Icons.Check, 14.dp, LocalColours.current.accent) }) else null,
        )
    }
}

/** The title of a part of a page, and what is at its end. */
@Composable
fun Heading(text: String, modifier: Modifier = Modifier, more: String? = null, press: () -> Unit = {}) =
    Row(modifier.fillMaxWidth().padding(start = Edge, end = Edge - 6.dp, top = 22.dp, bottom = 4.dp), Arrangement.SpaceBetween, Alignment.CenterVertically) {
        Say(text, Modifier.weight(1f).semantics { heading() }, type(17f, 700, 1.3f, -.01f), lines = 1)
        if (more != null) Say(more, Modifier.clip(RoundedCornerShape(6.dp)).clickable(role = Role.Button, onClick = press).padding(6.dp), type(13f, 600), Soft)
    }

// ---------------------------------------------------------------------- covers

/** A place for a cover that there isn't. */
@Composable
fun NoCover(icon: ImageVector, modifier: Modifier) =
    Box(modifier.background(Color(0xFF242428)), Alignment.Center) { Sign(icon, 24.dp, Faint) }

@Composable
fun Picture(l: Library, at: UInt?, size: Int, modifier: Modifier, none: ImageVector = Icons.Library) {
    val f = l.file(at, size)
    if (f != null) Cover(f, modifier) else NoCover(none, modifier)
}

/** Its own cover, or those of its songs. */
@Composable
fun Mosaic(l: Library, cover: UInt?, songs: List<UInt>, size: Int, modifier: Modifier, none: ImageVector = Icons.Playlist) = when {
    cover != null -> Picture(l, cover, size, modifier)
    songs.size >= 4 -> Column(modifier) {
        for (r in 0..1) Row(Modifier.weight(1f)) { for (c in 0..1) Cover(l.file(songs[r * 2 + c], if (size > 300) 300 else 104), Modifier.weight(1f).fillMaxSize()) }
    }
    else -> Picture(l, songs.firstOrNull(), size, modifier, none)
}

@Composable
fun Hearts(modifier: Modifier, size: Dp) =
    Box(modifier.background(LocalColours.current.accent.copy(alpha = .9f)), Alignment.Center) { Sign(Icons.HeartFilled, size, OnAccent) }

// ---------------------------------------------------------------------- tiles

/** A picture with two lines under it. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
fun Tile(title: String, sub: String, modifier: Modifier, here: Boolean = true, hold: (() -> Unit)? = null, press: () -> Unit, picture: @Composable (Modifier) -> Unit) =
    Column(modifier.clip(RoundedCornerShape(4.dp)).combinedClickable(onLongClick = hold, onClick = press).alpha(if (here) 1f else AWAY)) {
        picture(Modifier.fillMaxWidth().aspectRatio(1f).clip(RoundedCornerShape(5.dp)))
        Say(title, Modifier.padding(top = 6.dp), type(12.5f, 600), lines = 1)
        Say(sub, style = type(12f), colour = Soft, lines = 1)
    }

@Composable
fun AlbumTile(l: Library, a: Album, modifier: Modifier, sub: String = a.artist) {
    val nav = LocalNav.current
    Tile(a.title, sub, modifier, l.here(a.tracks), { nav.over = Over.OfAlbum(a.id) }, { nav.go(Kind.Album, a.id) }) { Picture(l, a.picture, 300, it) }
}

@Composable
fun ArtistTile(l: Library, a: Artist, modifier: Modifier) {
    val nav = LocalNav.current
    Tile(a.name, Words.many(a.tracks.size.toUInt(), "track"), modifier, l.here(a.tracks), null, { nav.go(Kind.Artist, a.id) }) {
        Picture(l, a.picture, 300, it.clip(CircleShape), Icons.Artist)
    }
}

/** Its covers in its colour, with its name over them. */
@Composable
fun GenreTile(l: Library, g: Genre, modifier: Modifier) {
    val nav = LocalNav.current
    val tint = l.colours(g.pictures.firstOrNull())?.tint ?: Plain.tint
    Box(modifier.aspectRatio(1.5f).clip(RoundedCornerShape(6.dp)).clickable { nav.go(Kind.Genre, g.id) }) {
        Row(Modifier.fillMaxSize()) { for (p in g.pictures.take(2)) Cover(l.file(p, 300), Modifier.weight(1f).fillMaxSize()) }
        Column(Modifier.fillMaxSize().over(tint).padding(11.dp), Arrangement.Bottom) {
            Say(g.name, style = type(17f, 800, 1.1f, -.02f), lines = 2)
            Say(Words.many(g.tracks.size.toUInt(), "track"), Modifier.padding(top = 2.dp), type(12f, 500), Soft)
        }
    }
}

/** A row of things to scroll sideways. */
@Composable
fun <T> Sideways(all: List<T>, key: (T) -> Any, modifier: Modifier = Modifier, tile: @Composable (T, Modifier) -> Unit) =
    LazyRow(modifier.padding(top = 4.dp), contentPadding = PaddingValues(horizontal = Edge), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        items(all, key) { tile(it, Modifier.width(132.dp)) }
    }

// ---------------------------------------------------------------------- rows

/** A song in a list: in front its cover or its number, at the end what can be done with it. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
fun SongRow(
    l: Library, t: Track, sub: String?, modifier: Modifier = Modifier, number: String? = null, lines: Int = 1,
    hold: () -> Unit, press: () -> Unit, end: @Composable RowScope.() -> Unit,
) {
    val accent = LocalColours.current.accent
    val copy = LocalCopy.current
    val here = t.place == Place.HERE
    Row(
        modifier.fillMaxWidth().heightIn(min = 56.dp).combinedClickable(onLongClick = hold, onClick = { if (t.place == Place.GONE) copy(t.id) else press() }).padding(start = Edge, end = Edge - 12.dp),
        Arrangement.spacedBy(if (number == null) 12.dp else 0.dp), Alignment.CenterVertically,
    ) {
        if (number != null) Say(number, Modifier.width(28.dp), type(13f), Faint, lines = 1)
        else Picture(l, t.picture, 104, Modifier.size(44.dp).clip(RoundedCornerShape(4.dp)).alpha(if (here) 1f else AWAY), Icons.Track)
        Column(Modifier.weight(1f).padding(top = 7.dp, bottom = 7.dp, end = 10.dp)) {
            Say(t.title, style = Type.medium, colour = if (here) White else Faint, lines = lines)
            if (t.place == Place.GONE) Say("Gone from this phone. Copy it again", style = type(12f, 600), colour = accent, lines = 2)
            else if (!sub.isNullOrEmpty()) Say(sub, style = type(12f), colour = if (here) Soft else Faint, lines = 1)
        }
        // (Of one that is gone it says nothing worth the room.)
        if (t.place != Place.GONE) Say(Words.time(t.ms), style = type(13f), colour = Faint)
        end()
    }
}

/** A song with its cover and a menu, as most lists have them. */
@Composable
fun SongRow(l: Library, t: Track, sub: String? = t.artist, over: Over = Over.Song(t.id)) {
    val nav = LocalNav.current
    val menu = { nav.over = over }
    SongRow(l, t, sub, hold = menu, press = menu) { Tap(Icons.More, "More", size = 18.dp, colour = Faint, press = menu) }
}

/** Something with a picture, a name and a word about it. */
@Composable
fun ThingRow(title: String, sub: String, modifier: Modifier = Modifier, press: () -> Unit, end: @Composable RowScope.() -> Unit = {}, picture: @Composable (Modifier) -> Unit) =
    Row(
        modifier.fillMaxWidth().clickable(onClick = press).padding(horizontal = Edge, vertical = 7.dp), Arrangement.spacedBy(14.dp), Alignment.CenterVertically,
    ) {
        picture(Modifier.size(56.dp).clip(RoundedCornerShape(5.dp)))
        Column(Modifier.weight(1f)) {
            Say(title, style = type(15f, 600), lines = 1)
            Say(sub, Modifier.padding(top = 1.dp), type(12.5f), Soft, lines = 1)
        }
        end()
    }

@Composable
fun PlaylistRow(l: Library, p: Playlist, press: () -> Unit) =
    ThingRow(p.title, Words.many(p.entries.size.toUInt(), "track"), press = press) { Mosaic(l, p.cover, p.pictures, 300, it) }

// ---------------------------------------------------------------------- a page

/** A page about one thing: what it is at the top, which scrolls away, and its name stays. */
@Composable
fun Sleeve(
    title: String, modifier: Modifier = Modifier, state: LazyListState = rememberLazyListState(), signs: @Composable RowScope.() -> Unit = {},
    head: @Composable () -> Unit, content: LazyListScope.() -> Unit,
) = Box(modifier.fillMaxSize()) {
    val nav = LocalNav.current
    val tint = LocalColours.current.tint
    LazyColumn(Modifier.fillMaxSize(), state, PaddingValues(bottom = 28.dp)) {
        item("head", "head") {
            Column(Modifier.fillMaxWidth().glow(tint, 420.dp).statusBarsPadding().padding(top = 46.dp)) { head() }
        }
        content()
    }
    val past by remember { derivedStateOf { state.firstVisibleItemIndex > 0 || state.firstVisibleItemScrollOffset > 900 } }
    Row(
        Modifier.fillMaxWidth().background(if (past) lerp(Ground, tint, .5f) else Color.Transparent).statusBarsPadding().height(48.dp).padding(horizontal = 8.dp),
        Arrangement.Start, Alignment.CenterVertically,
    ) {
        Tap(Icons.Back, "Back") { nav.back() }
        Say(if (past) title else "", Modifier.weight(1f).padding(horizontal = 4.dp), type(15.5f, 700), lines = 1)
        signs()
    }
}

/** The picture of what a page is about, with a few words next to it. */
@Composable
fun Front(title: String, facts: List<String>, part: Float, round: Boolean = false, under: @Composable () -> Unit = {}, picture: @Composable (Modifier) -> Unit) = Column(Modifier.padding(horizontal = Edge)) {
    val shape = if (round) CircleShape else RoundedCornerShape(6.dp)
    Row(Modifier.fillMaxWidth().padding(top = 2.dp), Arrangement.spacedBy(16.dp), Alignment.Bottom) {
        picture(Modifier.fillMaxWidth(part).aspectRatio(1f).shadow(18.dp, shape).clip(shape))
        Column { for (f in facts) if (f.isNotEmpty()) Say(f, style = type(13f, 400, 1.62f), colour = Soft, lines = 1) }
    }
    Say(title, Modifier.padding(top = 18.dp).semantics { heading() }, Type.title)
    under()
}
