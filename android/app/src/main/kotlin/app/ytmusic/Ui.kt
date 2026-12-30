package app.ytmusic

import androidx.compose.material3.lightColorScheme
import android.content.Context
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.PathParser
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import org.json.JSONObject

class Palette(
    val name: String, val dark: Boolean, val bg: Color, val panel: Color, val raised: Color, val border: Color,
    val text: Color, val weak: Color, val activeRow: Color, val accent: Color, val onAccent: Color,
)

private fun g(v: Int) = Color(v, v, v)

/** The desktop themes (src/app/theme.rs), black and white. */
val PALETTES = listOf(
    Palette("Graphite", true, g(14), g(28), g(40), g(52), g(232), g(150), g(48), g(222), g(20)),
    Palette("Onyx", true, g(0), g(8), g(24), g(38), g(242), g(140), g(30), g(255), g(0)),
    Palette("Paper", false, g(226), g(250), g(236), g(214), g(17), g(105), g(228), g(17), g(255)),
)

object Ui {
    var theme by mutableStateOf(PALETTES[0])
        private set

    private fun prefs(c: Context) = c.getSharedPreferences("ui", Context.MODE_PRIVATE)
    fun load(c: Context) {
        val n = prefs(c).getString("theme", null)
        theme = PALETTES.find { it.name == n } ?: PALETTES[0]
    }
    fun pick(p: Palette) {
        theme = p
        prefs(Toasts.ctx).edit().putString("theme", p.name).apply()
    }

    val bg get() = theme.bg
    val panel get() = theme.panel
    val raised get() = theme.raised
    val border get() = theme.border
    val text get() = theme.text
    val weak get() = theme.weak
    val activeRow get() = theme.activeRow
    val accent get() = theme.accent
    val onAccent get() = theme.onAccent
    val thumbShape = RoundedCornerShape(6.dp)

    val colors get() = (if (theme.dark) darkColorScheme() else lightColorScheme()).copy(
        primary = accent, onPrimary = onAccent, secondary = accent, onSecondary = onAccent,
        background = bg, onBackground = text, surface = panel, onSurface = text,
        surfaceVariant = raised, onSurfaceVariant = weak, outline = border,
        surfaceContainer = panel, surfaceContainerHigh = raised, surfaceContainerHighest = raised,
        surfaceContainerLow = panel, surfaceContainerLowest = bg,
    )
}

