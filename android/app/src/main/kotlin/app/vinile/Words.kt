package app.vinile

import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlin.math.ceil
import uniffi.vinile_mobile.Copying
import uniffi.vinile_mobile.Last

/** What the screens say, where it depends on numbers. */
object Words {
    /** 3,271 */
    fun n(n: Number): String = String.format(Locale.ENGLISH, "%,d", n.toLong())

    fun n(n: UInt) = n(n.toLong())

    /** 32.6 GB, 410 MB: as on the computer. */
    fun bytes(n: ULong): String {
        val b = n.toDouble()
        return if (b >= 999.5e6) String.format(Locale.ENGLISH, "%.1f GB", b / 1e9) else "${ceil(b / 1e6).toLong()} MB"
    }

    /** 12.1 of 32.6 GB */
    fun bytes(n: ULong, of: ULong): String {
        val (a, b) = bytes(n) to bytes(of)
        return if (a.substringAfter(' ') == b.substringAfter(' ')) "${a.substringBefore(' ')} of $b" else "$a of $b"
    }

    fun songs(c: Copying) = "${n(c.songs)} of ${n(c.ofSongs)} songs"

    /** How much of it is here, from 0 to 1. */
    fun part(c: Copying): Float = if (c.ofBytes == 0uL) 1f else (c.bytes.toDouble() / c.ofBytes.toDouble()).toFloat().coerceIn(0f, 1f)

    /** 1 song, 12 songs */
    fun many(n: UInt, one: String, more: String = one + "s") = if (n == 1u) "1 $one" else "${n(n)} $more"

    fun list(parts: List<String>) = if (parts.size < 2) parts.joinToString("") else parts.dropLast(1).joinToString(", ") + " and " + parts.last()

    /** 4:05, 1:02:03 */
    fun time(ms: UInt): String {
        val s = (ms.toLong() + 500) / 1000
        return if (s < 3600) String.format(Locale.ENGLISH, "%d:%02d", s / 60, s % 60) else String.format(Locale.ENGLISH, "%d:%02d:%02d", s / 3600, s / 60 % 60, s % 60)
    }

    /** 32 min, 1 h 20 min, 40 h */
    fun total(ms: Long): String {
        val min = (ms + 30_000) / 60_000
        return when {
            min < 60 -> "${min.coerceAtLeast(1)} min"
            min < 600 && min % 60 > 0 -> "${min / 60} h ${min % 60} min"
            else -> "${n((min + 30) / 60)} h"
        }
    }

    /** What went wrong, which comes from the sync as part of a sentence, as one of its own. */
    fun sentence(s: String) = s.replaceFirstChar(Char::uppercase).let { if (it.endsWith('.')) it else "$it." }

    /** Today 11:20, Yesterday 11:20, 3 January 11:20 */
    fun time(at: Long, clock24: Boolean, now: Instant = Instant.now(), zone: ZoneId = ZoneId.systemDefault()): String {
        val t = Instant.ofEpochMilli(at).atZone(zone)
        val today = LocalDate.ofInstant(now, zone)
        val day = when (t.toLocalDate()) {
            today -> "Today"
            today.minusDays(1) -> "Yesterday"
            else -> t.format(DateTimeFormatter.ofPattern(if (t.year == today.year) "d MMMM" else "d MMMM yyyy", Locale.ENGLISH))
        }
        return day + " " + t.format(DateTimeFormatter.ofPattern(if (clock24) "HH:mm" else "h:mm a", Locale.ENGLISH))
    }

    /** What a sync did: "12 new songs came; 31 plays, 2 likes and 1 playlist change went back." */
    fun what(l: Last): String {
        val out = mutableListOf<String>()
        val need = l.need
        if (l.held) {
            out += "Many songs are gone on the computer. It asks there what to do, and nothing changes here until then."
        } else if (need != null) {
            out += "Nothing was copied: that needs ${bytes(need)}, and ${bytes(l.free ?: 0uL)} is free. Make room here, or choose less on the computer."
        }
        val came = listOfNotNull(
            if (l.copied > 0u) many(l.copied, "new song") + " came" else null,
            if (l.removed > 0u) many(l.removed, "song") + if (l.removed == 1u) " was deleted" else " were deleted" else null,
        )
        val parts = listOfNotNull(
            if (l.plays > 0u) many(l.plays, "play") else null,
            if (l.likes > 0u) many(l.likes, "like") else null,
            if (l.playlists > 0u) many(l.playlists, "playlist change") else null,
            if (l.others > 0u) many(l.others, "other change") else null,
        )
        val went = if (parts.isEmpty()) null else list(parts) + " went back"
        val both = listOfNotNull(list(came).ifEmpty { null }, went)
        if (both.isNotEmpty()) out += both.joinToString("; ") + "."
        if (l.later > 0u) out += many(l.later, "song") + " changed meanwhile, and will come with the next sync."
        if (l.failed > 0u) out += many(l.failed, "song") + " couldn't be stored here."
        return if (out.isEmpty()) "Nothing new." else out.joinToString(" ")
    }
}
