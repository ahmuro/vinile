package app.vinile.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import app.vinile.Library
import app.vinile.Music
import app.vinile.Words
import app.vinile.get
import uniffi.vinile_mobile.Album
import uniffi.vinile_mobile.Artist
import uniffi.vinile_mobile.Genre
import uniffi.vinile_mobile.Place
import uniffi.vinile_mobile.Playlist
import uniffi.vinile_mobile.Track

private fun tracks(n: Int) = Words.many(n.toUInt(), "track")

private fun Library.total(all: List<UInt>) = Words.total(all.sumOf { books.tracks[it].ms.toLong() })

/** How many of these are only on the computer, if that is worth a word. */
private fun Library.away(all: List<UInt>): String? {
    val n = all.count { books.tracks[it].place == Place.AWAY }
    return when {
        n == 0 -> null
        n == all.size -> if (n == 1) "This song is only on your computer." else "These songs are only on your computer."
        else -> "${Words.many(n.toUInt(), "song")} ${if (n == 1) "is" else "are"} only on your computer."
    }
}

@Composable
private fun Away(text: String?) {
    if (text != null) Say(text, Modifier.padding(start = Edge, end = Edge, top = 12.dp), Type.small, Soft)
}

/** A name that leads somewhere. */
@Composable
private fun Link(text: String, press: (() -> Unit)?) {
    val m = Modifier.padding(top = 1.dp).clip(RoundedCornerShape(4.dp))
    Say(text, if (press != null) m.clickable(role = Role.Button, onClick = press).padding(vertical = 4.dp) else m.padding(vertical = 4.dp), type(15f, 600))
}

@Composable
fun AlbumPage(a: Album, liked: Set<Long>, music: Music) {
    val l = LocalLibrary.current
    val nav = LocalNav.current
    val b = l.books
    Coloured(l.colours(a.picture)) {
        Sleeve(a.title, signs = { Tap(Icons.More, "More") { nav.over = Over.OfAlbum(a.id) } }, head = {
            Front(
                a.title, listOf(a.year?.toString() ?: "", tracks(a.tracks.size), l.total(a.tracks), a.quality ?: ""), .63f,
                under = { Link(a.artist, a.by?.let { by -> { nav.go(Kind.Artist, b.artists[by].id) } }) },
            ) { Picture(l, a.picture, 640, it) }
            Away(l.away(a.tracks))
            Spacer(Modifier.height(10.dp))
        }) {
            val discs = a.tracks.map { b.tracks[it].disc ?: 1u }.distinct().size > 1
            itemsIndexed(a.tracks, { _, i -> b.tracks[i].id }, { _, _ -> "song" }) { n, i ->
                val t = b.tracks[i]
                val disc = t.disc ?: 1u
                if (discs && (n == 0 || (b.tracks[a.tracks[n - 1]].disc ?: 1u) != disc)) Say("Disc $disc", Modifier.padding(start = Edge, top = 16.dp, bottom = 4.dp), type(13f, 700), Soft)
                val menu = { nav.over = Over.Song(t.id) }
                SongRow(l, t, guests(t, a), number = (t.number ?: (n + 1).toUInt()).toString(), lines = 2, hold = menu, press = menu) {
                    Heart(t.id in liked) { music.like(t.id, t.id !in liked) }
                }
            }
            val more = a.by?.let { b.artists[it] }
            val others = more?.albums.orEmpty().filter { b.albums[it].id != a.id }
            if (more != null && others.isNotEmpty()) item("more", "more") {
                Heading("More by ${more.name}", more = "Show all") { nav.go(Kind.Artist, more.id) }
                Sideways(others, { b.albums[it].id }) { i, m -> AlbumTile(l, b.albums[i], m, b.albums[i].year?.toString() ?: "") }
            }
        }
    }
}

/** Who else plays on a song of an album; on somebody else's, who it is by. */
private fun guests(t: Track, a: Album): String? {
    val names = t.credits.map { it.name }
    val own = a.artist.split(", ").toSet()
    val others = names.filter { it !in own }
    return when {
        others.isEmpty() -> null
        others.size < names.size -> "with " + others.joinToString(", ")
        else -> t.artist.takeIf { it != a.artist }
    }
}

@Composable
fun ArtistPage(a: Artist) {
    val l = LocalLibrary.current
    val nav = LocalNav.current
    val b = l.books
    var all by rememberSaveable { mutableStateOf(false) }
    Coloured(l.colours(a.picture)) {
        Sleeve(a.name, head = {
            val albums = if (a.albums.isEmpty()) "" else Words.many(a.albums.size.toUInt(), "album")
            Front(a.name, listOf(tracks(a.tracks.size), albums, l.total(a.tracks)), .476f, round = true) { Picture(l, a.picture, 640, it, Icons.Artist) }
            Away(l.away(a.tracks))
            Heading(if (a.tracks.size > TOP) "Top tracks" else "Tracks", more = if (a.tracks.size > TOP && !all) "Show all" else null) { all = true }
        }) {
            songs(l, if (all) a.tracks else a.tracks.take(TOP)) { b.albums.getOrNull(it.album?.toInt() ?: -1)?.title ?: it.artist }
            if (a.albums.isNotEmpty()) item("albums") {
                Heading("Albums")
                Sideways(a.albums, { b.albums[it].id }) { i, m -> AlbumTile(l, b.albums[i], m, b.albums[i].year?.toString() ?: "") }
            }
            if (a.appearsOn.isNotEmpty()) item("on") {
                Heading("Appears on")
                Sideways(a.appearsOn, { b.albums[it].id }) { i, m -> AlbumTile(l, b.albums[i], m) }
            }
        }
    }
}

