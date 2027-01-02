package app.vinile.ui

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.vector.ImageVector
import app.vinile.Library

/** What the bar at the bottom leads to. Each keeps the pages that were opened from it. */
enum class Tab(val icon: () -> ImageVector) {
    Search({ Icons.Search }),
    Library({ Icons.Library }),
}

enum class Kind { Album, Artist, Genre, Playlist, Liked, Computer, Pair }

/** `id`: as in the library, so a page outlives a sync. */
data class Page(val kind: Kind, val id: Long = 0)

/** What comes up over a page. */
sealed interface Over {
    /** `at`, `location`: where it is in the playlist it was pressed in. */
    data class Song(val track: Long, val playlist: Long? = null, val at: Int = 0, val location: String = "") : Over
    data class AddTo(val tracks: List<Long>) : Over
    data class Info(val track: Long) : Over
    data class OfAlbum(val album: Long) : Over
    data class OfPlaylist(val playlist: Long) : Over
    data class NewPlaylist(val tracks: List<Long>) : Over
    data class Rename(val playlist: Long) : Over
    data class Delete(val playlist: Long) : Over
}

/** Where the user is. */
class Nav(tab: Tab = Tab.Library, open: List<Pair<Tab, Page>> = emptyList()) {
    private val pages = Tab.entries.associateWith { t -> mutableStateListOf<Page>().apply { addAll(open.filter { it.first == t }.map { it.second }) } }

    var tab by mutableStateOf(tab)
        private set
    var over by mutableStateOf<Over?>(null)

    val here: List<Page> get() = pages.getValue(tab)

    /** A name for the page in view, and for every open one: the same page twice, one in the other, has two. */
    val key: String get() = key(tab, here.size)
    val open: Set<String> get() = Tab.entries.flatMap { t -> (0..pages.getValue(t).size).map { key(t, it) } }.toSet()

    private fun key(t: Tab, depth: Int) = t.name + pages.getValue(t).getOrNull(depth - 1)?.let { " $depth ${it.kind} ${it.id}" }.orEmpty()

    fun go(kind: Kind, id: Long = 0) {
        over = null
        val p = Page(kind, id)
        if (here.lastOrNull() != p) pages.getValue(tab).add(p)
    }

    fun back() {
        val l = pages.getValue(tab)
        if (l.isNotEmpty()) l.removeAt(l.lastIndex) else tab = Tab.Library
    }

    /** Pressed again: back to where it begins. */
    fun choose(t: Tab) {
        if (t == tab) pages.getValue(t).clear() else tab = t
    }

    /** What isn't in the library any more can't stay open. */
    fun keep(l: Library) {
        for (p in pages.values) p.removeAll {
            when (it.kind) {
                Kind.Album -> l.album(it.id) == null
                Kind.Artist -> l.artist(it.id) == null
                Kind.Genre -> l.genre(it.id) == null
                Kind.Playlist -> l.playlist(it.id) == null
                Kind.Liked, Kind.Computer, Kind.Pair -> false
            }
        }
    }

    companion object {
        val Saver = listSaver<Nav, String>(
            save = { n -> listOf(n.tab.name) + n.pages.flatMap { (t, l) -> l.map { "${t.name} ${it.kind.name} ${it.id}" } } },
            restore = { s -> Nav(Tab.valueOf(s[0]), s.drop(1).map { it.split(' ') }.map { (t, k, id) -> Tab.valueOf(t) to Page(Kind.valueOf(k), id.toLong()) }) },
        )
    }
}

val LocalNav = staticCompositionLocalOf<Nav> { error("no way to go") }
/** Has a song copied again that something else deleted. */
val LocalCopy = staticCompositionLocalOf<(Long) -> Unit> { {} }
val LocalLibrary = staticCompositionLocalOf<Library> { error("no library") }
