package app.ytmusic

import android.annotation.SuppressLint
import android.webkit.CookieManager
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView

/**
 * One-time Google sign-in in the system WebView:
 * the WebView's own user agent, no script injection. When it lands on music.youtube.com
 * with a SAPISID cookie, the cookies go to Rust (encrypted with the Keystore key) and the
 * WebView is destroyed.
 */
@SuppressLint("SetJavaScriptEnabled")
@Composable
fun SignInScreen() {
    var status by remember { mutableStateOf("Sign in with your Google account. This page closes by itself when you're done.") }
    var finished by remember { mutableStateOf(false) }
    var web: WebView? by remember { mutableStateOf(null) }

    fun tryFinish(): Boolean {
        if (finished) return true
        val c = Cookies.collect()
        if (!Cookies.hasSapisid(c)) return false
        finished = true
        if (Core.signIn(c.toString())) {
            Account.checkedFor = null
            Toasts.show("Signed in")
            Nav.back()
        } else {
            status = "Couldn't save the sign-in. Please try again."
            finished = false
        }
        return true
    }

    Column(Modifier.fillMaxSize()) {
        TopBar("Sign in") {
            Pill("Done") { if (!tryFinish()) status = "Not signed in yet: finish signing in on the page below." }
        }
        Text(status, color = Ui.weak, fontSize = 13.sp, modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp))
        AndroidView(
            modifier = Modifier.fillMaxSize(),
            factory = { ctx ->
                WebView(ctx).apply {
                    settings.javaScriptEnabled = true
                    settings.domStorageEnabled = true
                    CookieManager.getInstance().setAcceptCookie(true)
                    CookieManager.getInstance().setAcceptThirdPartyCookies(this, true)
                    webViewClient = object : WebViewClient() {
                        override fun onPageFinished(view: WebView, url: String) {
                            if (url.startsWith("https://music.youtube.com")) tryFinish()
                        }
                    }
                    loadUrl(Cookies.SIGN_IN_URL)
                    web = this
                }
            },
        )
    }
    DisposableEffect(Unit) {
        onDispose { web?.run { stopLoading(); destroy() } }
    }
}
