package app.vinile

import android.content.Context
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.os.Build
import android.os.Environment
import android.provider.Settings
import android.util.Log
import java.io.File
import java.net.Inet4Address
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.vinile_mobile.Copying
import uniffi.vinile_mobile.Core
import uniffi.vinile_mobile.News
import uniffi.vinile_mobile.Song
import uniffi.vinile_mobile.State
import uniffi.vinile_mobile.Wall
import uniffi.vinile_mobile.Watcher

/** What the screens show of it. */
data class Look(
    /** `null`: not read yet. */
    val state: State? = null,
    /** The library here can't be opened, and why. */
    val broken: String? = null,
    /** Is there a network the computer can be on? `null`: not known yet. */
    val network: Boolean? = null,
    val syncing: Boolean = false,
    val copying: Copying? = null,
    /** How far the songs came in a sync that ended early, until one goes through. */
    val reached: Copying? = null,
    /** The button was pressed, and the computer hasn't come yet. */
    val asking: Boolean = false,
    /** The connection broke off, and it is being tried again. */
    val again: Boolean = false,
    /** Why the last try didn't work (until the next one). */
    val trouble: String? = null,
    val wall: Wall? = null,
)

/**
 * Keeps this phone in step with its computer: there for it while Vinile is on the screen or copies
 * something, on the address the Wi-Fi gives it. The work itself is the Rust side's ([Core]).
 *
 * Everything here runs on the main thread, except the calls into Rust: those take their turn on
 * [rust], because some wait for the storage.
 */
class Sync(private val app: Context) : Watcher {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    @OptIn(ExperimentalCoroutinesApi::class)
    private val rust = Dispatchers.IO.limitedParallelism(1)
    private var core: Core? = null
    private val announcer = Announcer(app)

    /** Told when the library here is another one, or more of its songs came. */
    var changed: () -> Unit = {}

    private val _look = MutableStateFlow(Look())
    val look: StateFlow<Look> = _look.asStateFlow()

    /** Vinile is on the screen. */
    private var visible = false
    /** The service that keeps the phone awake for a copy is there. */
    private var awake = false
    /** The addresses there are, by the network they belong to. */
    private val addresses = LinkedHashMap<Network, String>()
    /** Where it listens, or tries to. */
    private var at: String? = null

    private var closing: Job? = null
    private var following: Job? = null
    private var trying: Job? = null
    /** Songs that were here when the sync began. */
    private var before = 0u