/** Material Icons path data (Apache-2.0), drawn as vectors: no icon font or library. */
enum class Ic(val d: String) {
    Play("M8,5v14l11,-7z"),
    Pause("M6,19h4V5H6v14zm8,-14v14h4V5h-4z"),
    Next("M6,18l8.5,-6L6,6v12zM16,6v12h2V6h-2z"),
    Prev("M6,6h2v12H6zm3.5,6l8.5,6V6z"),
    Shuffle("M10.59,9.17L5.41,4 4,5.41l5.17,5.17 1.42,-1.41zM14.5,4l2.04,2.04L4,18.59 5.41,20 17.96,7.46 20,9.5V4h-5.5zm0.33,9.41l-1.41,1.41 3.13,3.13L14.5,20H20v-5.5l-2.04,2.04 -3.13,-3.13z"),
    Repeat("M7,7h10v3l4,-4 -4,-4v3H5v6h2V7zm10,10H7v-3l-4,4 4,4v-3h12v-6h-2v4z"),
    RepeatOne("M7,7h10v3l4,-4 -4,-4v3H5v6h2V7zm10,10H7v-3l-4,4 4,4v-3h12v-6h-2v4zm-4,-2V9h-1l-2,1v1h1.5v4H13z"),
    Heart("M16.5,3c-1.74,0 -3.41,0.81 -4.5,2.09C10.91,3.81 9.24,3 7.5,3 4.42,3 2,5.42 2,8.5c0,3.78 3.4,6.86 8.55,11.54L12,21.35l1.45,-1.32C18.6,15.36 22,12.28 22,8.5 22,5.42 19.58,3 16.5,3zm-4.4,15.55l-0.1,0.1 -0.1,-0.1C7.14,14.24 4,11.39 4,8.5 4,6.5 5.5,5 7.5,5c1.54,0 3.04,0.99 3.57,2.36h1.87C13.46,5.99 14.96,5 16.5,5c2,0 3.5,1.5 3.5,3.5 0,2.89 -3.14,5.74 -7.9,10.05z"),
    HeartFilled("M12,21.35l-1.45,-1.32C5.4,15.36 2,12.28 2,8.5 2,5.42 4.42,3 7.5,3c1.74,0 3.41,0.81 4.5,2.09C13.09,3.81 14.76,3 16.5,3 19.58,3 22,5.42 22,8.5c0,3.78 -3.4,6.86 -8.55,11.54L12,21.35z"),
    Search("M15.5,14h-0.79l-0.28,-0.27C15.41,12.59 16,11.11 16,9.5 16,5.91 13.09,3 9.5,3S3,5.91 3,9.5 5.91,16 9.5,16c1.61,0 3.09,-0.59 4.23,-1.57l0.27,0.28v0.79l5,4.99L20.49,19l-4.99,-5zm-6,0C7.01,14 5,11.99 5,9.5S7.01,5 9.5,5 14,7.01 14,9.5 11.99,14 9.5,14z"),
    Back("M20,11H7.83l5.59,-5.59L12,4l-8,8 8,8 1.41,-1.41L7.83,13H20v-2z"),
    More("M12,8c1.1,0 2,-0.9 2,-2s-0.9,-2 -2,-2 -2,0.9 -2,2 0.9,2 2,2zm0,2c-1.1,0 -2,0.9 -2,2s0.9,2 2,2 2,-0.9 2,-2 -0.9,-2 -2,-2zm0,6c-1.1,0 -2,0.9 -2,2s0.9,2 2,2 2,-0.9 2,-2 -0.9,-2 -2,-2z"),
    Close("M19,6.41L17.59,5 12,10.59 6.41,5 5,6.41 10.59,12 5,17.59 6.41,19 12,13.41 17.59,19 19,17.59 13.41,12z"),
    Library("M20,2H8c-1.1,0 -2,0.9 -2,2v12c0,1.1 0.9,2 2,2h12c1.1,0 2,-0.9 2,-2V4c0,-1.1 -0.9,-2 -2,-2zm-2,5h-3v5.5c0,1.38 -1.12,2.5 -2.5,2.5S10,13.88 10,12.5s1.12,-2.5 2.5,-2.5c0.57,0 1.08,0.19 1.5,0.51V5h4v2zM4,6H2v14c0,1.1 0.9,2 2,2h14v-2H4V6z"),
    Queue("M15,6H3v2h12V6zm0,4H3v2h12v-2zM3,16h8v-2H3v2zM17,6v8.18c-0.31,-0.11 -0.65,-0.18 -1,-0.18 -1.66,0 -3,1.34 -3,3s1.34,3 3,3 3,-1.34 3,-3V8h3V6h-5z"),
    Note("M12,3v10.55c-0.59,-0.34 -1.27,-0.55 -2,-0.55 -2.21,0 -4,1.79 -4,4s1.79,4 4,4 4,-1.79 4,-4V7h4V3h-6z"),
    Down("M7.41,8.59L12,13.17l4.59,-4.58L18,10l-6,6 -6,-6 1.41,-1.41z"),
    Up("M7.41,15.41L12,10.83l4.59,4.58L18,14l-6,-6 -6,6z"),
    Plus("M19,13h-6v6h-2v-6H5v-2h6V5h2v6h6v2z"),
    Check("M9,16.17L4.83,12l-1.42,1.41L9,19 21,7l-1.41,-1.41z"),
    Dislike("M15,3H6c-0.83,0 -1.54,0.5 -1.84,1.22l-3.02,7.05c-0.09,0.23 -0.14,0.47 -0.14,0.73v2c0,1.1 0.9,2 2,2h6.31l-0.95,4.57 -0.03,0.32c0,0.41 0.17,0.79 0.44,1.06L9.83,23l6.59,-6.59c0.36,-0.36 0.58,-0.86 0.58,-1.41V5c0,-1.1 -0.9,-2 -2,-2zM19,3v12h4V3h-4z"),
    PlaylistAdd("M14,10H2v2h12v-2zm0,-4H2v2h12V6zm4,8v-4h-2v4h-4v2h4v4h2v-4h4v-2h-4zM2,16h8v-2H2v2z"),
    Radio("M3.24,6.15C2.51,6.43 2,7.17 2,8v12c0,1.1 0.89,2 2,2h16c1.11,0 2,-0.9 2,-2V8c0,-1.11 -0.89,-2 -2,-2H8.3l8.26,-3.34L15.88,1 3.24,6.15zM7,20c-1.66,0 -3,-1.34 -3,-3s1.34,-3 3,-3 3,1.34 3,3 -1.34,3 -3,3zm13,-8h-2v-2h-2v2H4V8h16v4z"),
    Reload("M17.65,6.35C16.2,4.9 14.21,4 12,4c-4.42,0 -7.99,3.58 -7.99,8s3.57,8 7.99,8c3.73,0 6.84,-2.55 7.73,-6h-2.08c-0.82,2.33 -3.04,4 -5.65,4 -3.31,0 -6,-2.69 -6,-6s2.69,-6 6,-6c1.66,0 3.14,0.69 4.22,1.78L13,11h7V4l-2.35,2.35z");

