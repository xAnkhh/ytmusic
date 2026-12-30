package app.ytmusic

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Tab
import androidx.compose.material3.PrimaryScrollableTabRow
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import org.json.JSONArray
import org.json.JSONObject

@Composable
fun TopBar(title: String, back: Boolean = true, actions: @Composable () -> Unit = {}) {
    Row(Modifier.fillMaxWidth().heightIn(min = 56.dp).padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        if (back && Nav.stack.size > 1) IcButton(Ic.Back) { Nav.back() } else Spacer(Modifier.width(12.dp))
        Text(title, color = Ui.text, fontSize = 20.sp, fontWeight = FontWeight.Bold, maxLines = 1,
            overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f).padding(start = 4.dp))
        actions()
    }
}

@Composable
fun Status(l: Load) {
    if (l.data == null && l.loading) {
        Box(Modifier.fillMaxWidth().padding(40.dp), contentAlignment = Alignment.Center) { CircularProgressIndicator(color = Ui.accent) }
    }
    val e = l.error
    if (e != null && l.data == null) {
        Text("Couldn't load this page.\n$e", color = Ui.weak, modifier = Modifier.padding(24.dp))
    }
}

// ------------------------------------------------------------------ search

@Composable
fun SearchScreen() {
    var query by remember { mutableStateOf(SearchState.query) }
    var suggestions by remember { mutableStateOf<List<String>>(emptyList()) }
    val kb = LocalSoftwareKeyboardController.current
    val focus = remember { FocusRequester() }
    fun submit(q: String) {
        if (q.isBlank()) return
        query = q
        suggestions = emptyList()
        kb?.hide()
        SearchState.run(q)
    }
    LaunchedEffect(query) {
        SearchState.query = query
        if (query.isBlank() || query == SearchState.searched) { suggestions = emptyList(); return@LaunchedEffect }
        delay(250)
        Bridge.instance.call("suggestions", JSONObject().put("q", query)) { m ->
            val a = m.optJSONArray("ok") ?: return@call
            suggestions = (0 until a.length()).map { a.getString(it) }.take(6)
        }
    }
    LazyColumn(Modifier.fillMaxSize()) {
        item {
            OutlinedTextField(
                value = query, onValueChange = { query = it }, singleLine = true,
                placeholder = { Text(if (LocalWidth.current >= 340.dp) "Search songs, albums, podcasts" else "Search",
                    color = Ui.weak, maxLines = 1, overflow = TextOverflow.Ellipsis) },
                leadingIcon = { IcView(Ic.Search, 22.dp, Ui.weak) },
                trailingIcon = { if (query.isNotEmpty()) IcButton(Ic.Close, 20.dp, Ui.weak) { query = ""; focus.requestFocus() } },
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                keyboardActions = KeyboardActions(onSearch = { submit(query) }),
                shape = RoundedCornerShape(28.dp),
                colors = OutlinedTextFieldDefaults.colors(focusedBorderColor = Ui.border, unfocusedBorderColor = Ui.border,
                    focusedContainerColor = Ui.panel, unfocusedContainerColor = Ui.panel, cursorColor = Ui.accent,
                    focusedTextColor = Ui.text, unfocusedTextColor = Ui.text),
                modifier = Modifier.fillMaxWidth().padding(12.dp).focusRequester(focus),
            )
        }
        items(suggestions) { s ->
            Row(Modifier.fillMaxWidth().clickable { submit(s) }.padding(horizontal = 20.dp, vertical = 12.dp),
                verticalAlignment = Alignment.CenterVertically) {
                IcView(Ic.Search, 18.dp, Ui.weak)
                Text(s, color = Ui.text, maxLines = 2, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(start = 16.dp))
            }
        }
        if (query.isBlank()) {
            item { HomeFeed() }
            return@LazyColumn
        }
        val r = SearchState.result
        if (SearchState.busy && r == null) item { Box(Modifier.fillMaxWidth().padding(40.dp), Alignment.Center) { CircularProgressIndicator(color = Ui.accent) } }
        SearchState.error?.let { e -> item { Text("Search failed: $e", color = Ui.weak, modifier = Modifier.padding(20.dp)) } }
        if (r != null) {
            val songs = r.optJSONArray("songs").songs()
            if (songs.isNotEmpty()) {
                item { SectionTitle("Songs") }
                itemsIndexed(songs) { i, s ->
                    SongRow(s, null, PlayerModel.snap.currentItem?.videoId == s.videoId) { PlayerModel.play(songs, i) }
                }
            }
            for ((title, key, kind) in listOf(Triple("Albums", "albums", CardKind.Album), Triple("Artists", "artists", CardKind.Artist),
                Triple("Playlists", "playlists", CardKind.Playlist), Triple("Podcasts", "podcasts", CardKind.Playlist))) {
                val cards = r.optJSONArray(key).cards(kind)
                if (cards.isNotEmpty()) {
                    item { SectionTitle(title) }
                    item { CardRow(cards) }
                }
            }
            val episodes = r.optJSONArray("episodes").songs()
            if (episodes.isNotEmpty()) {
                item { SectionTitle("Episodes") }
                itemsIndexed(episodes) { i, s ->
                    SongRow(s, null, PlayerModel.snap.currentItem?.videoId == s.videoId) { PlayerModel.play(episodes, i) }
                }
            }
            item { Spacer(Modifier.height(24.dp)) }
        }
    }
}

