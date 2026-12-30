package app.ytmusic

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import org.json.JSONObject

data class QueueItem(val uid: Long, val videoId: String, val title: String, val artist: String,
                     val durationSecs: Int?, val thumb: String?, val artistId: String?, val albumId: String?)

data class Quality(val codec: String, val kbps: Long, val sampleRate: Int?, val itag: Int,
                   val unit: String, val degraded: Boolean, val fromCache: Boolean) {
    /** Same facts as the desktop now-playing panel: codec, bitrate, rate, itag, source. */
    fun label(): String {
        val khz = sampleRate?.let { " · %.1f kHz".format(it / 1000.0) } ?: ""
        val src = if (fromCache) "cache" else unit
        return "$codec $kbps kbps$khz · itag $itag · $src" + if (degraded) " · lower than your account allows" else ""
    }
}

data class PlayerSnap(
    val status: String = "starting",
    val queue: List<QueueItem> = emptyList(),
    val current: Int? = null,
    val shuffle: Boolean = false,
    val repeat: String = "Off",
    val volume: Float = 1f,
    val duration: Double? = null,
    val position: Double = 0.0,
    val quality: Quality? = null,
    val notice: String? = null,
    val noticeSeq: Long = 0,
    val timer: Boolean = false,
    val outputRate: Int = 0,
    val underruns: Long = 0,
    val episodes: List<Pair<String, String>> = emptyList(),
    val signedIn: Boolean = false,
) {
    val currentItem get() = current?.let { queue.getOrNull(it) }
    val playing get() = status == "playing" || status == "loading"

    companion object {
        fun parse(text: String): PlayerSnap {
            val o = JSONObject(text)
            val q = o.optJSONArray("queue").objects().map {
                QueueItem(it.optLong("uid"), it.optString("video_id"), it.optString("title"), it.optString("artist"),
                    if (it.isNull("duration_secs")) null else it.optInt("duration_secs"),
                    it.str("thumb"), it.str("artist_id"), it.str("album_id"))
            }
            val now = o.optJSONObject("now")?.let {
                Quality(it.optString("codec"), it.optLong("kbps"),
                    if (it.isNull("sample_rate")) null else it.optInt("sample_rate"),
                    it.optInt("itag"), it.optString("unit"), it.optBoolean("degraded"), it.optBoolean("from_cache"))
            }
            return PlayerSnap(
                status = o.optString("status", "starting"),
                queue = q,
                current = if (o.isNull("current") || !o.has("current")) null else o.optInt("current"),
                shuffle = o.optBoolean("shuffle"),
                repeat = o.optString("repeat", "Off"),
                volume = o.optDouble("volume", 1.0).toFloat(),
                duration = if (o.isNull("duration") || !o.has("duration")) null else o.optDouble("duration"),
                position = o.optDouble("position", 0.0),
                quality = now,
                notice = o.str("notice"),
                noticeSeq = o.optLong("notice_seq"),
                timer = o.optBoolean("sleep"),
                outputRate = o.optInt("output_rate"),
                underruns = o.optLong("underruns"),
                episodes = o.optJSONArray("episodes")?.let { rows ->
                    (0 until rows.length()).mapNotNull { index ->
                        val row = rows.optJSONArray(index) ?: return@mapNotNull null
                        val item = row.optJSONObject(0) ?: return@mapNotNull null
                        val mark = if (row.isNull(1)) "Played" else fmtTime(row.optDouble(1))
                        "$mark   ${item.optString("title")}" to "ytm:${item.optString("video_id")}:${row.optLong(1, 0)}"
                    }
                }.orEmpty(),
                signedIn = o.optBoolean("signed_in"),
            )
        }
    }
}

/** UI-side mirror of the Rust player. Updated on every `onPlayer` from Rust. */
object PlayerModel {
    var snap by mutableStateOf(PlayerSnap())
        private set

    private var started = false

    fun start() {
        if (started) return
        started = true
        Bridge.instance.playerListeners.add { refresh() }
        refresh()
    }

    fun refresh() {
        snap = try { PlayerSnap.parse(Core.snapshot()) } catch (e: Exception) { snap }
    }

    fun position(): Double = Core.position()

    fun play(list: List<Song>, start: Int) = Bridge.instance.player(
        JSONObject().put("cmd", "set_queue").put("items", songsJson(list)).put("start", start))

    fun shuffle(list: List<Song>) {
        if (list.isEmpty()) return
        Bridge.instance.player(JSONObject().put("cmd", "set_shuffle").put("on", true))
        play(list, list.indices.random())
    }

    fun append(list: List<Song>) = Bridge.instance.player(JSONObject().put("cmd", "append").put("items", songsJson(list)))
    fun playNext(list: List<Song>) = Bridge.instance.player(JSONObject().put("cmd", "play_next").put("items", songsJson(list)))
    fun jump(i: Int) = Bridge.instance.player(JSONObject().put("cmd", "jump").put("index", i))
    fun remove(i: Int) = Bridge.instance.player(JSONObject().put("cmd", "remove").put("index", i))
    fun move(from: Int, to: Int) = Bridge.instance.player(JSONObject().put("cmd", "move").put("from", from).put("to", to))
    fun seek(secs: Double) = Bridge.instance.player(JSONObject().put("cmd", "seek").put("secs", secs))
    fun playPause() = Bridge.instance.player("play_pause")
    fun next() = Bridge.instance.player("next")
    fun prev() = Bridge.instance.player("prev")
    fun setShuffle(on: Boolean) = Bridge.instance.player(JSONObject().put("cmd", "set_shuffle").put("on", on))
    fun cycleRepeat() {
        val next = when (snap.repeat) { "Off" -> "All"; "All" -> "One"; else -> "Off" }
        Bridge.instance.player(JSONObject().put("cmd", "set_repeat").put("repeat", next))
    }
}

fun fmtTime(secs: Double?): String {
    if (secs == null || secs.isNaN() || secs < 0) return "–:––"
    val s = secs.toLong()
    return if (s >= 3600) "%d:%02d:%02d".format(s / 3600, s / 60 % 60, s % 60) else "%d:%02d".format(s / 60, s % 60)
}
