package app.vinile

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.wifi.WifiManager
import android.os.PowerManager
import android.util.Log
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch

/** Keeps the phone and its Wi-Fi awake while songs are copied, also with the screen off. */
class CopyService : Service() {
    private val scope = CoroutineScope(Dispatchers.Main.immediate + Job())
    private var wake: PowerManager.WakeLock? = null
    private var wifi: WifiManager.WifiLock? = null
    private val sync get() = (application as VinileApp).sync

    override fun onBind(i: Intent?) = null

    override fun onStartCommand(i: Intent?, flags: Int, id: Int): Int {
        try {
            startForeground(1, notification(sync.look.value), ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
        } catch (e: IllegalStateException) {
            // The 6 hours Android gives a day are over.
            Log.w(Sync.TAG, e)
            stopSelf()
            return START_NOT_STICKY
        }
        if (wake != null) return START_NOT_STICKY
        wake = getSystemService(PowerManager::class.java).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "vinile:copy").apply { acquire(LONGEST) }
        @Suppress("DEPRECATION") // (The newer mode only works with the screen on.)
        wifi = getSystemService(WifiManager::class.java).createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "vinile:copy").apply { acquire() }
        sync.awake(true)
        val notes = getSystemService(NotificationManager::class.java)
        scope.launch {
            sync.look.collect {
                notes.notify(1, notification(it))
                delay(1_000)
            }
        }
        // Over, and no other try to come. (It can begin again right away.)
        scope.launch {
            sync.look.collectLatest {
                if (!it.syncing && !it.again) {
                    delay(2_000)
                    stopSelf()
                }
            }
        }
        return START_NOT_STICKY
    }

    private fun notification(l: Look): Notification {
        val c = l.copying?.takeIf { it.new > 0u }
        val text = when {
            c != null -> Words.songs(c)
            l.again -> "Waiting for the computer"
            else -> "Syncing with ${l.state?.computer ?: "the computer"}"
        }
        val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        return Notification.Builder(this, CHANNEL).setSmallIcon(R.drawable.ic_vinile)
            .setContentTitle(if (c != null) "Copying your music" else "Vinile").setContentText(text)
            .apply { if (c != null) setProgress(1000, (Words.part(c) * 1000).toInt(), false) }
            .setContentIntent(open).setOnlyAlertOnce(true).setOngoing(true).build()
    }

    override fun onTimeout(id: Int, type: Int) {
        // Android's limit: 6 hours a day in the background. It goes on when Vinile is opened.
        Log.w(Sync.TAG, "Android says the time for copies is over")
        stopSelf()
    }

    override fun onDestroy() {
        scope.cancel()
        wake?.runCatching { release() }
        wifi?.runCatching { release() }
        sync.awake(false)
        super.onDestroy()
    }

    companion object {
        private const val CHANNEL = "copies"
        /** In case something goes wrong with the end of it. */
        private const val LONGEST = 6 * 60 * 60_000L

        fun start(c: Context) {
            c.getSystemService(NotificationManager::class.java)
                .createNotificationChannel(NotificationChannel(CHANNEL, "Copies", NotificationManager.IMPORTANCE_LOW))
            // (Refused if Vinile isn't on the screen any more: the copy then goes on as long as it may.)
            runCatching { c.startForegroundService(Intent(c, CopyService::class.java)) }.onFailure { Log.w(Sync.TAG, it) }
        }
    }
}
