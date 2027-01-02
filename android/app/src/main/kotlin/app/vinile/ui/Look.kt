package app.vinile.ui

import android.graphics.BitmapFactory
import android.util.LruCache
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.ExperimentalTextApi
import androidx.compose.ui.text.PlatformTextStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontVariation
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import app.vinile.R
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext

// Vinile's look: dark only, in the colours of the covers, set in Adwaita Sans as on the desktop.

val Ground = Color(0xFF0B0B0C)
val Panel = Color(0xFF151517)
val Sheet = Color(0xFF1B1B1F)
val Line = Color.White.copy(alpha = .075f)
val White = Color.White.copy(alpha = .95f)
val Soft = Color.White.copy(alpha = .66f)
val Faint = Color.White.copy(alpha = .5f)
val OnAccent = Color(0xFF101012)
val Danger = Color(0xFFFF8A80)

/** The colours of a cover: its ground, and what stands out on it. */
data class Colours(val tint: Color, val accent: Color)

/** The desktop's, for when there is no cover. */
val Plain = Colours(Color(0xFF2B3354), Color(0xFF9FB4FF))
val LocalColours = staticCompositionLocalOf { Plain }

fun colour(hex: String?): Color? =
    hex?.removePrefix("#")?.takeIf { it.length == 6 }?.toLongOrNull(16)?.let { Color(0xFF000000 or it) }

private val fonts = HashMap<Pair<Int, Int>, FontFamily>()

/** The font has cuts for every size, and any weight. */
@OptIn(ExperimentalTextApi::class)
private fun font(weight: Int, size: Int) = fonts.getOrPut(weight to size) {
    FontFamily(
        Font(
            R.font.adwaita_sans, FontWeight(weight),
            variationSettings = FontVariation.Settings(FontVariation.weight(weight), FontVariation.Setting("opsz", size.toFloat())),
        )
    )
}

fun type(size: Float, weight: Int = 400, line: Float = 1.35f, tight: Float = 0f) = TextStyle(
    fontFamily = font(weight, size.toInt().coerceIn(14, 32)), fontWeight = FontWeight(weight), fontSize = size.sp,
    lineHeight = (size * line).sp, letterSpacing = tight.em, platformStyle = PlatformTextStyle(includeFontPadding = false),
)

object Type {
    val title = type(28f, 800, 1.12f, -.02f)
    val body = type(14f)
    val large = type(15f)
    val medium = type(14f, 550)
    val small = type(13f)
    val button = type(14.5f, 650)
}

@Composable
fun Say(text: String, modifier: Modifier = Modifier, style: TextStyle = Type.body, colour: Color = White, align: TextAlign = TextAlign.Start, lines: Int = Int.MAX_VALUE) =
    Text(text, modifier, colour, style = style, textAlign = align, maxLines = lines, overflow = TextOverflow.Ellipsis)

@Composable
fun VinileTheme(content: @Composable () -> Unit) {
    val scheme = darkColorScheme(
        primary = LocalColours.current.accent, onPrimary = OnAccent, background = Ground, onBackground = White, surface = Ground, onSurface = White,
        surfaceContainerLow = Sheet, surfaceContainerHigh = Sheet, onSurfaceVariant = Soft,
    )
    MaterialTheme(scheme, content = content)
}

/** The cover's colour, from the top of a page. */
fun Modifier.glow(tint: Color, height: Dp) = drawBehind {
    val top = lerp(Ground, tint, .78f)
    drawRect(Brush.verticalGradient(listOf(top, Color.Transparent), 0f, height.toPx()), size = Size(size.width, height.toPx()))
}

@Composable
fun Button(text: String, modifier: Modifier = Modifier, main: Boolean = false, on: Boolean = true, height: Dp = 46.dp, press: () -> Unit) {
    val c = LocalColours.current
    // (One that can't be pressed now doesn't call for it either.)
    val strong = main && on
    Box(
        modifier.height(height).clip(RoundedCornerShape(6.dp)).background(if (strong) c.accent else Color.White.copy(alpha = .1f))
            .clickable(enabled = on, role = Role.Button, onClick = press).padding(horizontal = 14.dp),
        contentAlignment = Alignment.Center,
    ) { Say(text, style = Type.button, colour = if (strong) OnAccent else if (on) White else Soft, lines = 1) }
}

/** Rows that belong together, with a line between them. */
@Composable
fun Group(modifier: Modifier = Modifier, vararg rows: (@Composable ColumnScope.() -> Unit)?) {
    val shape = RoundedCornerShape(8.dp)
    Column(modifier.fillMaxWidth().clip(shape).background(Panel).border(1.dp, Line, shape)) {
        rows.filterNotNull().forEachIndexed { i, row ->
            if (i > 0) Box(Modifier.fillMaxWidth().height(1.dp).background(Line))
            Column(Modifier.fillMaxWidth()) { row() }
        }
    }
}

@Composable
fun Bar(part: Float, modifier: Modifier = Modifier) {
    val accent = LocalColours.current.accent
    Box(
        modifier.fillMaxWidth().height(5.dp).semantics { progressBarRangeInfo = ProgressBarRangeInfo(part, 0f..1f) }.drawBehind {
            val r = CornerRadius(size.height / 2)
            drawRoundRect(Color.White.copy(alpha = .14f), cornerRadius = r)
            if (part > 0) drawRoundRect(accent, size = Size((size.width * part).coerceAtLeast(size.height), size.height), cornerRadius = r)
        }
    )
}

@Composable
fun Ends(modifier: Modifier = Modifier, left: @Composable () -> Unit, right: @Composable () -> Unit) =
    Row(modifier.fillMaxWidth(), Arrangement.SpaceBetween, Alignment.CenterVertically) { left(); right() }

private val covers = object : LruCache<String, ImageBitmap>(48 shl 20) {
    override fun sizeOf(file: String, b: ImageBitmap) = b.width * b.height * 4
}

/** A picture from a file of ours. The place is kept while it is read. */
@Composable
fun Cover(file: String?, modifier: Modifier = Modifier, filter: ColorFilter? = null) {
    // (Of this file: with another one in its place, the last picture must not stay.)
    var picture by remember(file) { mutableStateOf(file?.let(covers::get)) }
    LaunchedEffect(file) {
        if (picture != null || file == null) return@LaunchedEffect
        // (In a first copy the lists come before their covers.)
        for (wait in listOf(0L, 1_000L, 2_000L, 4_000L, 8_000L, 16_000L, 30_000L)) {
            delay(wait)
            picture = withContext(Dispatchers.IO) { BitmapFactory.decodeFile(file)?.asImageBitmap()?.also { covers.put(file, it) } }
            if (picture != null) break
        }
    }
    Box(modifier.background(Panel)) {
        picture?.let { Image(it, null, Modifier.matchParentSize(), contentScale = ContentScale.Crop, colorFilter = filter) }
    }
}

/** A colour over a picture, from nothing at the top to all of it where the words are. */
fun Modifier.over(tint: Color) = drawBehind {
    drawRect(Brush.verticalGradient(0f to tint.copy(alpha = .35f), .25f to tint.copy(alpha = .45f), .95f to tint))
}
