package app.vinile.proof

import android.content.Context
import android.os.SystemClock
import android.util.Log
import java.io.File

/** One line to logcat and to the app's own file, which survives the process being closed. */
fun Context.say(line: String) {
    Log.i("VINILE", line)
    synchronized(Logs) {
        File(filesDir, "log.txt").appendText("${System.currentTimeMillis()} ${SystemClock.uptimeMillis()} $line\n")
    }
}

private object Logs
