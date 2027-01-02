package app.vinile.ui

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.dp
import app.vinile.Words
import app.vinile.get
import kotlinx.coroutines.launch
import uniffi.vinile_mobile.Order

/** A choice of the user's that is still the same the next time Vinile is opened. */
@Composable
fun rememberKept(name: String, first: String): Pair<String, (String) -> Unit> {
    val kept = LocalContext.current.let { remember { it.getSharedPreferences("look", 0) } }
    var now by remember { mutableStateOf(kept.getString(name, first) ?: first) }
    return now to { now = it; kept.edit().putString(name, it).apply() }
}

@Composable
fun LibraryScreen(liked: List<Long>, syncing: Boolean, computer: () -> Unit) {
    val l = LocalLibrary.current
    val b = l.books
    val (part, show) = rememberKept("library", "Albums")
    val places = rememberSaveableStateHolder()
    Column(Modifier.fillMaxSize().glow(LocalColours.current.tint, 190.dp).statusBarsPadding()) {
        Row(Modifier.fillMaxWidth().padding(start = Edge, end = 8.dp, top = 8.dp, bottom = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            Say("Library", Modifier.weight(1f), Type.title)
            Tap(Icons.Computer, if (syncing) "Your computer, syncing now" else "Your computer", size = 19.dp, colour = if (syncing) LocalColours.current.accent else Soft, press = computer)
        }
        Chips(listOf("Playlists", "Albums", "Artists", "Tracks", "Genres"), part, choose = show)
        places.SaveableStateProvider(part) {
            when (part) {
                "Playlists" -> Playlists(liked)
                "Artists" -> {
                    val (which, choose) = rememberKept("artists", ALL)
                    val some = remember(b, which) {
                        if (which == ALL) b.artistsByName else b.artistsByName.only { b.artists[it].albums.isNotEmpty() }
                    }
                    Shelf(Words.many(some.items.size.toUInt(), "artist"), listOf(ALL, "With albums"), which, choose, some, { b.artists[it].id }) { i, m -> ArtistTile(l, b.artists[i], m) }
                }
                "Tracks" -> Tracks()
                "Genres" -> Genres()
                else -> {
                    val (by, choose) = rememberKept("albums", "By artist")
                    val order = when (by) {
                        "By title" -> b.albumsByTitle
                        "By year" -> b.albumsByYear
                        "Recently added" -> b.albumsByAdded
                        else -> b.albumsByArtist
                    }
                    Shelf(Words.many(order.items.size.toUInt(), "album"), listOf("By artist", "By title", "By year", "Recently added"), by, choose, order, { b.albums[it].id }) { i, m ->
                        val a = b.albums[i]
                        AlbumTile(l, a, m, if (by == "By year" && a.year != null) "${a.year}, ${a.artist}" else a.artist)
                    }
                }
            }
        }
    }
}

private const val ALL = "All artists"

/** Without the others, and with each letter where it begins then. */
private fun Order.only(those: (UInt) -> Boolean): Order {
    val kept = items.withIndex().filter { those(it.value) }
    val letters = letters.mapIndexedNotNull { i, x ->
        val end = letters.getOrNull(i + 1)?.at?.toInt() ?: items.size
        val at = kept.indexOfFirst { it.index >= x.at.toInt() }
        x.copy(at = at.toUInt()).takeIf { at >= 0 && kept[at].index < end }
    }
    return Order(kept.map { it.value }, letters)
}

/** How many there are, and in which order. */
@Composable
private fun Count(text: String, orders: List<String>, order: String, choose: (String) -> Unit) =
    Row(Modifier.fillMaxWidth().padding(start = Edge, end = Edge - 6.dp, top = 8.dp, bottom = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        Say(text, Modifier.weight(1f), Type.small, Soft)
        Choice(orders, order, choose = choose)
    }

/** Three tiles in a row, or more where there is room, and the letters to jump to. */
@Composable
private fun Shelf(count: String, orders: List<String>, by: String, choose: (String) -> Unit, order: Order, key: (UInt) -> Any, tile: @Composable (UInt, Modifier) -> Unit) = Column {
    Count(count, orders, by, choose)
    // (Another order begins at its top.)
    val places = rememberSaveableStateHolder()
    places.SaveableStateProvider(by) {
        val grid = rememberLazyGridState()
        val scope = rememberCoroutineScope()
        val strip = order.letters.size > 1 && order.items.size > 30
        Box(Modifier.fillMaxSize()) {
            LazyVerticalGrid(
                GridCells.Adaptive(96.dp), Modifier.fillMaxSize(), grid, PaddingValues(start = Edge, end = if (strip) 32.dp else Edge, top = 4.dp, bottom = 24.dp),
                verticalArrangement = Arrangement.spacedBy(14.dp), horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                items(order.items, key) { tile(it, Modifier) }
            }
            if (strip) {
                val first by remember(grid) { derivedStateOf { grid.firstVisibleItemIndex } }
                Letters(order, first, Modifier.align(Alignment.CenterEnd)) { scope.launch { grid.scrollToItem(it) } }
            }
        }
    }
}

@Composable
private fun Tracks() = Column {
    val l = LocalLibrary.current
    val b = l.books
    val (by, choose) = rememberKept("tracks", "By artist")
    val order = when (by) {
        "By title" -> b.tracksByTitle
        "Recently added" -> b.tracksByAdded
        "Most played" -> b.tracksByPlays
        else -> b.tracksByArtist
    }
    Count(Words.many(order.items.size.toUInt(), "track"), listOf("By artist", "By title", "Recently added", "Most played"), by, choose)
    val places = rememberSaveableStateHolder()
    places.SaveableStateProvider(by) {
        val list = rememberLazyListState()
        val scope = rememberCoroutineScope()
        val strip = order.letters.size > 1 && order.items.size > 30
        Box(Modifier.fillMaxSize()) {
            LazyColumn(Modifier.fillMaxSize().padding(end = if (strip) 12.dp else 0.dp), list, PaddingValues(bottom = 24.dp)) {
                items(order.items, { b.tracks[it].id }, { "song" }) {
                    val t = b.tracks[it]
                    SongRow(l, t, if (by == "Most played") "${t.artist}, ${Words.many(t.plays, "play")}" else t.artist)
                }
            }
            if (strip) {
                val first by remember(list) { derivedStateOf { list.firstVisibleItemIndex } }
                Letters(order, first, Modifier.align(Alignment.CenterEnd)) { scope.launch { list.scrollToItem(it) } }
            }
        }
    }
}

@Composable
private fun Genres() = Column {
    val l = LocalLibrary.current
    val b = l.books
    Say(Words.many(b.genresBySize.items.size.toUInt(), "genre"), Modifier.padding(start = Edge, top = 16.dp, bottom = 12.dp), Type.small, Soft)
    LazyVerticalGrid(
        GridCells.Adaptive(150.dp), Modifier.fillMaxSize(), contentPadding = PaddingValues(start = Edge, end = Edge, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp), horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        items(b.genresBySize.items, { b.genres[it].id }) { GenreTile(l, b.genres[it], Modifier) }
    }
}

@Composable
private fun Playlists(liked: List<Long>) = Column {
    val l = LocalLibrary.current
    val nav = LocalNav.current
    val all = l.books.playlists
    Row(Modifier.fillMaxWidth().padding(start = Edge, end = Edge - 6.dp, top = 8.dp, bottom = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        Say(Words.many(all.size.toUInt(), "playlist"), Modifier.weight(1f), Type.small, Soft)
        Row(
            Modifier.clip(RoundedCornerShape(6.dp)).clickable(role = Role.Button) { nav.over = Over.NewPlaylist(emptyList()) }.padding(horizontal = 6.dp, vertical = 8.dp),
            Arrangement.spacedBy(6.dp), Alignment.CenterVertically,
        ) {
            Sign(Icons.Add, 12.dp)
            Say("New playlist", style = type(13f, 600))
        }
    }
    LazyColumn(Modifier.fillMaxSize(), contentPadding = PaddingValues(bottom = 24.dp)) {
        item("liked") { ThingRow("Liked songs", Words.many(liked.size.toUInt(), "track"), press = { nav.go(Kind.Liked) }) { Hearts(it, 22.dp) } }
        items(all, { it.id }) { p -> PlaylistRow(l, p) { nav.go(Kind.Playlist, p.id) } }
    }
}

private const val LETTERS = "#ABCDEFGHIJKLMNOPQRSTUVWXYZ"

/** Down the side: a finger on a letter, or moving over them, goes there. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun Letters(order: Order, first: Int, modifier: Modifier, jump: (Int) -> Unit) {
    val now = order.letters.filter { it.at.toInt() <= first }.maxByOrNull { it.at }?.letter
    var held by remember { mutableStateOf<String?>(null) }
    fun to(letter: Char) {
        // Nothing under it: the next one that has something.
        val l = order.letters.filter { it.letter[0] == letter }.ifEmpty { order.letters.filter { it.letter[0] > letter && it.letter != "#" } }.minByOrNull { it.letter }
            ?: order.letters.last()
        if (held != l.letter) {
            held = l.letter
            jump(l.at.toInt())
        }
    }
    Row(modifier.fillMaxHeight().padding(top = 6.dp, bottom = 10.dp), verticalAlignment = Alignment.CenterVertically) {
        held?.let {
            Box(Modifier.padding(end = 18.dp).size(64.dp).clip(RoundedCornerShape(14.dp)).background(Sheet), Alignment.Center) { Say(it, style = type(28f, 800)) }
        }
        // (For a reader of the screen they are 27 signs in the way: it scrolls the list itself.)
        Column(
            Modifier.fillMaxHeight().width(26.dp).clearAndSetSemantics { }.pointerInput(order) {
                fun at(y: Float) = LETTERS[(y / size.height * LETTERS.length).toInt().coerceIn(0, LETTERS.lastIndex)]
                awaitEachGesture {
                    val down = awaitFirstDown()
                    down.consume()
                    to(at(down.position.y))
                    do {
                        val e = awaitPointerEvent()
                        e.changes.forEach { it.consume() }
                        e.changes.firstOrNull { it.pressed }?.let { to(at(it.position.y)) }
                    } while (e.changes.any { it.pressed })
                    held = null
                }
            },
            Arrangement.SpaceBetween, Alignment.CenterHorizontally,
        ) {
            for (c in LETTERS) {
                val on = "$c" == (held ?: now)
                Say("$c", Modifier.weight(1f, false), type(9.5f, if (on) 800 else 600, 1f), if (on) White else Faint, lines = 1)
            }
        }
    }
}
