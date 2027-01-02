package app.vinile.ui

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import app.vinile.Library
import app.vinile.Look
import app.vinile.Music
import app.vinile.Sync
import app.vinile.Words
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import uniffi.vinile_mobile.State

/** So far: pairing, the first copy, the library, and the computer's page. The player comes next. */
@Composable
fun Vinile(sync: Sync, music: Music) {
    val look by sync.look.collectAsStateWithLifecycle()
    val library by music.library.collectAsStateWithLifecycle()
    val looked by music.looked.collectAsStateWithLifecycle()
    val wall = look.wall
    val tint = colour(wall?.tint)
    val accent = colour(wall?.accent)
    CompositionLocalProvider(LocalColours provides if (tint != null && accent != null) Colours(tint, accent) else Plain) {
        VinileTheme {
            Box(Modifier.fillMaxSize().background(Ground)) {
                val state = look.state
                val broken = look.broken
                val l = library?.takeIf { it.books.tracks.isNotEmpty() }
                var opened by rememberSaveable { mutableStateOf(false) }
                when {
                    broken != null -> Broken(broken)
                    state == null || !looked -> {}
                    // (Unpaired, the library stays, and the computer's page has the way to pair again.)
                    l != null && (state.computer == null || state.last != null || opened) -> Frame(l, music, sync, look, state)
                    state.computer == null -> PairScreen(sync, look, state)
                    // Nothing went through yet: the way to the first one.
                    state.last == null -> FirstCopyScreen(sync, look, state, if (l != null) ({ opened = true }) else null)
                    else -> ComputerScreen(sync, look, state)
                }
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Frame(l: Library, music: Music, sync: Sync, look: Look, state: State) {
    val nav = rememberSaveable(saver = Nav.Saver) { Nav() }
    val liked by music.liked.collectAsStateWithLifecycle()
    val likes = remember(liked) { liked.toSet() }
    var said by remember { mutableStateOf("") }
    LaunchedEffect(Unit) {
        music.said.collectLatest {
            said = it
            delay(3_500)
            said = ""
        }
    }
    LaunchedEffect(l) { nav.keep(l) }
    val page = nav.here.lastOrNull()
    // (Its own page says it in full.)
    LaunchedEffect(look.trouble) { look.trouble?.let { if (page?.kind != Kind.Computer) music.say(Words.sentence(it)) } }
    var paired by remember { mutableStateOf(state.computer != null) }
    LaunchedEffect(state.computer) {
        if (state.computer == null && page?.kind == Kind.Computer) nav.back()
        if (state.computer == null && paired) music.say("Unpaired. Your library stays on this phone")
        paired = state.computer != null
    }
    BackHandler(page != null || nav.tab != Tab.Library) { nav.back() }

    CompositionLocalProvider(LocalNav provides nav, LocalLibrary provides l, LocalCopy provides music::copyAgain) {
        // While something is typed, the keyboard is where the bar was.
        val bar = !WindowInsets.isImeVisible
        Column(Modifier.fillMaxSize()) {
            Box(if (bar) Modifier.weight(1f).consumeWindowInsets(WindowInsets.navigationBars) else Modifier.weight(1f)) {
                val places = rememberSaveableStateHolder()
                val known = remember { HashSet<String>() }
                val open = nav.open
                LaunchedEffect(open) {
                    // A page that was closed begins at its top the next time.
                    (known - open).forEach { places.removeState(it); known.remove(it) }
                    known += open
                }
                AnimatedContent(
                    Place(nav.key, nav.tab, page), transitionSpec = { fadeIn(tween(140)) togetherWith fadeOut(tween(90)) }, contentKey = { it.key }, label = "page",
                ) { (key, tab, p) ->
                    places.SaveableStateProvider(key) { Box(Modifier.fillMaxSize().background(Ground)) { PageOf(tab, p, l, music, sync, look, state, liked, likes) } }
                }
                Said(said, Modifier.align(Alignment.BottomCenter))
            }
            if (bar) Tabs(nav)
        }
        Overs(music, sync, likes)
    }
}

/** What was done, or why it couldn't be, for a moment. */
@Composable
private fun Said(text: String, modifier: Modifier) = AnimatedVisibility(text.isNotEmpty(), modifier, fadeIn(), fadeOut()) {
    // (Still there while it goes.)
    var last by remember { mutableStateOf(text) }
    if (text.isNotEmpty()) last = text
    Say(
        last, Modifier.padding(horizontal = Edge, vertical = 14.dp).clip(RoundedCornerShape(8.dp)).background(Color(0xFF2C2C32))
            .padding(horizontal = 16.dp, vertical = 12.dp).semantics { liveRegion = LiveRegionMode.Polite }, Type.medium,
    )
}

private data class Place(val key: String, val tab: Tab, val page: Page?)

@Composable
private fun PageOf(tab: Tab, p: Page?, l: Library, music: Music, sync: Sync, look: Look, state: State, liked: List<Long>, likes: Set<Long>) {
    val nav = LocalNav.current
    when (p?.kind) {
        null -> if (tab == Tab.Search) SearchScreen() else LibraryScreen(liked, look.syncing) { nav.go(if (state.computer == null) Kind.Pair else Kind.Computer) }
        Kind.Album -> l.album(p.id)?.let { AlbumPage(it, likes, music) }
        Kind.Artist -> l.artist(p.id)?.let { ArtistPage(it) }
        Kind.Genre -> l.genre(p.id)?.let { GenrePage(it) }
        Kind.Playlist -> l.playlist(p.id)?.let { PlaylistPage(it) }
        Kind.Liked -> LikedPage(liked)
        // (Paired from there, it is the computer's page.)
        Kind.Pair -> if (state.computer == null) PairScreen(sync, look, state) { nav.back() } else ComputerScreen(sync, look, state) { nav.back() }
        Kind.Computer -> ComputerScreen(sync, look, state) { nav.back() }
    }
}

/** The bar at the bottom. */
@Composable
private fun Tabs(nav: Nav) = Row(Modifier.fillMaxWidth().background(Color(0xFF101012)).navigationBarsPadding().height(58.dp)) {
    for (t in Tab.entries) {
        val on = t == nav.tab
        Column(
            Modifier.weight(1f).fillMaxHeight().selectable(on, role = Role.Tab) { nav.choose(t) },
            Arrangement.spacedBy(5.dp, Alignment.CenterVertically), Alignment.CenterHorizontally,
        ) {
            Sign(t.icon(), 21.dp, if (on) White else Faint)
            Say(t.name, style = type(11f, 600), colour = if (on) White else Faint, lines = 1)
        }
    }
}

@Composable
private fun Broken(why: String) = Column(Modifier.fillMaxSize().safeDrawingPadding().padding(24.dp), Arrangement.Center) {
    Say("Vinile can't open its library", style = Type.title)
    Say(why, Modifier.padding(top = 10.dp), Type.large, Soft)
}

/** The way back from a page without a picture at its top. */
@Composable
fun BackSign(back: () -> Unit) = Box(Modifier.statusBarsPadding().padding(horizontal = 8.dp, vertical = 2.dp)) { Tap(Icons.Back, "Back", press = back) }

/** The screen stays on for a while: the user is on the way to the computer, and this phone has to be there for it. */
@Composable
fun StayOn(minutes: Int = 10) {
    val view = LocalView.current
    LaunchedEffect(Unit) {
        view.keepScreenOn = true
        delay(minutes * 60_000L)
        view.keepScreenOn = false
    }
    DisposableEffect(Unit) { onDispose { view.keepScreenOn = false } }
}