/** Survives leaving the Search tab. */
object SearchState {
    var query = ""
    var searched = ""
    var result by mutableStateOf<JSONObject?>(null)
    var busy by mutableStateOf(false)
    var error by mutableStateOf<String?>(null)
    private var seq = 0

    fun run(q: String) {
        val my = ++seq
        searched = q
        busy = true
        error = null
        result = null
        Bridge.instance.call("search_all", JSONObject().put("q", q)) { m ->
            if (my != seq) return@call
            busy = false
            if (m.has("ok")) result = m.getJSONObject("ok") else error = m.optString("err")
        }
    }
}

// ------------------------------------------------------------------ library

@Composable
fun LibraryScreen() {
    var tab by remember { mutableIntStateOf(LibraryState.tab) }
    Column(Modifier.fillMaxSize()) {
        if (!SignedInHeader("Library")) return
        val tabs = listOf("Podcasts", "Albums", "Artists", "History")
        PrimaryScrollableTabRow(selectedTabIndex = tab, containerColor = Ui.bg, contentColor = Ui.text, edgePadding = 8.dp) {
            tabs.forEachIndexed { i, t ->
                Tab(selected = tab == i, onClick = { tab = i; LibraryState.tab = i }, text = { Text(t) },
                    selectedContentColor = Ui.text, unselectedContentColor = Ui.weak)
            }
        }
        when (tab) {
            0 -> CardList("library_podcasts", CardKind.Playlist)
            1 -> CardList("library_albums", CardKind.Album)
            2 -> CardList("library_artists", CardKind.Artist)
            else -> History()
        }
    }
}

/** Title row with the account; explains signing in when signed out (then returns false). */
@Composable
fun SignedInHeader(title: String): Boolean {
    val signedIn = PlayerModel.snap.signedIn
    AccountRow(title, signedIn)
    if (!signedIn) Text("Sign in to see your playlists, liked songs, albums and history, and to play at your account's quality (256 kbps with Premium).",
        color = Ui.weak, modifier = Modifier.padding(20.dp))
    return signedIn
}

@Composable
fun PlaylistsScreen() {
    Column(Modifier.fillMaxSize()) {
        if (!SignedInHeader("Playlists")) return
        Box(Modifier.padding(start = 16.dp, top = 4.dp, bottom = 8.dp)) {
            Pill("New playlist", Ic.Plus) { Dialogs.newPlaylist = true }
        }
        CardList("library_playlists", CardKind.Playlist, liked = true)
    }
}

object LibraryState { var tab = 0 }

