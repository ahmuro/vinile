package app.vinile.proof

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.net.wifi.WifiManager
import android.os.PowerManager
import kotlin.concurrent.thread
import uniffi.vinile_mobile.Receiver

/** Receives files from the computer, in the foreground, with the screen on or off. */
class CopyService : Service() {
    private var receiver: Receiver? = null
    private var wake: PowerManager.WakeLock? = null
    private var wifi: WifiManager.WifiLock? = null
    private val nsd by lazy { getSystemService(NsdManager::class.java) }
    private val announced = object : NsdManager.RegistrationListener {
        override fun onServiceRegistered(i: NsdServiceInfo) = say("copy: announced as ${i.serviceName}")
        override fun onRegistrationFailed(i: NsdServiceInfo, e: Int) = say("copy: not announced, error $e")
        override fun onServiceUnregistered(i: NsdServiceInfo) {}
        override fun onUnregistrationFailed(i: NsdServiceInfo, e: Int) {}
    }

    override fun onBind(i: Intent?) = null

    private fun notification(text: String): Notification = Notification.Builder(this, "copy")
        .setSmallIcon(android.R.drawable.stat_sys_download).setContentTitle("Copying music").setContentText(text)
        .setOnlyAlertOnce(true).build()

    override fun onStartCommand(i: Intent?, flags: Int, id: Int): Int {
        val nm = getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(NotificationChannel("copy", "Copies", NotificationManager.IMPORTANCE_LOW))
        startForeground(1, notification("Waiting for the computer"), ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
        if (receiver != null || i == null) return START_NOT_STICKY
        val power = getSystemService(PowerManager::class.java)
        wake = power.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "vinile:copy").apply { acquire() }
        wifi = getSystemService(WifiManager::class.java)
            .createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "vinile:copy").apply { acquire() }
        val r = Receiver.start(i.getStringExtra("dir")!!, 48484u, i.getStringExtra("token")!!)
        receiver = r
        say("copy: listening on port ${r.port()}")
        nsd.registerService(NsdServiceInfo().apply {
            serviceName = "Vinile proof"
            serviceType = "_vinile._tcp"
            port = r.port().toInt()
        }, NsdManager.PROTOCOL_DNS_SD, announced)
        thread {
            while (receiver === r) {
                val p = r.progress()
                say("copy: ${p.bytes / 1000000u} MB, ${p.files} files, ${p.refused} refused, ${p.connections} connections, " +
                    "longest wait ${p.longestWaitMs} ms, storing ${p.storingMs} ms, screen ${power.isInteractive}, " +
                    "idle ${power.isDeviceIdleMode}, error ${p.error}")
                nm.notify(1, notification("${p.files} files"))
                Thread.sleep(5000)
            }
        }
        return START_NOT_STICKY
    }

    override fun onTimeout(id: Int, type: Int) {
        say("copy: Android says the time for copies is over")
        stopSelf()
    }

    override fun onDestroy() {
        receiver?.stop()
        receiver = null
        runCatching { nsd.unregisterService(announced) }
        wake?.release()
        wifi?.release()
        say("copy: closed")
        super.onDestroy()
    }
}
