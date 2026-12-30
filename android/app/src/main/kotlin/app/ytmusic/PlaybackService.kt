package app.ytmusic

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.net.Uri
import android.os.Build
import android.os.Looper
import android.os.PowerManager
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.MediaMetadata
import androidx.media3.common.Player
import androidx.media3.common.SimpleBasePlayer
import androidx.media3.session.MediaSession
import androidx.media3.session.MediaSessionService
import com.google.common.util.concurrent.Futures
import com.google.common.util.concurrent.ListenableFuture

/**
 * Exposes the Rust player to Android: notification, lock screen, Bluetooth / headset buttons,
 * Android Auto-style controllers. The audio itself is decoded and output by Rust (AAudio).
 */
class CorePlayer(looper: Looper) : SimpleBasePlayer(looper) {
    private val listener: () -> Unit = { invalidateState() }

    init {
        Bridge.instance.playerListeners.add(listener)
    }

    private val commands = Player.Commands.Builder().addAll(
        Player.COMMAND_PLAY_PAUSE, Player.COMMAND_PREPARE, Player.COMMAND_STOP,
        Player.COMMAND_SEEK_TO_NEXT, Player.COMMAND_SEEK_TO_NEXT_MEDIA_ITEM,
        Player.COMMAND_SEEK_TO_PREVIOUS, Player.COMMAND_SEEK_TO_PREVIOUS_MEDIA_ITEM,
        Player.COMMAND_SEEK_IN_CURRENT_MEDIA_ITEM, Player.COMMAND_SEEK_TO_MEDIA_ITEM,
        Player.COMMAND_SET_SHUFFLE_MODE, Player.COMMAND_SET_REPEAT_MODE,
        Player.COMMAND_GET_CURRENT_MEDIA_ITEM, Player.COMMAND_GET_TIMELINE, Player.COMMAND_GET_METADATA,
        Player.COMMAND_RELEASE,
    ).build()

    override fun getState(): State {
        val s = PlayerModel.snap
        val b = State.Builder().setAvailableCommands(commands)
            .setShuffleModeEnabled(s.shuffle)
            .setRepeatMode(when (s.repeat) { "All" -> Player.REPEAT_MODE_ALL; "One" -> Player.REPEAT_MODE_ONE; else -> Player.REPEAT_MODE_OFF })
        if (s.queue.isEmpty()) {
            return b.setPlaybackState(Player.STATE_IDLE).setPlayWhenReady(false, Player.PLAY_WHEN_READY_CHANGE_REASON_USER_REQUEST).build()
        }
        val items = s.queue.mapIndexed { i, q ->
            val md = MediaMetadata.Builder().setTitle(q.title).setArtist(q.artist)
                .setArtworkUri(q.thumb?.let { Uri.parse(it) }).build()
            val dur = if (i == (s.current ?: -1)) s.duration else q.durationSecs?.toDouble()
            MediaItemData.Builder(q.uid)
                .setMediaItem(MediaItem.Builder().setMediaId(q.videoId).setMediaMetadata(md).build())
                .setDurationUs(dur?.let { (it * 1_000_000).toLong() } ?: C.TIME_UNSET)
                .setIsSeekable(true)
                .build()
        }
        val playing = s.status == "playing"
        return b.setPlaylist(items)
            .setCurrentMediaItemIndex((s.current ?: 0).coerceIn(0, items.size - 1))
            .setPlaybackState(if (s.status == "loading") Player.STATE_BUFFERING else Player.STATE_READY)
            .setPlayWhenReady(s.playing, Player.PLAY_WHEN_READY_CHANGE_REASON_USER_REQUEST)
            .setContentPositionMs(PositionSupplier.getExtrapolating((Core.position() * 1000).toLong(), if (playing) 1f else 0f))
            .build()
    }

    private fun done(): ListenableFuture<*> {
        PlayerModel.refresh()
        return Futures.immediateVoidFuture()
    }

    override fun handleSetPlayWhenReady(playWhenReady: Boolean): ListenableFuture<*> {
        Bridge.instance.player(if (playWhenReady) "play" else "pause")
        return done()
    }

    override fun handlePrepare(): ListenableFuture<*> = done()

    override fun handleStop(): ListenableFuture<*> {
        Bridge.instance.player("pause")
        return done()
    }

    override fun handleSeek(mediaItemIndex: Int, positionMs: Long, seekCommand: Int): ListenableFuture<*> {
        val s = PlayerModel.snap
        when (seekCommand) {
            Player.COMMAND_SEEK_TO_NEXT, Player.COMMAND_SEEK_TO_NEXT_MEDIA_ITEM -> PlayerModel.next()
            Player.COMMAND_SEEK_TO_PREVIOUS, Player.COMMAND_SEEK_TO_PREVIOUS_MEDIA_ITEM -> PlayerModel.prev()
            else -> {
                if (mediaItemIndex != (s.current ?: 0)) PlayerModel.jump(mediaItemIndex)
                else PlayerModel.seek(positionMs.coerceAtLeast(0) / 1000.0)
            }
        }
        return done()
    }