object Account {
    var name by mutableStateOf<String?>(null)
    var premium by mutableStateOf<Boolean?>(null)
    var checkedFor by mutableStateOf<Boolean?>(null)
    fun check() {
        Bridge.instance.call("account") { m ->
            val o = m.optJSONObject("ok") ?: return@call
            name = o.str("name")
            premium = o.optBoolean("premium")
        }
    }
}

@Composable
fun AccountRow(title: String, signedIn: Boolean) {
    var menu by remember { mutableStateOf(false) }
    var confirm by remember { mutableStateOf(false) }
    LaunchedEffect(signedIn) {
        if (Account.checkedFor != signedIn) { Account.checkedFor = signedIn; if (signedIn) Account.check() else { Account.name = null; Account.premium = null } }
    }
    Row(Modifier.fillMaxWidth().padding(start = 16.dp, end = 4.dp, top = 8.dp, bottom = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(title, color = Ui.text, fontSize = 24.sp, fontWeight = FontWeight.Bold, maxLines = 1)
        Spacer(Modifier.weight(1f).width(12.dp))
        if (!signedIn) {
            Pill("Sign in", filled = true) { Nav.go(Screen.SignIn) }
        } else {
            Column(Modifier.weight(1f, fill = false).padding(start = 12.dp), horizontalAlignment = Alignment.End) {
                Text(Account.name ?: "Signed in", color = Ui.text, fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Text(when (Account.premium) { true -> "Premium"; false -> "Free account"; null -> "Checking…" }, color = Ui.weak, fontSize = 12.sp)
            }
        }
        Box {
            IcButton(Ic.More, 22.dp, Ui.weak) { menu = true }
            Menu(menu, { menu = false }, buildList {
                add("Reload" to { Lib.version++ })
                for (p in PALETTES) add(("Theme: " + p.name + if (Ui.theme == p) "  ✓" else "") to { Ui.pick(p) })
                if (signedIn) add("Sign out" to { confirm = true })
            })
        }
    }
    if (confirm) {
        AlertDialog(onDismissRequest = { confirm = false }, containerColor = Ui.panel,
            title = { Text("Sign out?", color = Ui.text) },
            text = { Text("This deletes the saved sign-in and the cached pages from this phone. Your YouTube account itself isn't changed.", color = Ui.weak) },
            confirmButton = { TextButton({ confirm = false; SignOut.run() }) { Text("Sign out", color = Ui.text) } },
            dismissButton = { TextButton({ confirm = false }) { Text("Cancel", color = Ui.weak) } })
    }
}

object SignOut {
    fun run() {
        Core.signOut()
        Cookies.clearAll()
        KeyBox.delete()
        Account.name = null
        Account.premium = null
        Toasts.show("Signed out")
    }
}

@Composable
fun CardList(method: String, kind: CardKind, liked: Boolean = false) {
    val l = rememberCall(method, version = Lib.version)
    val cards = (l.data as? JSONArray).cards(kind).filter { !it.liked }
    LazyColumn(Modifier.fillMaxSize()) {
        if (liked) item { CardListRow(Card(CardKind.Playlist, "LM", "Liked music", "Auto playlist", null)) }
        item { Status(l) }
        items(cards) { CardListRow(it) }
        if (!l.loading && cards.isEmpty() && l.error == null) item { Text("Nothing here yet.", color = Ui.weak, modifier = Modifier.padding(20.dp)) }
    }
}

@Composable
fun History() {
    val l = rememberCall("history", version = Lib.version)
    val groups = (l.data as? JSONArray).objects()
    LazyColumn(Modifier.fillMaxSize()) {
        item { Status(l) }
        for (g in groups) {
            val songs = g.optJSONArray("songs").songs()
            item { SectionTitle(g.optString("period")) }
            itemsIndexed(songs) { i, s -> SongRow(s, null, PlayerModel.snap.currentItem?.videoId == s.videoId) { PlayerModel.play(songs, i) } }
        }
    }
}

// ------------------------------------------------------------------ album / artist / playlist

@Composable
fun Header(thumb: String?, title: String, lines: List<String>, round: Boolean = false, pills: @Composable () -> Unit) {
    Column(Modifier.fillMaxWidth().padding(16.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        Thumb(thumb?.let { bigThumb(it) }, minOf(200.dp, LocalWidth.current * 0.6f), if (round) CircleShape else Ui.thumbShape)
        Spacer(Modifier.height(14.dp))
        Text(title, color = Ui.text, fontSize = 24.sp, fontWeight = FontWeight.Bold, maxLines = 2, overflow = TextOverflow.Ellipsis, textAlign = TextAlign.Center)
        for (t in lines.filter { it.isNotBlank() }) Text(t, color = Ui.weak, fontSize = 14.sp, maxLines = 2, overflow = TextOverflow.Ellipsis, textAlign = TextAlign.Center)
        Spacer(Modifier.height(14.dp))
        // Wraps onto a second line when zoomed in instead of running off the edge.
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally), verticalArrangement = Arrangement.spacedBy(8.dp)) { pills() }
    }
}

/** Google image URLs carry their size ("=w60-h60-…"); ask for a bigger one for headers. */
fun bigThumb(url: String, px: Int = 544): String = url.replace(Regex("=w\\d+-h\\d+"), "=w$px-h$px")

@Composable
fun SongList(songs: List<Song>, numbered: Boolean, scope: LazyListScope.() -> Unit = {}, header: @Composable () -> Unit,
             extra: (Int, Song) -> List<Pair<String, () -> Unit>> = { _, _ -> emptyList() }) {
    val cur = PlayerModel.snap.currentItem?.videoId
    LazyColumn(Modifier.fillMaxSize()) {
        item { header() }
        itemsIndexed(songs) { i, s -> SongRow(s, if (numbered) i + 1 else null, cur == s.videoId, extra(i, s)) { PlayerModel.play(songs, i) } }
        scope()
        item { Spacer(Modifier.height(24.dp)) }
    }
}

@Composable
fun AlbumScreen(id: String) {
    var version by remember { mutableIntStateOf(0) }
    val l = rememberCall("album", JSONObject().put("id", id), key = "album/$id", version = version)
    val o = l.data as? JSONObject
    var saved by remember(o) { mutableStateOf(o?.optBoolean("in_library") ?: false) }
    Column(Modifier.fillMaxSize()) {
        TopBar(o?.optString("title") ?: "")
        if (o == null) { Status(l); return }
        val songs = o.optJSONArray("tracks").songs()
        SongList(songs, numbered = true, header = {
            Header(o.str("thumb"), o.optString("title"), listOf(o.optString("artist"), o.optString("info"))) {
                Pill("Play", Ic.Play, filled = true) { PlayerModel.play(songs, 0) }
                Pill("Shuffle", Ic.Shuffle) { PlayerModel.shuffle(songs) }
                o.str("playlist_id")?.let { pl -> SavePill(saved) { saved = it; Lib.save(pl, it) { saved = !it } } }
                Pill("Add to playlist", Ic.PlaylistAdd) { Lib.addTo(songs) }
                MorePill(listOfNotNull(
                    "Play next" to { PlayerModel.playNext(songs) },
                    "Add to queue" to { PlayerModel.append(songs) },
                    songs.firstOrNull()?.let { f -> "Start radio" to { Radio.start(f) } },
                    o.str("artist_id")?.let { a -> "Go to artist" to { Nav.go(Screen.Artist(a)) } },
                    "Reload" to { version++ },
                ))
            }
        })
    }
}

@Composable
fun MorePill(items: List<Pair<String, () -> Unit>>) {
    var open by remember { mutableStateOf(false) }
    Box {
        Box(Modifier.clip(CircleShape).background(Ui.raised).clickable { open = true }.padding(8.dp)) { IcView(Ic.More, 20.dp) }
        Menu(open, { open = false }, items)
    }
}

@Composable
fun SavePill(saved: Boolean, onChange: (Boolean) -> Unit) {
    if (PlayerModel.snap.signedIn) Pill(if (saved) "Saved" else "Save", if (saved) Ic.Check else Ic.Plus) { onChange(!saved) }
}

@Composable
fun ArtistScreen(id: String) {
    var version by remember { mutableIntStateOf(0) }
    val l = rememberCall("artist", JSONObject().put("id", id), key = "artist/$id", version = version)
    val o = l.data as? JSONObject
    var subscribed by remember(o) { mutableStateOf(o?.optBoolean("subscribed") ?: false) }
    Column(Modifier.fillMaxSize()) {
        TopBar(o?.optString("name") ?: "")
        if (o == null) { Status(l); return }
        val songs = o.optJSONArray("songs").songs()
        SongList(songs, numbered = false, header = {
            Header(o.str("thumb"), o.optString("name"), listOf(o.optString("info")), round = true) {
                if (songs.isNotEmpty()) Pill("Play", Ic.Play, filled = true) { PlayerModel.play(songs, 0) }
                Pill("Shuffle", Ic.Shuffle) { PlayerModel.shuffle(songs) }
                songs.firstOrNull()?.let { first -> Pill("Radio", Ic.Radio) { Radio.start(first) } }
                if (PlayerModel.snap.signedIn) Pill(if (subscribed) "Subscribed" else "Subscribe", if (subscribed) Ic.Check else Ic.Plus) {
                    val on = !subscribed
                    subscribed = on
                    Bridge.instance.call("subscribe_artist", JSONObject().put("id", id).put("on", on)) { m ->
                        if (m.has("err")) { subscribed = !on; Toasts.show("Couldn't change the subscription") }
                        else if (m.has("ok")) Lib.version++
                    }
                }
                MorePill(listOf("Add songs to queue" to { PlayerModel.append(songs) }, "Add songs to playlist" to { Lib.addTo(songs) }, "Reload" to { version++ }))
            }
            if (songs.isNotEmpty()) Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.Bottom) {
                Box(Modifier.weight(1f)) { SectionTitle("Songs") }
                o.str("songs_playlist")?.let { p -> TextButton({ Nav.go(Screen.Playlist(p)) }) { Text("Show all", color = Ui.weak) } }
            }
        }, scope = {
            for ((title, key, kind) in listOf(Triple("Albums", "albums", CardKind.Album), Triple("Singles", "singles", CardKind.Album),
                Triple("Fans also like", "related", CardKind.Artist))) {
                val cards = o.optJSONArray(key).cards(kind)
                if (cards.isNotEmpty()) {
                    item { SectionTitle(title) }
                    item { CardRow(cards) }
                }
            }
        })
    }
}

