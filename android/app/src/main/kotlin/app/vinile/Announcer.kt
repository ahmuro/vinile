package app.vinile

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Handler
import android.os.Looper
import android.util.Log
import uniffi.vinile_mobile.Announcement

/**
 * Tells the network what the computer looks for (DNS-SD). What was told can't be changed, only
 * taken back and told anew, and Android wants to finish each of these first.
 */
class Announcer(context: Context) {
    private val nsd = context.getSystemService(NsdManager::class.java)
    private val main = Handler(Looper.getMainLooper())
    private var wanted: Announcement? = null
    private var told: Announcement? = null
    private var telling: Telling? = null
    /** Android hasn't answered yet. */
    private var busy = false

    /** `null`: nothing. */
    fun say(what: Announcement?) {
        wanted = what
        step()
    }

    private fun step() {
        if (busy || wanted == told) return
        val now = telling
        val next = wanted
        if (now != null) {
            busy = true
            runCatching { nsd.unregisterService(now) }.onFailure { gone() }
        } else if (next != null) {
            val info = NsdServiceInfo().apply {
                // (Android adds a number if another phone has the name.)
                serviceName = "Vinile"
                serviceType = next.service
                port = next.port.toInt()
                next.text.forEach { setAttribute(it.key, it.value) }
            }
            busy = true
            told = next
            telling = Telling().also { t ->
                runCatching { nsd.registerService(info, NsdManager.PROTOCOL_DNS_SD, t) }.onFailure { failed("$it") }
            }
        }
    }

    private fun gone() {
        telling = null
        told = null
        busy = false
        step()
    }

    private fun failed(why: String) {
        Log.w(Sync.TAG, "the network isn't told where this phone is: $why")
        telling = null
        told = null
        // (Busy until then, so this doesn't go round in circles.)
        main.postDelayed({ busy = false; step() }, 5_000)
    }

    private inner class Telling : NsdManager.RegistrationListener {
        override fun onServiceRegistered(i: NsdServiceInfo) {
            main.post {
                Log.i(Sync.TAG, "told the network: ${i.serviceName}")
                busy = false
                step()
            }
        }

        override fun onRegistrationFailed(i: NsdServiceInfo, error: Int) {
            main.post { failed("error $error") }
        }

        override fun onServiceUnregistered(i: NsdServiceInfo) {
            main.post { gone() }
        }

        override fun onUnregistrationFailed(i: NsdServiceInfo, error: Int) {
            main.post { gone() }
        }
    }
}
