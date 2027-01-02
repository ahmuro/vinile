package app.vinile

import app.vinile.ui.Reader
import com.google.zxing.BarcodeFormat
import com.google.zxing.qrcode.QRCodeWriter
import java.time.Instant
import java.time.ZoneId
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import uniffi.vinile_mobile.Copying
import uniffi.vinile_mobile.Last

class WordsTest {
    private val nothing = Last(0, 0u, 0u, 0u, 0u, null, null, 0u, 0u, 0u, 0u, false)

    @Test
    fun aSyncInWords() {
        assertEquals("Nothing new.", Words.what(nothing))
        assertEquals("12 new songs came; 31 plays, 2 likes and 1 playlist change went back.", Words.what(nothing.copy(copied = 12u, plays = 31u, likes = 2u, playlists = 1u)))
        assertEquals("1 new song came and 3 songs were deleted.", Words.what(nothing.copy(copied = 1u, removed = 3u)))
        assertEquals("1 like went back. 2 songs changed meanwhile, and will come with the next sync.", Words.what(nothing.copy(likes = 1u, later = 2u)))
        assertEquals(
            "Nothing was copied: that needs 33.6 GB, and 12.0 GB is free. Make room here, or choose less on the computer.",
            Words.what(nothing.copy(need = 33_600_000_000u, free = 12_000_000_000u)),
        )
        assertEquals(
            "Many songs are gone on the computer. It asks there what to do, and nothing changes here until then. 4 plays went back.",
            Words.what(nothing.copy(held = true, plays = 4u)),
        )
    }

    @Test
    fun numbers() {
        assertEquals("12.1 of 32.6 GB", Words.bytes(12_100_000_000u, 32_640_000_000u))
        assertEquals("410 MB of 2.0 GB", Words.bytes(409_200_000u, 2_000_000_000u))
        val c = Copying(1210u, 3271u, 1u, 4u, 3000u)
        assertEquals("1,210 of 3,271 songs", Words.songs(c))
        assertEquals(.25f, Words.part(c))
        assertEquals(1f, Words.part(Copying(0u, 0u, 0u, 0u, 0u)))
    }

    @Test
    fun lengths() {
        assertEquals(listOf("0:00", "0:52", "4:05", "59:59", "1:00:00", "1:02:03"), listOf(0u, 52_000u, 244_600u, 3_599_400u, 3_599_500u, 3_723_000u).map { Words.time(it) })
        val min = 60_000L
        assertEquals(listOf("1 min", "32 min", "1 h", "1 h 31 min", "9 h 59 min", "10 h", "40 h"), listOf(0L, 32 * min, 60 * min, 91 * min, 599 * min, 604 * min, 2_390 * min).map { Words.total(it) })
    }

    @Test
    fun whatWentWrong() {
        assertEquals("The sync was stopped.", Words.sentence("the sync was stopped"))
        assertEquals("It isn't there.", Words.sentence("It isn't there."))
    }

    @Test
    fun days() {
        val zone = ZoneId.of("Europe/Madrid")
        val now = Instant.parse("2027-01-02T08:00:00Z")
        fun at(t: String, h24: Boolean = true) = Words.time(Instant.parse(t).toEpochMilli(), h24, now, zone)
        assertEquals("Today 07:05", at("2027-01-02T06:05:00Z"))
        assertEquals("Yesterday 23:30", at("2027-01-01T22:30:00Z"))
        assertEquals("31 December 2026 14:00", at("2026-12-31T13:00:00Z"))
        assertEquals("Today 7:05 AM", at("2027-01-02T06:05:00Z", false))
    }

    /** A code as long as Vinile's, in a picture with lines longer than it is wide, as cameras give them. */
    @Test
    fun codesAreRead() {
        val code = "VINILE:" + "AEBAGBAFAYDQQCIKBMGA2DQPCAIREEYUCULBOGAZDINRYHI6D4QCCIRDEQSSMJZI".repeat(2).take(104)
        val squares = QRCodeWriter().encode(code, BarcodeFormat.QR_CODE, 400, 400)
        val (w, h, stride) = Triple(640, 480, 704)
        val light = ByteArray(stride * h) { 90 }
        for (y in 0 until 400) for (x in 0 until 400) light[(y + 40) * stride + x + 120] = if (squares[x, y]) 40 else -40
        val r = Reader()
        assertEquals(code, r.read(light, stride, w, h))
        assertNull(r.read(ByteArray(stride * h), stride, w, h))
        // Upside down, and only half of it in view.
        assertEquals(code, r.read(light.reversedArray(), stride, w, h))
        assertNull(r.read(light.copyOf(stride * h / 2), stride, w, h / 2))
    }
}
