package app.vinile.proof

import android.content.Context
import androidx.annotation.OptIn
import androidx.media3.common.AudioAttributes
import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MediaItem
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.DecoderReuseEvaluation
import androidx.media3.exoplayer.DefaultRenderersFactory
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.analytics.AnalyticsListener
import androidx.media3.exoplayer.audio.AudioSink
import androidx.media3.exoplayer.audio.DefaultAudioSink
import androidx.media3.exoplayer.audio.TeeAudioProcessor
import androidx.media3.session.MediaSession
import androidx.media3.session.MediaSessionService
import com.google.common.util.concurrent.Futures
import com.google.common.util.concurrent.ListenableFuture
import java.io.File

/** Media3's player behind a media session: lock screen, notification, Bluetooth buttons. */
@OptIn(UnstableApi::class)
class PlaybackService : MediaSessionService() {
    private var session: MediaSession? = null

    override fun onCreate() {
        super.onCreate()
        // With a folder "tee", what goes to the speaker is also written there, to check for gaps.
        val tee = File(filesDir, "tee").takeIf { it.isDirectory }
        val renderers = object : DefaultRenderersFactory(this) {
            override fun buildAudioSink(context: Context, float: Boolean, params: Boolean): AudioSink =
                DefaultAudioSink.Builder(context).apply {
                    if (tee != null) {
                        val sink = TeeAudioProcessor.WavFileAudioBufferSink(File(tee, "out").path)
                        setAudioProcessors(arrayOf(TeeAudioProcessor(sink)))
                    }
                }.build()
        }
        val player = ExoPlayer.Builder(this, renderers)
            .setAudioAttributes(
                AudioAttributes.Builder().setUsage(C.USAGE_MEDIA).setContentType(C.AUDIO_CONTENT_TYPE_MUSIC).build(), true
            )
            .setHandleAudioBecomingNoisy(true)
            .setWakeMode(C.WAKE_MODE_LOCAL)
            .build()
        player.addListener(object : Player.Listener {
            override fun onMediaItemTransition(item: MediaItem?, reason: Int) =
                say("player: now ${item?.mediaId?.substringAfterLast('/')} (reason $reason)")
            override fun onIsPlayingChanged(playing: Boolean) = say("player: playing $playing at ${player.currentPosition} ms")
            override fun onPlaybackStateChanged(s: Int) = say("player: state $s")
            override fun onPlayerError(e: PlaybackException) = say("player: error ${e.errorCodeName}: ${e.cause}")
        })
        player.addAnalyticsListener(object : AnalyticsListener {
            override fun onAudioUnderrun(t: AnalyticsListener.EventTime, size: Int, ms: Long, since: Long) =
                say("player: the sound ran dry ($since ms since the last data)")
            override fun onAudioTrackInitialized(t: AnalyticsListener.EventTime, c: AudioSink.AudioTrackConfig) =
                say("player: output opened, ${c.sampleRate} Hz, encoding ${c.encoding}, offload ${c.offload}")
            override fun onAudioInputFormatChanged(t: AnalyticsListener.EventTime, f: Format, r: DecoderReuseEvaluation?) =
                say("player: ${f.sampleMimeType} ${f.sampleRate} Hz, delay ${f.encoderDelay}, padding ${f.encoderPadding}")
        })
        session = MediaSession.Builder(this, player).setCallback(object : MediaSession.Callback {
            // A controller's items arrive with their id only: here the id is the file's path.
            override fun onAddMediaItems(
                s: MediaSession, c: MediaSession.ControllerInfo, items: MutableList<MediaItem>
            ): ListenableFuture<MutableList<MediaItem>> =
                Futures.immediateFuture(items.map { it.buildUpon().setUri(android.net.Uri.fromFile(File(it.mediaId))).build() }.toMutableList())
        }).build()
    }

    override fun onGetSession(c: MediaSession.ControllerInfo) = session

    override fun onDestroy() {
        session?.run { player.release(); release() }
        session = null
        say("player: closed")
        super.onDestroy()
    }
}