@Composable
fun PlaylistScreen(id: String?, liked: Boolean = false) {
    var version by remember { mutableIntStateOf(0) }
    val l = if (liked) rememberCall("liked", key = "liked", version = version)
    else rememberCall("playlist", JSONObject().put("id", id), key = "playlist/$id", version = version)
    val o = l.data as? JSONObject
    val signedIn = PlayerModel.snap.signedIn
    if (liked && !signedIn) { Column { SignedInHeader("Liked music") }; return }
    // The library list says whether this playlist is saved, and names mixes (which have no header).
    val mine = if (signedIn && !liked) (rememberCall("library_playlists", version = Lib.version).data as? JSONArray).cards(CardKind.Playlist) else emptyList()
    val known = mine.find { it.id == o?.optString("id") }
    val inLibrary = if (o != null && !o.isNull("saved")) o.optBoolean("saved") else known != null
    var saved by remember(inLibrary) { mutableStateOf(inLibrary) }
    var rename by remember { mutableStateOf(false) }
    var delete by remember { mutableStateOf(false) }
    Column(Modifier.fillMaxSize()) {
        val title = known?.title?.takeIf { o?.optString("title") == "Playlist" } ?: o?.optString("title") ?: if (liked) "Liked music" else ""
        TopBar(title)
        if (o == null) { Status(l); return }
        val songs = o.optJSONArray("tracks").songs()
        if (o.optBoolean("partial")) {
            Text(if (l.loading) "Loading all tracks…" else "Could not load all tracks.", color = Ui.weak, modifier = Modifier.padding(16.dp))
            if (!l.loading) Pill("Retry") { version++ }
            return
        }
        val pid = o.optString("id")
        val owned = o.optBoolean("owned")
        // Auto-generated mixes (My Supermix etc.) change on YouTube's side: offer a refresh.
        val mix = pid.startsWith("RD")
        SongList(songs, numbered = false, header = {
            Header(o.str("thumb") ?: songs.firstOrNull()?.thumb, title, listOf(o.optString("author"), o.optString("info"))) {
                Pill("Play", Ic.Play, filled = true) { PlayerModel.play(songs, 0) }
                Pill("Shuffle", Ic.Shuffle) { PlayerModel.shuffle(songs) }
                if (mix) Pill(if (l.loading) "Refreshing…" else "Refresh", Ic.Reload) { if (!l.loading) version++ }
                if (!owned && !liked && pid.isNotEmpty() && pid != "RDPN" && pid != "SE") SavePill(saved) { saved = it; Lib.save(pid, it) { saved = !it } }
                if (owned && !liked) {
                    Pill("Rename") { rename = true }
                    Pill("Delete") { delete = true }
                }
                MorePill(listOfNotNull(
                    "Play next" to { PlayerModel.playNext(songs) },
                    "Add to queue" to { PlayerModel.append(songs) },
                    "Add to playlist" to { Lib.addTo(songs) },
                    songs.firstOrNull()?.let { f -> "Start radio" to { Radio.start(f) } },
                    "Reload" to { version++ },
                ))
            }
            if (l.stale && l.loading) Text("Updating…", color = Ui.weak, fontSize = 12.sp, modifier = Modifier.padding(start = 16.dp))
        }, extra = { _, s ->
            if ((owned || pid == "SE") && !liked) listOf("Remove from playlist" to {
                Bridge.instance.call("remove_from_playlist", JSONObject().put("id", pid).put("video_id", s.videoId)) { m ->
                    if (m.has("ok")) { Toasts.show("Removed"); version++ } else if (m.has("err")) Toasts.show("Couldn't remove it")
                }
            }) else emptyList()
        })
    }
    if (rename && o != null) {
        TextDialog("Rename playlist", o.optString("title"), "Rename", { rename = false }) { t ->
            Bridge.instance.call("rename_playlist", JSONObject().put("id", o.optString("id")).put("title", t)) { m ->
                if (m.has("ok")) { version++; Lib.version++ } else if (m.has("err")) Toasts.show("Couldn't rename it")
            }
        }
    }
    if (delete && o != null) {
        AlertDialog(onDismissRequest = { delete = false }, containerColor = Ui.panel,
            title = { Text("Delete \"${o.optString("title")}\"?", color = Ui.text) },
            text = { Text("The playlist is deleted from your YouTube account.", color = Ui.weak) },
            confirmButton = { TextButton({
                delete = false
                Bridge.instance.call("delete_playlist", JSONObject().put("id", o.optString("id"))) { m ->
                    if (m.has("ok")) { Lib.version++; Toasts.show("Deleted"); if (Nav.top == Screen.Playlist(id ?: "")) Nav.back() } else if (m.has("err")) Toasts.show("Couldn't delete it")
                }
            }) { Text("Delete", color = Ui.text) } },
            dismissButton = { TextButton({ delete = false }) { Text("Cancel", color = Ui.weak) } })
    }
}