    init {
        scope.launch {
            val music = File(Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_MUSIC), BuildConfig.FOLDER)
            try {
                core = withContext(rust) { Core.open(app.filesDir.path, music.path, name(), this@Sync) }
                refresh()
                changed()
                door()
            } catch (e: Exception) {
                Log.e(TAG, "the library can't be opened", e)
                _look.update { it.copy(broken = e.message ?: e.toString()) }
            }
        }
        watchNetworks()
    }

    /** What the computer calls this phone. */
    private fun name(): String =
        Settings.Global.getString(app.contentResolver, Settings.Global.DEVICE_NAME)?.takeIf { it.isNotBlank() } ?: Build.MODEL

    // ------------------------------------------------------------------ being there

    fun shown(on: Boolean) {
        visible = on
        closing?.cancel()
        if (on) {
            door()
            refreshSoon()
        } else {
            if (_look.value.syncing) keepAwake()
            // (Not at once: a look at another app isn't leaving.)
            closing = scope.launch { delay(3_000); door() }
        }
    }

    private fun watchNetworks() {
        val what = NetworkRequest.Builder()
            .addTransportType(NetworkCapabilities.TRANSPORT_WIFI).addTransportType(NetworkCapabilities.TRANSPORT_ETHERNET).build()
        val cm = app.getSystemService(ConnectivityManager::class.java)
        cm.registerNetworkCallback(what, object : ConnectivityManager.NetworkCallback() {
            override fun onLinkPropertiesChanged(n: Network, p: LinkProperties) {
                scope.launch {
                    val a = address(p)
                    if (a == null) addresses.remove(n) else addresses[n] = a
                    door()
                }
            }

            override fun onLost(n: Network) {
                scope.launch { addresses.remove(n); door() }
            }
        })
        // (Without any, nobody calls.)
        scope.launch { delay(1_500); _look.update { it.copy(network = addresses.isNotEmpty()) } }
    }

    private fun address(p: LinkProperties): String? {
        val all = p.linkAddresses.map { it.address }.filter { !it.isLoopbackAddress && !it.isLinkLocalAddress }
        return (all.firstOrNull { it is Inet4Address } ?: all.firstOrNull())?.hostAddress?.substringBefore('%')
    }

    /** Listen where it should, or stop. */
    private fun door() {
        val core = core ?: return
        if (addresses.isNotEmpty() || _look.value.network != null) _look.update { it.copy(network = addresses.isNotEmpty()) }
        val want = if (visible || awake) addresses.values.firstOrNull() else null
        if (want == at) return
        at = want
        scope.launch {
            val error = withContext(rust) {
                runCatching { if (want == null) core.stopListening() else core.listen(want) }.exceptionOrNull()
            }
            announce()
            refresh()
            if (error != null) {
                // (An address can take a moment to be usable.)
                Log.w(TAG, "can't listen at $want: $error")
                delay(2_000)
                if (at == want) { at = null; door() }
            }
        }
    }

    private suspend fun announce() {
        val core = core ?: return
        announcer.say(withContext(rust) { core.announcement() })
    }

    // ------------------------------------------------------------------ what happens

    /** (On a thread of the Rust side.) */
    override fun heard(news: News) {
        scope.launch { happened(news) }
    }

    private suspend fun happened(news: News) {
        if (news != News.Announce) Log.i(TAG, news.javaClass.simpleName)
        when (news) {
            News.Announce -> announce()
            is News.Paired -> { _look.update { it.copy(trouble = null, reached = null) }; refresh() }
            News.Unpaired -> { calm(); _look.update { it.copy(reached = null) }; refresh() }
            News.SyncStarted -> {
                trying?.cancel()
                before = _look.value.state?.songs ?: 0u
                _look.update { it.copy(syncing = true, asking = false, again = false, trouble = null, copying = null) }
                follow()
            }
            News.Synced -> { ended(); calm(); changed(); refresh(); readWall(); _look.update { it.copy(reached = null) } }
            is News.Broke -> {
                ended()
                changed()
                refresh()
                // Every song that arrives is a reason to go on trying.
                val further = (_look.value.state?.songs ?: 0u) > before
                if (news.lost) tryAgain(afresh = further) else { calm(); _look.update { it.copy(trouble = news.why) } }
            }
        }
    }

    private fun ended() {
        following?.cancel()
        _look.update { it.copy(syncing = false, copying = null) }
    }

    /** Nothing is being waited for. */
    private fun calm() {
        trying?.cancel()
        tries = 0
        _look.update { it.copy(asking = false, again = false, trouble = null) }
    }

    /** How a sync goes, while it does. */
    private fun follow() {
        following?.cancel()
        following = scope.launch {
            var turn = 0
            var begun = false
            while (isActive) {
                val core = core ?: return@launch
                val now = withContext(rust) { core.copying() }
                val songs = now?.takeIf { it.new > 0u }
                _look.update { it.copy(copying = now, reached = songs ?: it.reached) }
                if (songs != null) keepAwake()
                // (The pictures come first, in the first seconds.)
                val wall = _look.value.wall
                // The library is there once songs come: for its button, and then now and then for the lists that are open.
                if (songs != null && visible && (!begun || turn % 20 == 0)) {
                    // (From another computer, it isn't the library whose covers were shown until now.)
                    if (!begun) readWall()
                    begun = true
                    changed()
                }
                if (turn++ % 6 == 0 && visible && (wall == null || wall.covers.size < WALL)) readWall()
                delay(250)
            }
        }
    }

    private var tries = 0

    private fun tryAgain(afresh: Boolean) {
        if (afresh) tries = 0
        val wait = AGAIN.getOrNull(tries++)
        if (wait == null) {
            calm()
            _look.update { it.copy(trouble = "The connection broke off. What was copied stays, and the next sync goes on from there.") }
            return
        }
        _look.update { it.copy(again = true) }
        trying?.cancel()
        trying = scope.launch {
            delay(wait)
            ask(false)
            // No answer in this time counts as one more that didn't work.
            delay(ANSWER)
            tryAgain(afresh = false)
        }
    }

    // ------------------------------------------------------------------ what the user does

    private suspend fun ask(byHand: Boolean) {
        val core = core ?: return
        withContext(rust) { core.wantSync(byHand) }
    }

    fun syncNow() {
        if (_look.value.syncing || _look.value.asking) return
        calm()
        if (at == null) {
            _look.update { it.copy(trouble = "This phone isn't on a Wi-Fi network.") }
            return
        }
        _look.update { it.copy(asking = true) }
        trying = scope.launch {
            ask(true)
            delay(ANSWER)
            val who = _look.value.state?.computer ?: "The computer"
            _look.update { it.copy(asking = false, trouble = "No answer from $who. Vinile has to be open there, on the same network as this phone.") }
        }
    }

    /** A code was read. `true`: it is one of Vinile's, and now the computer's turn. */
    suspend fun pair(code: String): Boolean {
        val core = core ?: return false
        val error = withContext(rust) { runCatching { core.pair(code) }.exceptionOrNull() }
        _look.update { it.copy(trouble = error?.message) }
        refresh()
        return error == null
    }

    fun stopPairing() = with { it.stopPairing() }

    fun unpair() = with { it.unpair() }

    /** Songs something else deleted: copy them again, now. `null`: all of them. */
    fun copyAgain(songs: List<Long>? = null) {
        scope.launch {
            val core = core ?: return@launch
            withContext(rust) { runCatching { core.copyAgain(songs) } }
            refresh()
            syncNow()
        }
    }

    suspend fun missing(): List<Song> {
        val core = core ?: return emptyList()
        return withContext(rust) { runCatching { core.missing() }.getOrDefault(emptyList()) }
    }

    /** Ask the Rust side for something, in turn with everything else. */
    suspend fun <T> ask(what: (Core) -> T): Result<T> {
        val core = core ?: return Result.failure(IllegalStateException("the library isn't open"))
        return withContext(rust) { runCatching { what(core) } }.onFailure { Log.w(TAG, it) }
    }

    private fun with(what: (Core) -> Unit) {
        scope.launch {
            val core = core ?: return@launch
            withContext(rust) { runCatching { what(core) }.onFailure { Log.w(TAG, it) } }
            refresh()
        }
    }

    // ------------------------------------------------------------------ what there is

    private suspend fun refresh() {
        val core = core ?: return
        val s = withContext(rust) { runCatching { core.state() } }
        s.onSuccess { new -> _look.update { it.copy(state = new) } }.onFailure { Log.w(TAG, it) }
        if (visible && _look.value.wall == null) readWall()
    }

    fun refreshSoon() {
        scope.launch { refresh() }
    }

    private suspend fun readWall() {
        val core = core ?: return
        val w = withContext(rust) { runCatching { core.wall(WALL.toUInt()) }.getOrNull() } ?: return
        if (w.covers.isNotEmpty()) _look.update { it.copy(wall = w) }
    }

    // ------------------------------------------------------------------ staying awake

    private fun keepAwake() {
        if (!awake) CopyService.start(app)
    }

    /** From the service. */
    fun awake(on: Boolean) {
        awake = on
        door()
    }

    companion object {
        const val TAG = "Vinile"
        /** Covers on the wall. */
        const val WALL = 28
        /** After a connection broke off. */
        private val AGAIN = listOf(5_000L, 30_000L, 120_000L)
        /** The computer comes within seconds, or not at all. */
        private const val ANSWER = 20_000L
    }
}
