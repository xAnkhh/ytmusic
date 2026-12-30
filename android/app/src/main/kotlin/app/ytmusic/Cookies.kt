package app.ytmusic

import android.annotation.SuppressLint
import android.content.Context
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.webkit.CookieManager
import android.webkit.WebView
import android.webkit.WebViewClient
import org.json.JSONArray
import org.json.JSONObject
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/**
 * Cookies from the system WebView (sign-in and quiet refresh only; see SignIn.kt, Android
 * exception). Values are handed straight to Rust and never logged.
 */
object Cookies {
    const val SIGN_IN_URL = "https://accounts.google.com/ServiceLogin?continue=https%3A%2F%2Fmusic.youtube.com"
    private val URLS = listOf(
        "https://music.youtube.com/",
        "https://www.youtube.com/",
        "https://accounts.google.com/",
        "https://www.google.com/",
    )

    /**
     * CookieManager only gives "name=value" pairs per URL, so the domain is the site's
     * (".youtube.com" / ".google.com"), host-only for `__Host-` cookies.
     */
    fun collect(): JSONArray {
        val cm = CookieManager.getInstance()
        cm.flush()
        val seen = HashSet<String>()
        val out = JSONArray()
        for (u in URLS) {
            val host = Uri.parse(u).host ?: continue
            val site = if (host.endsWith("youtube.com")) ".youtube.com" else ".google.com"
            val header = cm.getCookie(u) ?: continue
            for (part in header.split(';')) {
                val i = part.indexOf('=')
                if (i <= 0) continue
                val name = part.substring(0, i).trim()
                val value = part.substring(i + 1).trim()
                val domain = if (name.startsWith("__Host-")) host else site
                if (!seen.add("$name@$domain")) continue
                out.put(
                    JSONObject().put("name", name).put("value", value).put("domain", domain)
                        .put("path", "/").put("secure", true)
                )
            }
        }
        return out
    }

    fun hasSapisid(a: JSONArray): Boolean =
        (0 until a.length()).any { a.getJSONObject(it).optString("name") == "SAPISID" }

    /**
     * Load music.youtube.com in an invisible WebView (the page rotates the session cookies),
     * read the cookies, destroy the WebView. Called from a Rust worker thread.
     */
    @SuppressLint("SetJavaScriptEnabled")
    fun refreshBlocking(ctx: Context): String? {
        val main = Handler(Looper.getMainLooper())
        val done = CountDownLatch(1)
        var result: String? = null
        main.post {
            val wv = WebView(ctx.applicationContext)
            var finished = false
            fun finish() {
                if (finished) return
                finished = true
                val c = collect()
                result = if (hasSapisid(c)) c.toString() else null
                wv.stopLoading()
                wv.destroy()
                done.countDown()
            }
            wv.settings.javaScriptEnabled = true
            wv.settings.domStorageEnabled = true
            wv.webViewClient = object : WebViewClient() {
                override fun onPageFinished(view: WebView, url: String) {
                    // Give the page's scripts a moment to rotate cookies.
                    if (url.startsWith("https://music.youtube.com")) main.postDelayed({ finish() }, 3000)
                }
            }
            main.postDelayed({ finish() }, 30_000)
            wv.loadUrl("https://music.youtube.com/")
        }
        done.await(40, TimeUnit.SECONDS)
        return result
    }

    fun clearAll() {
        CookieManager.getInstance().removeAllCookies(null)
        CookieManager.getInstance().flush()
    }
}