private const val TOP = 5

private fun LazyListScope.songs(l: Library, all: List<UInt>, sub: (Track) -> String) =
    itemsIndexed(all, { _, i -> l.books.tracks[i].id }, { _, _ -> "song" }) { _, i -> SongRow(l, l.books.tracks[i], sub(l.books.tracks[i])) }

@Composable
fun GenrePage(g: Genre) {
    val l = LocalLibrary.current
    val b = l.books
    Coloured(l.colours(g.pictures.firstOrNull())) {
        Sleeve(g.name, head = {
            Front(g.name, listOf(tracks(g.tracks.size), Words.many(g.artists.size.toUInt(), "artist"), l.total(g.tracks)), .476f) { Mosaic(l, null, g.pictures, 640, it, Icons.Genre) }
            Away(l.away(g.tracks))
            Heading("Top artists")
            Sideways(g.artists.take(24), { b.artists[it].id }) { i, m -> ArtistTile(l, b.artists[i], m) }
            Heading("Tracks")
        }) { songs(l, g.tracks) { it.artist } }
    }
}

private val ORDERS = listOf("In its own order", "By title", "By artist")

@Composable
fun PlaylistPage(p: Playlist) {
    val l = LocalLibrary.current
    val nav = LocalNav.current
    val b = l.books
    var by by rememberSaveable { mutableStateOf(ORDERS[0]) }
    val here = p.entries.mapNotNull { it.track }
    val order = remember(p, b, by) {
        val rank = when (by) {
            ORDERS[1] -> b.tracksByTitle
            ORDERS[2] -> b.tracksByArtist
            else -> null
        }?.items?.withIndex()?.associate { it.value to it.index }
        if (rank == null) p.entries.indices.toList() else p.entries.indices.sortedBy { p.entries[it].track?.let(rank::get) ?: Int.MAX_VALUE }
    }
    Coloured(l.colours(p.pictures.firstOrNull())) {
        Sleeve(p.title, signs = { Tap(Icons.More, "More") { nav.over = Over.OfPlaylist(p.id) } }, head = {
            Front(p.title, listOf(tracks(p.entries.size), if (here.isEmpty()) "" else l.total(here)), .476f) { Mosaic(l, p.cover, p.pictures, 640, it) }
            Away(l.away(here))
            if (p.entries.isEmpty()) Say("Nothing in it yet. Press ⋮ on a song, then “Add to playlist…”.", Modifier.padding(horizontal = Edge, vertical = 16.dp), colour = Soft)
            else Choice(ORDERS, by, Modifier.padding(start = Edge - 6.dp, top = 6.dp)) { by = it }
        }) {
            itemsIndexed(order, { _, at -> "$at ${p.entries[at].location}" }, { _, at -> if (p.entries[at].track == null) "gone" else "song" }) { _, at ->
                val e = p.entries[at]
                val t = e.track?.let { b.tracks[it] }
                if (t != null) SongRow(l, t, t.artist, Over.Song(t.id, p.id, at, e.location))
                else Row(Modifier.fillMaxWidth().height(56.dp).padding(horizontal = Edge), Arrangement.spacedBy(12.dp), Alignment.CenterVertically) {
                    Box(Modifier.width(44.dp), Alignment.Center) { Sign(Icons.Track, 18.dp, Faint) }
                    Say("Not in your library: ${e.location.substringAfterLast('/')}", style = type(13f), colour = Faint, lines = 2)
                }
            }
        }
    }
}

@Composable
fun LikedPage(liked: List<Long>) {
    val l = LocalLibrary.current
    val all = remember(l, liked) { liked.mapNotNull(l::track) }
    Coloured(l.colours(all.firstOrNull()?.picture)) {
        Sleeve("Liked songs", head = {
            Front("Liked songs", listOf(tracks(all.size), if (all.isEmpty()) "" else Words.total(all.sumOf { it.ms.toLong() })), .476f) { Hearts(it, 58.dp) }
            if (all.isEmpty()) Say("Press the heart of a song, here or on the computer, and it is in this list.", Modifier.padding(horizontal = Edge, vertical = 16.dp), colour = Soft)
            Spacer(Modifier.height(10.dp))
        }) { itemsIndexed(all, { _, t -> t.id }, { _, _ -> "song" }) { _, t -> SongRow(l, t) } }
    }
}