    override fun handleSetShuffleModeEnabled(shuffleModeEnabled: Boolean): ListenableFuture<*> {
        PlayerModel.setShuffle(shuffleModeEnabled)
        return done()
    }

    override fun handleSetRepeatMode(repeatMode: Int): ListenableFuture<*> {
        val r = when (repeatMode) { Player.REPEAT_MODE_ALL -> "All"; Player.REPEAT_MODE_ONE -> "One"; else -> "Off" }
        Bridge.instance.player(org.json.JSONObject().put("cmd", "set_repeat").put("repeat", r))
        return done()
    }

    override fun handleRelease(): ListenableFuture<*> {
        Bridge.instance.playerListeners.remove(listener)
        return Futures.immediateVoidFuture()
    }
}

class PlaybackService : MediaSessionService() {
    private var session: MediaSession? = null
    private lateinit var audio: AudioManager
    private var focus: AudioFocusRequest? = null
    private var wake: PowerManager.WakeLock? = null
    private var resumeOnGain = false
    private var noisyRegistered = false
    private val onPlayer: () -> Unit = { syncPlaying() }

    /** Headphones unplugged / Bluetooth gone: pause, like every music app. */
    private val noisy = object : BroadcastReceiver() {
        override fun onReceive(c: Context, i: Intent) {
            if (i.action == AudioManager.ACTION_AUDIO_BECOMING_NOISY && PlayerModel.snap.playing) Bridge.instance.player("pause")
        }
    }

    override fun onCreate() {
        super.onCreate()
        PlayerModel.start()
        audio = getSystemService(AUDIO_SERVICE) as AudioManager
        val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        session = MediaSession.Builder(this, CorePlayer(mainLooper)).setSessionActivity(open).build()
        Bridge.instance.playerListeners.add(onPlayer)
        syncPlaying()
    }

    override fun onGetSession(controllerInfo: MediaSession.ControllerInfo): MediaSession? = session

    /** While Rust plays: hold audio focus, a CPU wake lock (screen off) and the noisy receiver. */
    private fun syncPlaying() {
        val playing = PlayerModel.snap.playing
        if (playing) {
            if (focus == null) {
                val req = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                    .setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA)
                        .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC).build())
                    .setOnAudioFocusChangeListener { change ->
                        when (change) {
                            AudioManager.AUDIOFOCUS_LOSS -> { resumeOnGain = false; Bridge.instance.player("pause"); abandonFocus() }
                            AudioManager.AUDIOFOCUS_LOSS_TRANSIENT, AudioManager.AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK -> {
                                if (PlayerModel.snap.playing) { resumeOnGain = true; Bridge.instance.player("pause") }
                            }
                            AudioManager.AUDIOFOCUS_GAIN -> if (resumeOnGain) { resumeOnGain = false; Bridge.instance.player("play") }
                        }
                    }.build()
                if (audio.requestAudioFocus(req) != AudioManager.AUDIOFOCUS_REQUEST_GRANTED) {
                    resumeOnGain = false
                    Bridge.instance.player("pause")
                    return
                }
                focus = req
            }
            if (wake == null) {
                wake = (getSystemService(POWER_SERVICE) as PowerManager)
                    .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "ytmusic:playback").apply { setReferenceCounted(false); acquire() }
            }
            if (!noisyRegistered) {
                val f = IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY)
                if (Build.VERSION.SDK_INT >= 33) registerReceiver(noisy, f, RECEIVER_NOT_EXPORTED) else registerReceiver(noisy, f)
                noisyRegistered = true
            }
        } else {
            wake?.release()
            wake = null
            if (noisyRegistered) { unregisterReceiver(noisy); noisyRegistered = false }
            if (!resumeOnGain) abandonFocus()
        }
    }

    private fun abandonFocus() {
        focus?.let { audio.abandonAudioFocusRequest(it) }
        focus = null
    }

    override fun onTaskRemoved(rootIntent: Intent?) {
        // Swiped away while paused: stop the service; while playing keep going (like other players).
        if (!PlayerModel.snap.playing) stopSelf()
    }

    override fun onDestroy() {
        Bridge.instance.playerListeners.remove(onPlayer)
        wake?.release()
        if (noisyRegistered) unregisterReceiver(noisy)
        abandonFocus()
        session?.run { player.release(); release() }
        session = null
        super.onDestroy()
    }
}
