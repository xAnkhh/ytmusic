package app.ytmusic

import androidx.core.view.WindowCompat
import androidx.compose.runtime.SideEffect
import android.content.ComponentName
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.media3.session.MediaController
import androidx.media3.session.SessionToken
import com.google.common.util.concurrent.ListenableFuture

class MainActivity : ComponentActivity() {
    private var controller: ListenableFuture<MediaController>? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        Toasts.ctx = applicationContext
        Images.init(applicationContext)
        Ui.load(applicationContext)
        PlayerModel.start()
        setContent {
            // Status bar icons must contrast with the app's theme, not the system's.
            val light = !Ui.theme.dark
            SideEffect {
                WindowCompat.getInsetsController(window, window.decorView).apply {
                    isAppearanceLightStatusBars = light
                    isAppearanceLightNavigationBars = light
                }
            }
            YtTheme { Root() }
        }
    }

    override fun onStart() {
        super.onStart()
        // Connecting a controller starts the media session service, so playback can carry on
        // in the background with notification / lock-screen controls.
        controller = MediaController.Builder(this, SessionToken(this, ComponentName(this, PlaybackService::class.java))).buildAsync()
    }

    override fun onStop() {
        controller?.let { MediaController.releaseFuture(it) }
        controller = null
        super.onStop()
    }
}

@Composable
fun Root() {
    val top = Nav.top
    BackHandler(enabled = Nav.stack.size > 1) { Nav.back() }
    val snap = PlayerModel.snap
    LaunchedEffect(snap.noticeSeq) { snap.notice?.let { Toasts.show(it) } }
    Column(Modifier.fillMaxSize().background(Ui.bg).windowInsetsPadding(WindowInsets.safeDrawing)) {
        Box(Modifier.weight(1f)) {
            when (top) {
                Screen.Search -> SearchScreen()
                Screen.Library -> LibraryScreen()
                Screen.Playlists -> PlaylistsScreen()
                Screen.NowPlaying -> NowPlayingScreen()
                Screen.SignIn -> SignInScreen()
                Screen.Liked -> PlaylistScreen(null, liked = true)
                is Screen.Album -> AlbumScreen(top.id)
                is Screen.Artist -> ArtistScreen(top.id)
                is Screen.Playlist -> PlaylistScreen(top.id)
            }
        }
        if (top != Screen.NowPlaying && top != Screen.SignIn) {
            MiniPlayer()
            BottomTabs(top)
        }
    }
    Dialogs.addToPlaylist?.let { AddToPlaylistDialog(it) }
    if (Dialogs.newPlaylist) TextDialog("New playlist", "", "Create", { Dialogs.newPlaylist = false }) { Lib.create(it) }
}

@Composable
fun BottomTabs(top: Screen) {
    val root = Nav.stack.first()
    Row(Modifier.fillMaxWidth().background(Ui.panel)) {
        for ((label, ic, s) in listOf(
            Triple("Search", Ic.Search, Screen.Search), Triple("Playlists", Ic.Queue, Screen.Playlists),
            Triple("Liked", Ic.Heart, Screen.Liked), Triple("Library", Ic.Library, Screen.Library))) {
            val on = root == s
            Column(Modifier.weight(1f).clickable { Nav.tab(s) }.padding(vertical = 8.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                IcView(ic, 24.dp, if (on) Ui.text else Ui.weak)
                Text(label, color = if (on) Ui.text else Ui.weak, fontSize = 12.sp, maxLines = 1)
            }
        }
    }
}
