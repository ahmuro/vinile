package app.vinile.waketest

import android.app.Activity
import android.app.AlarmManager
import android.app.PendingIntent
import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.os.Bundle
import android.os.PowerManager
import android.os.SystemClock
import android.widget.ScrollView
import android.widget.TextView
import java.io.File
import java.net.ConnectException
import java.net.InetSocketAddress
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import kotlin.concurrent.thread

private fun Context.log() = File(filesDir, "wakes.txt")

@Synchronized
private fun Context.say(line: String) =
    log().appendText(SimpleDateFormat("dd MMM HH:mm:ss", Locale.US).format(Date()) + "  $line\n")

private const val HOUR = 60 * 60 * 1000L

/**
 * Book the next wake-up, in about an hour. 10 s after a job starts, Xiaomi cancels every job the app
 * has booked, whether or not that one has finished. So the alarm books one again when none is left.
 */
private fun Context.bookJob(id: Int, after: Long = HOUR) = getSystemService(JobScheduler::class.java).schedule(
    JobInfo.Builder(id, ComponentName(this, WakeJob::class.java))
        .setMinimumLatency(after)
        .setRequiredNetworkType(JobInfo.NETWORK_TYPE_UNMETERED)
        .setPersisted(true)
        .build()
) == JobScheduler.RESULT_SUCCESS

/** The other way to wake up, to compare: an alarm that may go off in deep sleep. */
private fun Context.bookAlarm() = getSystemService(AlarmManager::class.java).setAndAllowWhileIdle(
    AlarmManager.ELAPSED_REALTIME_WAKEUP, SystemClock.elapsedRealtime() + HOUR,
    PendingIntent.getBroadcast(this, 0, Intent(this, WakeAlarm::class.java), PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
)

private fun Context.state(): String {
    val power = getSystemService(PowerManager::class.java)
    return "screen ${if (power.isInteractive) "on" else "off"}, deep sleep ${power.isDeviceIdleMode}"
}

class WakeAlarm : BroadcastReceiver() {
    override fun onReceive(c: Context, i: Intent) {
        c.bookAlarm()
        val booked = c.booked()
        c.say("alarm (${c.state()}), jobs booked $booked")
        if (booked.isEmpty()) c.say("  no job was booked, booked one ${c.bookJob(1)}")
    }
}

private fun Context.booked() = getSystemService(JobScheduler::class.java).allPendingJobs.map { it.id }

/** On Wi-Fi: note the time and see if the network answers. Job 1 ends within 10 s, job 2 tries to run for 30 s. */
class WakeJob : JobService() {
    @Volatile private var stopped = false

    override fun onStartJob(p: JobParameters): Boolean {
        stopped = false
        val next = 3 - p.jobId
        say("job ${p.jobId} (${state()}), next booked ${bookJob(next)}")
        thread {
            val from = SystemClock.elapsedRealtime()
            say("  ${router(p)}")
            for (s in if (p.jobId == 1) listOf(4, 7) else listOf(5, 9, 15, 20, 30)) {
                Thread.sleep(maxOf(0, from + s * 1000L - SystemClock.elapsedRealtime()))
                say("  $s s: ${if (stopped) "stopped, the process still runs" else "running"}")
            }
            if (!stopped) jobFinished(p, false)
            if (next !in booked()) say("  the next one was gone, booked again ${bookJob(next)}")
        }
        return true
    }

    /** The Wi-Fi router, and nothing beyond it: any answer, a refusal too, means the network works. */
    private fun router(p: JobParameters): String {
        val cm = getSystemService(ConnectivityManager::class.java)
        val net = p.network ?: cm.activeNetwork ?: return "no network"
        val wifi = cm.getNetworkCapabilities(net)?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) == true
        val gate = cm.getLinkProperties(net)?.routes?.firstOrNull { it.isDefaultRoute && it.gateway?.address?.size == 4 }?.gateway
            ?: return "Wi-Fi $wifi, no router known"
        var answer = "no answer"
        thread {
            answer = try {
                net.socketFactory.createSocket().use { it.connect(InetSocketAddress(gate, 80), 5000) }
                "answers"
            } catch (e: ConnectException) {
                if (e.message?.contains("ECONNREFUSED") == true) "answers" else "no answer (${e.message})"
            } catch (e: Exception) {
                "no answer ($e)"
            }
        }.join(6000)
        return "Wi-Fi $wifi, router $answer"
    }

    override fun onStopJob(p: JobParameters): Boolean {
        stopped = true
        val next = 3 - p.jobId
        val gone = next !in booked()
        say("  stopped by the phone, reason ${p.stopReason}" + if (gone) "; the next one was gone, booked again ${bookJob(next)}" else "")
        return false
    }
}

class MainActivity : Activity() {
    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        // Opening the app starts over, with one job and one alarm.
        getSystemService(JobScheduler::class.java).cancelAll()
        say("== opened: next job booked ${bookJob(1)}, and an alarm")
        bookAlarm()
        setContentView(ScrollView(this).apply {
            fitsSystemWindows = true
            addView(TextView(context).apply {
                setPadding(40, 40, 40, 40)
                text = "Vinile wake test\n\nYou can close this and use your phone as usual.\n\n" + log().readText()
            })
        })
    }
}
