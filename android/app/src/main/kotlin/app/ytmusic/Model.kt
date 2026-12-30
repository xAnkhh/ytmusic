package app.ytmusic

import org.json.JSONArray
import org.json.JSONObject

// Thin views over the Rust JSON (api::Song, *Card, *Page). Songs keep their JSON so they can
// be sent back to the player unchanged.

fun JSONObject.str(k: String): String? = if (isNull(k)) null else optString(k).ifEmpty { null }

fun JSONArray?.objects(): List<JSONObject> =
    if (this == null) emptyList() else (0 until length()).map { getJSONObject(it) }

data class Song(val json: JSONObject) {
    val videoId get() = json.optString("video_id")
    val title get() = json.optString("title")
    val artist get() = json.optString("artist")
    val artistId get() = json.str("artist_id")
    val album get() = json.str("album")
    val albumId get() = json.str("album_id")
    /** A podcast episode: its "album" is the show. */
    val episode get() = albumId?.startsWith("MPSP") == true
    val duration get() = json.optString("duration")
    val thumb get() = json.str("thumb")
    val like get() = json.str("like")
}

fun JSONArray?.songs(): List<Song> = objects().map { Song(it).also { s -> s.like?.let { l -> Likes.seen[s.videoId] = l } } }

/** A queue entry as a song, for the song menu (same JSON shape as api::Song). */
fun QueueItem.song() = Song(JSONObject().put("video_id", videoId).put("title", title).put("artist", artist)
    .put("artist_id", artistId).put("album_id", albumId).put("thumb", thumb)
    .put("duration", durationSecs?.let { fmtTime(it.toDouble()) } ?: ""))

enum class CardKind { Album, Artist, Playlist }

data class Card(val kind: CardKind, val id: String, val title: String, val subtitle: String, val thumb: String?)

fun JSONArray?.cards(kind: CardKind): List<Card> = objects().map {
    Card(kind, it.optString("id"), it.optString(if (kind == CardKind.Artist) "name" else "title"),
        it.optString("subtitle"), it.str("thumb"))
}

fun songsJson(list: List<Song>): JSONArray = JSONArray().apply { list.forEach { put(it.json) } }
