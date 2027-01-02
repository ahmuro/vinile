package app.vinile

import android.util.Log
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.vinile_mobile.Books
import uniffi.vinile_mobile.Hits
import uniffi.vinile_mobile.Picture
import uniffi.vinile_mobile.Place
import uniffi.vinile_mobile.Shelf
import uniffi.vinile_mobile.Track

operator fun <T> List<T>.get(at: UInt): T = this[at.toInt()]

/**
 * The library as it is between two changes: the lists of [Books], which refer to each other by
 * place, and where each thing is by its id (which stays the same from one library to the next).
 */
class Library(private val shelf: Shelf, val books: Books) {
    private val tracks = places(books.tracks) { it.id }
    private val albums = places(books.albums) { it.id }
    private val artists = places(books.artists) { it.id }
    private val genres = places(books.genres) { it.id }
    private val playlists = places(books.playlists) { it.id }

    fun track(id: Long): Track? = tracks[id]?.let { books.tracks[it] }
    fun album(id: Long) = albums[id]?.let { books.albums[it] }
    fun artist(id: Long) = artists[id]?.let { books.artists[it] }
    fun genre(id: Long) = genres[id]?.let { books.genres[it] }
    fun playlist(id: Long) = playlists[id]?.let { books.playlists[it] }

    fun picture(at: UInt?): Picture? = at?.let { books.pictures[it] }

    /** The file of a cover: 104, 300 or 640 pixels wide. */
    fun file(at: UInt?, size: Int): String? = picture(at)?.key?.let { if (it.startsWith("/")) it else "${books.art}/$it-$size.jpg" }

    /** Is any of these songs on the phone? */
    fun here(tracks: List<UInt>) = tracks.any { books.tracks[it].place == Place.HERE }

    suspend fun search(query: String): Hits = withContext(Dispatchers.Default) { shelf.search(query) }

    private fun <T> places(all: List<T>, id: (T) -> Long): Map<Long, Int> =
        HashMap<Long, Int>(all.size * 2).apply { all.forEachIndexed { i, t -> put(id(t), i) } }
}

/** The library for the screens, and what the user does to it. It reaches the computer with the next sync. */
class Music(private val sync: Sync) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)

    private val _library = MutableStateFlow<Library?>(null)
    /** `null`: there is none yet. */
    val library: StateFlow<Library?> = _library.asStateFlow()

    private val _looked = MutableStateFlow(false)
    /** Until it is, no library means only that it isn't read yet. */
    val looked: StateFlow<Boolean> = _looked.asStateFlow()

    private val _liked = MutableStateFlow<List<Long>>(emptyList())
    /** The newest like first. */
    val liked: StateFlow<List<Long>> = _liked.asStateFlow()

    private val _said = MutableSharedFlow<String>(extraBufferCapacity = 8)
    /** Short news for the user: what was done, or why it couldn't be. */
    val said: SharedFlow<String> = _said.asSharedFlow()

    private var loading = false
    private var again = false

    init {
        sync.changed = ::load
    }

    private fun load() {
        if (loading) {
            again = true
            return
        }
        loading = true
        scope.launch {
            do {
                again = false
                read()
                _looked.value = true
            } while (again)
            loading = false
        }
    }

    private suspend fun read() {
        val started = System.nanoTime()
        val shelf = sync.ask { it.shelf() }.getOrNull() ?: return
        val new = withContext(Dispatchers.Default) { Library(shelf, shelf.books()) }
        _liked.value = new.books.liked
        _library.value = new
        Log.i(Sync.TAG, "library: ${new.books.tracks.size} tracks in ${(System.nanoTime() - started) / 1_000_000} ms")
    }

    /** `said`: when it went well. */
    private fun act(said: String?, what: suspend () -> Result<*>) {
        scope.launch {
            val r = what()
            load()
            (if (r.isSuccess) said else Words.sentence(r.exceptionOrNull()?.message ?: "that didn't work"))?.let { _said.tryEmit(it) }
        }
    }

    fun say(what: String) { _said.tryEmit(what) }

    /** One that something else deleted from this phone. */
    fun copyAgain(track: Long) {
        sync.copyAgain(listOf(track))
        say("Asking your computer for it")
    }

    fun like(track: Long, on: Boolean) {
        // (Shown at once; the library isn't read again for it.)
        _liked.value = (_liked.value - track).let { if (on) listOf(track) + it else it }
        scope.launch { sync.ask { it.like(track, on) }.onFailure { load() } }
    }

    fun addTo(playlist: Long, name: String, tracks: List<Long>) =
        act("Added to $name") { sync.ask { it.addToPlaylist(playlist, tracks) } }

    fun newPlaylist(name: String, tracks: List<Long>) =
        act(if (tracks.isEmpty()) "“$name” is ready" else "Added to $name") { sync.ask { it.createPlaylist(name, tracks) } }

    fun rename(playlist: Long, name: String) = act(null) { sync.ask { it.renamePlaylist(playlist, name) } }

    fun delete(playlist: Long, name: String) = act("“$name” is deleted") { sync.ask { it.deletePlaylist(playlist) } }

    fun removeFrom(playlist: Long, name: String, at: Int, location: String) =
        act("Removed from $name") { sync.ask { it.removeFromPlaylist(playlist, at.toUInt(), location) } }
}
