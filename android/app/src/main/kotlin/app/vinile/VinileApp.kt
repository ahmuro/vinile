package app.vinile

import android.app.Application

class VinileApp : Application() {
    /** For as long as the app runs, with or without a window. */
    lateinit var sync: Sync
        private set
    lateinit var music: Music
        private set

    override fun onCreate() {
        super.onCreate()
        sync = Sync(this)
        music = Music(sync)
    }
}
