package app.vinile

import android.content.Intent
import android.graphics.Color
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.lifecycle.lifecycleScope
import app.vinile.ui.Vinile
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch

class MainActivity : ComponentActivity() {
    private val sync get() = (application as VinileApp).sync

    override fun onCreate(saved: Bundle?) {
        enableEdgeToEdge(SystemBarStyle.dark(Color.TRANSPARENT), SystemBarStyle.dark(Color.TRANSPARENT))
        super.onCreate(saved)
        setContent { Vinile(sync, (application as VinileApp).music) }
        if (saved == null) told(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        told(intent)
    }

    override fun onStart() {
        super.onStart()
        sync.shown(true)
    }

    override fun onStop() {
        sync.shown(false)
        super.onStop()
    }

    /** Over adb, in the version for trying things out: `am start -n …/app.vinile.MainActivity --es code VINILE:…` */
    private fun told(i: Intent) {
        if (!BuildConfig.DEBUG) return
        val code = i.getStringExtra("code")
        val what = i.getStringExtra("do")
        lifecycleScope.launch {
            sync.look.first { it.state != null }
            code?.let { sync.pair(it) }
            when (what) {
                "sync" -> sync.syncNow()
                "again" -> sync.copyAgain()
                "unpair" -> sync.unpair()
            }
        }
    }
}