@Composable
fun TextDialog(title: String, initial: String, ok: String, onClose: () -> Unit, onOk: (String) -> Unit) {
    var t by remember { mutableStateOf(initial) }
    AlertDialog(onDismissRequest = onClose, containerColor = Ui.panel,
        title = { Text(title, color = Ui.text) },
        text = { OutlinedTextField(t, { t = it }, singleLine = true,
            colors = OutlinedTextFieldDefaults.colors(focusedTextColor = Ui.text, unfocusedTextColor = Ui.text,
                focusedBorderColor = Ui.accent, unfocusedBorderColor = Ui.border, cursorColor = Ui.accent)) },
        confirmButton = { TextButton({ if (t.isNotBlank()) { onClose(); onOk(t.trim()) } }) { Text(ok, color = Ui.text) } },
        dismissButton = { TextButton(onClose) { Text("Cancel", color = Ui.weak) } })
}

/** "Add to playlist": pick one of your playlists, or make a new one. */
@Composable
fun AddToPlaylistDialog(songs: List<Song>) {
    var create by remember { mutableStateOf(false) }
    val ids = JSONArray().apply { songs.forEach { put(it.videoId) } }
    if (create) {
        TextDialog("New playlist", "", "Create", { create = false; Dialogs.addToPlaylist = null }) { Lib.create(it, songs) }
        return
    }
    val l = rememberCall("library_playlists", version = Lib.version)
    // Liked music, saved episodes and auto mixes can't take songs.
    val cards = (l.data as? JSONArray).cards(CardKind.Playlist).filter { !it.liked && it.id != "SE" && !it.id.startsWith("RD") }
    AlertDialog(onDismissRequest = { Dialogs.addToPlaylist = null }, containerColor = Ui.panel,
        title = { Text("Add to playlist", color = Ui.text) },
        text = {
            LazyColumn(Modifier.heightIn(max = 360.dp)) {
                item {
                    Row(Modifier.fillMaxWidth().clickable { create = true }.padding(vertical = 10.dp)) { Text("+  New playlist", color = Ui.text) }
                }
                item { Status(l) }
                items(cards) { c ->
                    Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(6.dp)).clickable {
                        Dialogs.addToPlaylist = null
                        Bridge.instance.call("add_to_playlist", JSONObject().put("id", c.id).put("video_ids", ids)) { m ->
                            Toasts.show(if (m.has("ok")) "Added to ${c.title}" else m.optString("err", "Check the playlist before retrying"))
                        }
                    }.padding(vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                        Thumb(c.thumb, 40.dp, Ui.thumbShape)
                        Text(c.title, color = Ui.text, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(start = 12.dp))
                    }
                }
            }
        },
        confirmButton = { TextButton({ Dialogs.addToPlaylist = null }) { Text("Cancel", color = Ui.weak) } })
}