    val vector: ImageVector by lazy {
        ImageVector.Builder(name, 24.dp, 24.dp, 24f, 24f)
            .addPath(PathParser().parsePathString(d).toNodes(), fill = SolidColor(Color.White))
            .build()
    }
}

@Composable
fun IcView(ic: Ic, size: Dp = 24.dp, tint: Color = Ui.text, modifier: Modifier = Modifier) =
    Icon(ic.vector, contentDescription = ic.name, tint = tint, modifier = modifier.size(size))

@Composable
fun IcButton(ic: Ic, size: Dp = 24.dp, tint: Color = Ui.text, onClick: () -> Unit) {
    Box(Modifier.size(size + 20.dp).clip(CircleShape).clickable(onClick = onClick), contentAlignment = Alignment.Center) {
        IcView(ic, size, tint)
    }
}


@Composable
fun Pill(label: String, ic: Ic? = null, filled: Boolean = false, onClick: () -> Unit) {
    Row(
        Modifier.clip(RoundedCornerShape(50)).background(if (filled) Ui.accent else Ui.raised)
            .clickable(onClick = onClick).padding(horizontal = 16.dp, vertical = 9.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        val c = if (filled) Ui.onAccent else Ui.text
        if (ic != null) { IcView(ic, 18.dp, c); Spacer(Modifier.width(6.dp)) }
        Text(label, color = c, fontSize = 14.sp, fontWeight = FontWeight.Medium)
    }
}

@Composable
fun SectionTitle(t: String) =
    Text(t, color = Ui.text, fontSize = 20.sp, fontWeight = FontWeight.Bold, modifier = Modifier.padding(start = 16.dp, top = 20.dp, bottom = 8.dp))

/** Likes changed in this session (video id → Liked/Disliked/Neutral), shown over the API's value. */
object Likes {
    val map = mutableStateMapOf<String, String>()
    /** What loaded lists said, so now playing (whose queue items carry no like) knows too. */
    val seen = HashMap<String, String>()
    fun of(s: Song) = map[s.videoId] ?: s.like ?: seen[s.videoId]
    fun toggle(s: Song) = set(s, if (of(s) == "Liked") "Neutral" else "Liked")
    fun toggleDislike(s: Song) = set(s, if (of(s) == "Disliked") "Neutral" else "Disliked")
    private fun set(s: Song, now: String) {
        if (!Lib.signedIn()) return
        val before = map[s.videoId]
        map[s.videoId] = now
        Bridge.instance.call("rate_song", JSONObject().put("video_id", s.videoId).put("like", now)) { m ->
            if (m.has("err")) {
                if (before == null) map.remove(s.videoId) else map[s.videoId] = before
                Toasts.show("Couldn't save the rating")
            }
        }
    }
}

@Composable
fun SongRow(s: Song, number: Int?, active: Boolean, extra: List<Pair<String, () -> Unit>> = emptyList(), onClick: () -> Unit) {
    var menu by remember { mutableStateOf(false) }
    Row(
        Modifier.fillMaxWidth().background(if (active) Ui.activeRow else Color.Transparent)
            .clickable(onClick = onClick).padding(start = 12.dp, end = 4.dp, top = 6.dp, bottom = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (number != null) {
            Text("$number", color = Ui.weak, fontSize = 13.sp, modifier = Modifier.width(28.dp))
        }
        Thumb(s.thumb, 48.dp, Ui.thumbShape)
        Column(Modifier.weight(1f).padding(horizontal = 12.dp)) {
            Text(s.title, color = Ui.text, fontSize = 15.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            val sub = listOfNotNull(s.artist.ifEmpty { null }, s.album).joinToString(" · ")
            Text(sub, color = Ui.weak, fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        // Narrow (big zoom): drop the duration, then move the like button into the menu.
        val w = LocalWidth.current
        if (w >= 340.dp) Text(s.duration, color = Ui.weak, fontSize = 13.sp)
        val liked = Likes.of(s) == "Liked"
        val heartInRow = w >= 300.dp
        if (heartInRow) IcButton(if (liked) Ic.HeartFilled else Ic.Heart, 20.dp, if (liked) Ui.text else Ui.weak) { Likes.toggle(s) }
        Box {
            IcButton(Ic.More, 20.dp, Ui.weak) { menu = true }
            val more = if (heartInRow) extra else listOf((if (liked) "Remove like" else "Like") to { Likes.toggle(s) }) + extra
            SongMenu(s, menu, more) { menu = false }
        }
    }
}

@Composable
fun SongMenu(s: Song, open: Boolean, extra: List<Pair<String, () -> Unit>>, onClose: () -> Unit) {
    DropdownMenu(expanded = open, onDismissRequest = onClose, containerColor = Ui.raised) {
        fun item(t: String, f: () -> Unit) = Pair(t, f)
        val items = buildList {
            add(item("Play next") { PlayerModel.playNext(listOf(s)) })
            add(item("Add to queue") { PlayerModel.append(listOf(s)) })
            add(item("Start radio") { Radio.start(s) })
            add(item("Add to playlist") { Lib.addTo(listOf(s)) })
            if (PlayerModel.snap.signedIn) add(item(if (Likes.of(s) == "Disliked") "Remove dislike" else "Dislike") { Likes.toggleDislike(s) })
            if (s.episode) add(item("Save for later") { Lib.saveForLater(s) })
            s.albumId?.let { id -> add(item(if (s.episode) "Go to podcast" else "Go to album") { Nav.go(Screen.Album(id)) }) }
            s.artistId?.let { id -> add(item("Go to artist") { Nav.go(Screen.Artist(id)) }) }
            addAll(extra)
        }
        for ((t, f) in items) {
            DropdownMenuItem(text = { Text(t, color = Ui.text) }, onClick = { onClose(); f() })
        }
    }
}

@Composable
fun Menu(open: Boolean, onClose: () -> Unit, items: List<Pair<String, () -> Unit>>) {
    DropdownMenu(open, onClose, containerColor = Ui.raised) {
        for ((t, f) in items) DropdownMenuItem(text = { Text(t, color = Ui.text) }, onClick = { onClose(); f() })
    }
}

@Composable
fun CardRow(cards: List<Card>) {
    LazyRow(contentPadding = PaddingValues(horizontal = 16.dp), horizontalArrangement = Arrangement.spacedBy(14.dp)) {
        items(cards) { c -> CardView(c) }
    }
}

@Composable
fun CardView(c: Card) {
    val shape = if (c.kind == CardKind.Artist) CircleShape else Ui.thumbShape
    Column(Modifier.width(140.dp).clickable { Nav.open(c) }) {
        Thumb(c.thumb, 140.dp, shape)
        Spacer(Modifier.height(6.dp))
        Text(c.title, color = Ui.text, fontSize = 14.sp, maxLines = 2, overflow = TextOverflow.Ellipsis)
        Text(c.subtitle, color = Ui.weak, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

@Composable
fun CardListRow(c: Card) {
    val shape = if (c.kind == CardKind.Artist) CircleShape else Ui.thumbShape
    Row(Modifier.fillMaxWidth().clickable { Nav.open(c) }.padding(start = 16.dp, end = 4.dp, top = 8.dp, bottom = 8.dp),
        verticalAlignment = Alignment.CenterVertically) {
        Thumb(c.thumb, 56.dp, shape)
        Column(Modifier.weight(1f).padding(start = 12.dp)) {
            Text(c.title, color = Ui.text, fontSize = 15.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(c.subtitle, color = Ui.weak, fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        var menu by remember { mutableStateOf(false) }
        Box {
            IcButton(Ic.More, 20.dp, Ui.weak) { menu = true }
            Menu(menu, { menu = false }, buildList {
                add("Play" to { Lib.songs(c, replacing = true) { PlayerModel.play(it, 0) } })
                add("Shuffle" to { Lib.songs(c, replacing = true) { PlayerModel.shuffle(it) } })
                add("Play next" to { Lib.songs(c) { PlayerModel.playNext(it) } })
                add("Add to queue" to { Lib.songs(c) { PlayerModel.append(it) } })
                add("Add to playlist" to { Lib.songs(c) { Lib.addTo(it) } })
            })
        }
    }
}

@Composable
fun YtTheme(content: @Composable () -> Unit) {
    // Scale the whole layout with the system font size, the way zoom does: icons, artwork,
    // spacing and bars grow together with the text instead of text squeezing into fixed boxes.
    // Display size ("screen zoom") already scales dp. Rows then adapt to LocalWidth.
    val sys = LocalDensity.current
    val scaled = Density(sys.density * sys.fontScale, 1f)
    val width = (LocalConfiguration.current.screenWidthDp / sys.fontScale).dp
    CompositionLocalProvider(LocalDensity provides scaled, LocalWidth provides width) {
        MaterialTheme(colorScheme = Ui.colors, content = content)
    }
}

/** Window width in the app's scaled dp: layouts use it to drop or fold secondary controls. */
val LocalWidth = staticCompositionLocalOf { 400.dp }
