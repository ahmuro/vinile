package app.vinile.proof

import android.app.Activity
import android.content.ComponentName
import android.content.Intent
import android.os.Bundle
import android.os.Environment
import android.provider.MediaStore
import android.view.ViewGroup
import android.widget.ArrayAdapter
import android.widget.Button
import android.widget.LinearLayout
import android.widget.ListView
import android.widget.TextView
import androidx.media3.common.MediaItem
import androidx.media3.session.MediaController
import androidx.media3.session.SessionToken
import com.google.common.util.concurrent.ListenableFuture
import java.io.File
import kotlin.concurrent.thread
import uniffi.vinile_mobile.Track
import uniffi.vinile_mobile.probeChanging
import uniffi.vinile_mobile.probeCleanup
import uniffi.vinile_mobile.probeReading
import uniffi.vinile_mobile.probeWriting
import uniffi.vinile_mobile.timings
import uniffi.vinile_mobile.tracks

/** A plain list of the library, and the tests, which `adb shell am start … --es cmd <test>` runs. */
class MainActivity : Activity() {
    private lateinit var status: TextView
    private lateinit var list: ListView
    private var shown: List<Track> = emptyList()
    private var controller: ListenableFuture<MediaController>? = null

    private val music get() = File(Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_MUSIC), "Vinile-test")
    private val db get() = File(filesDir, "library.db")

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        status = TextView(this).apply { setPadding(32, 32, 32, 16) }
        list = ListView(this)
        val here = Button(this).apply {
            text = "Only songs on this phone"
            setOnClickListener { show(shown.filter { File(music, it.rel).isFile }) }
        }
        setContentView(LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            fitsSystemWindows = true
            addView(status)
            addView(here)
            addView(list, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f))
        })
        list.setOnItemClickListener { _, _, at, _ -> play(shown.drop(at).map { it.rel }, 0, 1f) }
        if (db.isFile) thread {
            val t = System.nanoTime()
            val all = tracks(db.path)
            val ms = (System.nanoTime() - t) / 1e6
            say("list: ${all.size} tracks in Kotlin after %.0f ms".format(ms))
            runOnUiThread { show(all); status.append(" · %.0f ms".format(ms)) }
        }
        run(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        run(intent)
    }

    private fun show(t: List<Track>) {
        shown = t
        status.text = "${t.size} tracks"
        list.adapter = object : ArrayAdapter<Track>(this, android.R.layout.simple_list_item_2, android.R.id.text1, t) {
            override fun getView(at: Int, old: android.view.View?, parent: ViewGroup) =
                super.getView(at, old, parent).apply {
                    findViewById<TextView>(android.R.id.text1).text = t[at].title
                    findViewById<TextView>(android.R.id.text2).text = "${t[at].artist} · ${t[at].album} · ${t[at].codec}"
                }
        }
    }

    private fun play(names: List<String>, fromEndMs: Long, volume: Float) {
        val f = controller ?: MediaController.Builder(this, SessionToken(this, ComponentName(this, PlaybackService::class.java)))
            .buildAsync().also { controller = it }
        f.addListener({
            val c = f.get()
            c.setMediaItems(names.map { MediaItem.Builder().setMediaId(File(music, it).path).build() })
            c.volume = volume
            c.prepare()
            if (fromEndMs > 0) {
                val ms = shown.find { it.rel == names[0] }?.durationMs ?: tracks(db.path).first { it.rel == names[0] }.durationMs
                c.seekTo(0, ms - fromEndMs)
            }
            c.play()
        }, mainExecutor)
    }

    private fun run(i: Intent) {
        val dir = music.path
        val mp3 by lazy { resources.openRawResource(R.raw.probe).readBytes() }
        fun report(name: String, lines: () -> List<String>) = thread {
            say("== $name")
            try { lines().forEach { say(it) } } catch (e: Throwable) { say("failed: $e") }
            say("== end $name")
        }
        when (i.getStringExtra("cmd")) {
            "ask" -> requestPermissions(
                arrayOf("android.permission.READ_MEDIA_AUDIO"), 1
            )
            "timings" -> report("timings") { timings(db.path, 9u).map { "%9.2f ms  %s".format(it.ms, it.what) } }
            "write" -> report("write") { probeWriting(dir, mp3) + rows() }
            "read" -> report("read") { probeReading(dir) + rows() }
            "change" -> report("change") { probeChanging(dir, mp3) + rows() }
            "cleanup" -> report("cleanup") { probeCleanup(dir) }
            "copy" -> startForegroundService(
                Intent(this, CopyService::class.java).putExtra("token", i.getStringExtra("token")).putExtra("dir", dir)
            )
            "stopcopy" -> stopService(Intent(this, CopyService::class.java))
            "play" -> play(
                i.getStringExtra("names")!!.split("|"), i.getIntExtra("fromend", 0).toLong(), i.getFloatExtra("volume", 1f)
            )
            "stopplay" -> stopService(Intent(this, PlaybackService::class.java))
        }
    }

    /** What Android's own media list says about our folder. */
    private fun rows(): List<String> {
        val out = mutableListOf("may read audio: ${checkSelfPermission("android.permission.READ_MEDIA_AUDIO") == 0}, " +
            "all files: ${Environment.isExternalStorageManager()}")
        val files = MediaStore.Files.getContentUri(MediaStore.VOLUME_EXTERNAL)
        contentResolver.query(
            files, arrayOf("_display_name", "owner_package_name", "media_type", "mime_type"),
            "relative_path LIKE 'Music/Vinile-test/%' AND _display_name LIKE '%vinile-probe%'", null, "_display_name"
        )?.use { c ->
            out += "media list: ${c.count} rows"
            while (c.moveToNext()) out += "  ${c.getString(0)} · owner ${c.getString(1)} · type ${c.getInt(2)} · ${c.getString(3)}"
        }
        return out
    }

    override fun onDestroy() {
        controller?.let { MediaController.releaseFuture(it) }
        super.onDestroy()
    }
}
