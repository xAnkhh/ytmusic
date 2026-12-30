package app.ytmusic

import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableDoubleStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay

/** Position, refreshed once a second only while playing and on screen (no busy repaint). */
@Composable
fun rememberPosition(): Double {
    val snap = PlayerModel.snap
    var pos by remember { mutableDoubleStateOf(PlayerModel.position()) }
    LaunchedEffect(snap) {
        pos = PlayerModel.position()
        while (snap.status == "playing") {
            delay(1000)
            pos = PlayerModel.position()
        }
    }
    return pos
}

@Composable
fun MiniPlayer() {
    val snap = PlayerModel.snap
    val item = snap.currentItem ?: return
    val pos = rememberPosition()
    Column(Modifier.fillMaxWidth().background(Ui.panel).clickable { Nav.go(Screen.NowPlaying) }) {
        val frac = snap.duration?.takeIf { it > 0 }?.let { (pos / it).toFloat().coerceIn(0f, 1f) } ?: 0f
        Box(Modifier.fillMaxWidth().height(2.dp).background(Ui.raised)) {
            Box(Modifier.fillMaxWidth(frac).height(2.dp).background(Ui.accent))
        }
        Row(Modifier.fillMaxWidth().padding(horizontal = 10.dp, vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
            Thumb(item.thumb, 44.dp, Ui.thumbShape)
            Column(Modifier.weight(1f).padding(horizontal = 12.dp)) {
                Text(item.title, color = Ui.text, fontSize = 15.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Text(if (snap.status == "loading") "Loading…" else item.artist, color = Ui.weak, fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
            IcButton(if (snap.playing) Ic.Pause else Ic.Play, 28.dp) { PlayerModel.playPause() }
            if (LocalWidth.current >= 300.dp) IcButton(Ic.Next, 26.dp) { PlayerModel.next() }
        }
    }
}

@Composable
fun NowPlayingScreen() {
    val snap = PlayerModel.snap
    val item = snap.currentItem
    val pos = rememberPosition()
    var drag by remember { mutableStateOf<Float?>(null) }
    var tools by remember { mutableStateOf(false) }
    var showQueue by remember { mutableStateOf(false) }
    Column(Modifier.fillMaxSize()) {
        Row(Modifier.fillMaxWidth().padding(4.dp), verticalAlignment = Alignment.CenterVertically) {
            IcButton(Ic.Down) { Nav.back() }
            Text(if (showQueue) "Up next" else "Now playing", color = Ui.weak, fontSize = 14.sp, modifier = Modifier.weight(1f), textAlign = androidx.compose.ui.text.style.TextAlign.Center)
            Pill("Tools") { tools = !tools; showQueue = false }
            IcButton(Ic.Queue, tint = if (showQueue) Ui.text else Ui.weak) { tools = false; showQueue = !showQueue }
        }
        if (item == null) {
            Text("Nothing is playing. Pick a song from Search or your Library.", color = Ui.weak, modifier = Modifier.padding(24.dp))
            return
        }
        if (tools) {
            PlayerTools(item, pos)
            return
        }
        if (showQueue) {
            QueueList(snap)
            return
        }
        Column(Modifier.weight(1f).padding(horizontal = 20.dp, vertical = 8.dp), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.SpaceEvenly) {
            // Artwork takes whatever room the controls leave, square, at most 420 dp.
            BoxWithConstraints(Modifier.weight(1f, fill = true).fillMaxWidth(), contentAlignment = Alignment.Center) {
                val side = minOf(maxWidth, maxHeight, 420.dp)
                Thumb(item.thumb?.let { bigThumb(it, 720) }, side, RoundedCornerShape(10.dp))
            }
            Spacer(Modifier.height(12.dp))
            val song = item.song()
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text(item.title, color = Ui.text, fontSize = 22.sp, fontWeight = FontWeight.Bold, maxLines = 2, overflow = TextOverflow.Ellipsis)
                    Text(item.artist, color = Ui.weak, fontSize = 16.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.clickable(enabled = item.artistId != null) { item.artistId?.let { Nav.go(Screen.Artist(it)) } })
                }
                var menu by remember { mutableStateOf(false) }
                Box {
                    IcButton(Ic.More, 24.dp, Ui.weak) { menu = true }
                    SongMenu(song, menu, emptyList()) { menu = false }
                }
            }
            val rating = Likes.of(song)
            Row(Modifier.fillMaxWidth().padding(top = 6.dp)) {
                val w = Modifier.weight(1f)
                Act(if (rating == "Liked") Ic.HeartFilled else Ic.Heart, "Like", rating == "Liked", w) { Likes.toggle(song) }
                Act(Ic.Dislike, "Dislike", rating == "Disliked", w) { Likes.toggleDislike(song) }
                Act(Ic.PlaylistAdd, "Playlist", false, w) { Lib.addTo(listOf(song)) }
                Act(Ic.Radio, "Radio", false, w) { Radio.start(song) }
                Act(Ic.Queue, "Queue", false, w) { showQueue = true }
            }
            Column(Modifier.fillMaxWidth()) {
                val dur = snap.duration ?: item.durationSecs?.toDouble() ?: 0.0
                Slider(
                    value = drag ?: if (dur > 0) (pos / dur).toFloat().coerceIn(0f, 1f) else 0f,
                    onValueChange = { drag = it },
                    onValueChangeFinished = { drag?.let { PlayerModel.seek(it * dur) }; drag = null },
                    colors = SliderDefaults.colors(thumbColor = Ui.accent, activeTrackColor = Ui.accent, inactiveTrackColor = Ui.raised),
                )
                Row(Modifier.fillMaxWidth()) {
                    Text(fmtTime(drag?.let { it * dur } ?: pos), color = Ui.weak, fontSize = 12.sp, modifier = Modifier.weight(1f))
                    Text(fmtTime(dur.takeIf { it > 0 }), color = Ui.weak, fontSize = 12.sp)
                }
            }
            // The five controls need ~310 dp; shrink them together on narrower (zoomed) screens.
            val k = ((LocalWidth.current - 40.dp) / 310.dp).coerceIn(0.6f, 1f)
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceEvenly, verticalAlignment = Alignment.CenterVertically) {
                IcButton(Ic.Shuffle, 24.dp * k, if (snap.shuffle) Ui.text else Ui.weak) { PlayerModel.setShuffle(!snap.shuffle) }
                IcButton(Ic.Prev, 34.dp * k) { PlayerModel.prev() }
                Box(Modifier.size(72.dp * k).clip(CircleShape).background(Ui.accent).clickable { PlayerModel.playPause() }, contentAlignment = Alignment.Center) {
                    IcView(if (snap.playing) Ic.Pause else Ic.Play, 38.dp * k, Ui.onAccent)
                }
                IcButton(Ic.Next, 34.dp * k) { PlayerModel.next() }
                IcButton(if (snap.repeat == "One") Ic.RepeatOne else Ic.Repeat, 24.dp * k, if (snap.repeat == "Off") Ui.weak else Ui.text) { PlayerModel.cycleRepeat() }
            }
            // What is actually playing (codec, bitrate and itag).
            Text(snap.quality?.label() ?: if (snap.status == "loading") "Resolving the best stream…" else "",
                color = if (snap.quality?.degraded == true) Color(0xFFE0B060) else Ui.weak, fontSize = 12.sp,
                textAlign = androidx.compose.ui.text.style.TextAlign.Center)
        }
    }
}

/** Icon with a small label under it (now playing actions). */
@Composable
fun Act(ic: Ic, label: String, on: Boolean, modifier: Modifier, onClick: () -> Unit) {
    val c = if (on) Ui.text else Ui.weak
    Column(modifier.clip(RoundedCornerShape(8.dp)).clickable(onClick = onClick).padding(vertical = 6.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        IcView(ic, 22.dp, c)
        Text(label, color = c, fontSize = 10.sp, maxLines = 1)
    }
}

@Composable
fun QueueList(snap: PlayerSnap) {
    LazyColumn(Modifier.fillMaxSize()) {
        item {
            FlowRow(Modifier.padding(horizontal = 12.dp, vertical = 6.dp), horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Pill("Shuffle", Ic.Shuffle, filled = snap.shuffle) { PlayerModel.setShuffle(!snap.shuffle) }
                Pill(when (snap.repeat) { "One" -> "Repeat one"; "All" -> "Repeat all"; else -> "Repeat" },
                    if (snap.repeat == "One") Ic.RepeatOne else Ic.Repeat, filled = snap.repeat != "Off") { PlayerModel.cycleRepeat() }
                Pill("Save as playlist", Ic.PlaylistAdd) { Lib.addTo(snap.queue.map { it.song() }) }
                Pill("Clear", Ic.Close) { PlayerModel.play(emptyList(), 0) }
            }
        }
        itemsIndexed(snap.queue, key = { _, q -> q.uid }) { i, q ->
            val active = i == snap.current
            Row(Modifier.fillMaxWidth().background(if (active) Ui.activeRow else Color.Transparent)
                .clickable { PlayerModel.jump(i) }.padding(start = 12.dp, top = 4.dp, bottom = 4.dp),
                verticalAlignment = Alignment.CenterVertically) {
                Thumb(q.thumb, 44.dp, Ui.thumbShape)
                Column(Modifier.weight(1f).padding(horizontal = 12.dp)) {
                    Text(q.title, color = Ui.text, fontSize = 15.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Text(q.artist, color = Ui.weak, fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
                val acts = listOfNotNull(
                    if (i > 0) Triple("Move up", Ic.Up) { PlayerModel.move(i, i - 1) } else null,
                    if (i < snap.queue.size - 1) Triple("Move down", Ic.Down) { PlayerModel.move(i, i + 1) } else null,
                    if (!active) Triple("Remove", Ic.Close) { PlayerModel.remove(i) } else null,
                )
                val inline = LocalWidth.current >= 400.dp
                if (inline) for ((_, ic, f) in acts) IcButton(ic, 20.dp, Ui.weak, f)
                var menu by remember { mutableStateOf(false) }
                Box {
                    IcButton(Ic.More, 20.dp, Ui.weak) { menu = true }
                    SongMenu(q.song(), menu, if (inline) emptyList() else acts.map { (t, _, f) -> (if (t == "Remove") "Remove from queue" else t) to f }) { menu = false }
                }
            }
        }
        item { Spacer(Modifier.height(24.dp)) }
    }
}

@Composable
private fun PlayerTools(item: QueueItem, pos: Double) {
    val snap = PlayerModel.snap
    val context = androidx.compose.ui.platform.LocalContext.current
    var lyrics by remember { mutableStateOf(false) }
    LazyColumn(Modifier.fillMaxSize().padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        item {
            Text(snap.quality?.label().orEmpty(), color = Ui.text)
            Text("${snap.outputRate} Hz output · ${snap.underruns} underruns", color = Ui.weak)
            SectionTitle(if (snap.timer) "Sleep timer active" else "Sleep timer")
            FlowRow {
                for (minutes in listOf(15, 30, 45, 60, 0)) {
                    Pill(if (minutes == 0) "Cancel" else "$minutes min") {
                        Bridge.instance.player(org.json.JSONObject().put("cmd","sleep").put("minutes",minutes))
                    }
                }
            }
            Pill("Copy resume code") {
                val clipboard = context.getSystemService(android.content.ClipboardManager::class.java)
                clipboard.setPrimaryClip(android.content.ClipData.newPlainText("ytmusic", "ytm:${item.videoId}:${pos.toLong()}"))
                Toasts.show("Paste the code on your other device")
            }
            Handoff()
            Pill(if (lyrics) "Hide lyrics" else "Show lyrics") { lyrics = !lyrics }
        }
        if (lyrics) item {
            val l = rememberCall("lyrics", org.json.JSONObject().put("video_id",item.videoId), key = item.videoId)
            val lines = l.data as? org.json.JSONArray
            if (lines == null) Text(if (l.loading) "Loading…" else "Lyrics unavailable", color = Ui.weak)
            else {
                val active = (0 until lines.length()).lastOrNull { lines.getJSONArray(it).optLong(0) <= pos * 1000 } ?: -1
                val start = (active - 3).coerceAtLeast(0)
                for (i in start until minOf(start + 9, lines.length())) {
                    val line = lines.getJSONArray(i)
                    Text(line.optString(1), color = if (i == active) Ui.text else Ui.weak,
                        modifier = Modifier.fillMaxWidth().clickable(enabled = lines.length() > 1) { PlayerModel.seek(line.optLong(0) / 1000.0) }.padding(6.dp))
                }
            }
        }
    }
}