@Composable
private fun HomeFeed() {
    val snap = PlayerModel.snap
    Column(Modifier.fillMaxWidth().padding(12.dp)) {
        SectionTitle("Home")
        Handoff()
        for ((label, code) in snap.episodes) {
            Text(label, color = Ui.text, modifier = Modifier.fillMaxWidth().clickable { transfer(code) }.padding(10.dp))
        }
        if (!snap.signedIn) return@Column
        val mixes = (rememberCall("library_playlists", version = Lib.version).data as? JSONArray)
            .cards(CardKind.Playlist).filter { it.id.startsWith("RD") }.take(6)
        if (mixes.isNotEmpty()) SectionTitle("Your mixes")
        for (mix in mixes) Pill(mix.title) { Nav.open(mix) }
        val history = rememberCall("history", version = Lib.version)
        val songs = (history.data as? JSONArray).objects().flatMap { it.optJSONArray("songs").songs() }.take(8)
        Status(history)
        if (songs.isNotEmpty()) {
            SectionTitle("Quick picks")
            for (s in songs.distinctBy { it.artist }.take(3)) Pill("Radio · " + s.artist) { Radio.start(s) }
            SectionTitle("Recently played")
            songs.forEachIndexed { i, s -> SongRow(s, null, snap.currentItem?.videoId == s.videoId) { PlayerModel.play(songs, i) } }
        }
    }
}

fun transfer(code: String) {
    Radio.invalidate()
    Bridge.instance.call("handoff", JSONObject().put("code", code)) { m ->
        if (m.has("err")) Toasts.show("Invalid resume code")
    }
}

@Composable
fun Handoff() {
    var code by remember { mutableStateOf("") }
    OutlinedTextField(value = code, onValueChange = { code = it.take(40) }, singleLine = true,
        label = { Text("Paste resume code", color = Ui.weak) },
        trailingIcon = { if (code.isNotBlank()) Pill("Resume") { transfer(code) } },
        colors = androidx.compose.material3.OutlinedTextFieldDefaults.colors(focusedTextColor = Ui.text, unfocusedTextColor = Ui.text))
}
