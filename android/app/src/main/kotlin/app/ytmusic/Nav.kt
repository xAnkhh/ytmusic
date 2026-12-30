package app.ytmusic

import org.json.JSONArray
import androidx.compose.runtime.mutableIntStateOf
import android.content.Context
import android.widget.Toast
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import org.json.JSONObject

sealed interface Screen {
    data object Search : Screen
    data object Library : Screen
    data object Playlists : Screen
    data object NowPlaying : Screen
    data object SignIn : Screen
    data object Liked : Screen
    data class Album(val id: String) : Screen
    data class Artist(val id: String) : Screen
    data class Playlist(val id: String) : Screen
}

/** One back stack; the bottom tabs reset it. Lives as long as the process. */
object Nav {
    val stack = mutableStateListOf<Screen>(Screen.Search)
    val top get() = stack.last()

    fun go(to: Screen) {
        // A podcast episode's "album" is its show, which opens like a playlist.
        val s = if (to is Screen.Album && to.id.startsWith("MPSP")) Screen.Playlist(to.id) else to
        if (top != s) stack.add(s)
    }
    fun back(): Boolean = if (stack.size > 1) { stack.removeAt(stack.size - 1); true } else false
    fun tab(s: Screen) { stack.clear(); stack.add(s) }

    fun open(c: Card) = go(
        when (c.kind) {
            CardKind.Album -> Screen.Album(c.id)
            CardKind.Artist -> Screen.Artist(c.id)
            CardKind.Playlist -> if (c.liked) Screen.Liked else Screen.Playlist(c.id)
        }
    )
}

object Toasts {
    lateinit var ctx: Context
    fun show(t: String) = Toast.makeText(ctx, t, Toast.LENGTH_SHORT).show()
}

object Dialogs {
    /** Songs waiting for "Add to playlist" (dialog open while non-null). */
    var addToPlaylist by mutableStateOf<List<Song>?>(null)
    var newPlaylist by mutableStateOf(false)
}

/** Changes to the account's library. `version` makes open library lists load again. */
object Lib {
    var version by mutableIntStateOf(0)

    fun signedIn(): Boolean {
        if (!PlayerModel.snap.signedIn) Toasts.show("Sign in first (Library tab)")
        return PlayerModel.snap.signedIn
    }

    fun addTo(songs: List<Song>) {
        if (songs.isEmpty()) Toasts.show("No songs to add")
        else if (signedIn()) Dialogs.addToPlaylist = songs
    }

    fun create(title: String, songs: List<Song> = emptyList()) {
        val ids = JSONArray().apply { songs.forEach { put(it.videoId) } }
        Bridge.instance.call("create_playlist", JSONObject().put("title", title).put("video_ids", ids)) { m ->
            if (m.has("ok")) { version++; Toasts.show("Created \"$title\"") }
            else if (m.has("err")) Toasts.show(m.optString("err", "Check the playlist before retrying"))
        }
    }

    fun saveForLater(s: Song) {
        if (!signedIn()) return
        Bridge.instance.call("add_to_playlist", JSONObject().put("id", "SE").put("video_ids", JSONArray().put(s.videoId))) { m ->
            if (m.has("ok")) Toasts.show("Added to Episodes for Later") else if (m.has("err")) Toasts.show(m.optString("err", "Check the playlist before retrying"))
        }
    }

    /** Save an album or playlist to the library, or take it out again. */
    fun save(playlistId: String, on: Boolean, onFail: () -> Unit = {}) {
        if (!signedIn()) return onFail()
        Bridge.instance.call("rate_playlist", JSONObject().put("id", playlistId).put("like", if (on) "Liked" else "Neutral")) { m ->
            if (m.has("ok")) { version++; Toasts.show(if (on) "Saved to your library" else "Removed from your library") }
            else if (m.has("err")) { onFail(); Toasts.show("Couldn't change your library") }
        }
    }

    /** Loads all songs of a card (album, playlist, artist) and hands them over. */
    fun songs(c: Card, replacing: Boolean = false, then: (List<Song>) -> Unit) {
        val (method, key) = when (c.kind) {
            CardKind.Album -> "album" to "tracks"
            CardKind.Artist -> "artist" to "songs"
            CardKind.Playlist -> (if (c.liked) "liked" else "playlist") to "tracks"
        }
        val intent = if (replacing) Radio.invalidate() else null
        Toasts.show("Loading…")
        Bridge.instance.call(method, JSONObject().put("id", c.id)) { m ->
            if (intent != null && intent != Radio.intent) return@call
            if (m.has("err")) Toasts.show("Couldn't load it")
            val list = m.optJSONObject("ok")?.optJSONArray(key)?.songs() ?: return@call
            if (list.isEmpty()) Toasts.show("No songs in there") else then(list)
        }
    }
}

val Card.liked get() = kind == CardKind.Playlist && (id == "LM" || id == "VLLM")

object Radio {
    var intent = 0L
        private set
    fun invalidate(): Long { intent += 1; return intent }

    fun start(s: Song) {
        Toasts.show("Starting radio…")
        val request = invalidate()
        Bridge.instance.call("radio", JSONObject().put("video_id", s.videoId)) { m ->
            if (request != intent) return@call
            val list = m.optJSONArray("ok").songs()
            if (list.isNotEmpty()) PlayerModel.play(list, 0)
            else if (m.has("err")) Toasts.show("Couldn't start radio")
        }
    }
}

/** State of one API call; `data` shows the cached copy, then partial pages, then the fresh one. */
class Load {
    var data by mutableStateOf<Any?>(null)
    var error by mutableStateOf<String?>(null)
    var loading by mutableStateOf(true)
    var stale by mutableStateOf(false)
}

@Composable
fun rememberCall(method: String, args: JSONObject = JSONObject(), key: Any = method, version: Int = 0): Load {
    val l = remember(key, version) { Load() }
    DisposableEffect(key, version) {
        val id = Bridge.instance.call(method, args) { m ->
            when {
                m.has("cached") -> { l.data = m.get("cached"); l.stale = true }
                m.has("partial") -> { l.data = m.get("partial"); l.stale = true }
                m.has("ok") -> { l.data = m.get("ok"); l.loading = false; l.stale = false; l.error = null }
                m.has("err") -> { l.error = m.optString("err"); l.loading = false }
            }
        }
        onDispose { Bridge.instance.cancel(id) }
    }
    return l
}
