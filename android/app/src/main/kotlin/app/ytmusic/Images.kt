package app.ytmusic

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.util.LruCache
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest

/**
 * Album art: fetched at (about) the displayed size, a small memory LRU and a capped disk cache.
 * Album art is the easiest way to blow the RAM budget, so the memory cache is 12 MB.
 */
object Images {
    private val mem = object : LruCache<String, ImageBitmap>(12 * 1024 * 1024) {
        override fun sizeOf(key: String, value: ImageBitmap) = value.width * value.height * 4
    }
    private lateinit var dir: File
    private const val DISK_CAP = 48L * 1024 * 1024

    fun init(ctx: Context) {
        dir = File(ctx.cacheDir, "thumbs").apply { mkdirs() }
    }

    fun cached(url: String, px: Int): ImageBitmap? = mem.get("$px|$url")

    /** Blocking; call off the main thread. */
    fun load(url: String, px: Int): ImageBitmap? {
        val key = "$px|$url"
        mem.get(key)?.let { return it }
        val name = MessageDigest.getInstance("SHA-1").digest(url.toByteArray()).joinToString("") { "%02x".format(it) }
        val f = File(dir, name)
        val bytes = if (f.exists()) {
            f.setLastModified(System.currentTimeMillis())
            f.readBytes()
        } else {
            val b = fetch(url) ?: return null
            runCatching { f.writeBytes(b); prune() }
            b
        }
        val bmp = decode(bytes, px) ?: return null
        return bmp.asImageBitmap().also { mem.put(key, it) }
    }

    private fun fetch(url: String): ByteArray? = try {
        val c = URL(url).openConnection() as HttpURLConnection
        c.connectTimeout = 10_000
        c.readTimeout = 15_000
        c.inputStream.use { it.readBytes() }.also { c.disconnect() }
    } catch (e: Exception) { null }

    private fun decode(b: ByteArray, px: Int): Bitmap? {
        val o = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(b, 0, b.size, o)
        var sample = 1
        while (o.outWidth / (sample * 2) >= px && o.outHeight / (sample * 2) >= px) sample *= 2
        val bmp = BitmapFactory.decodeByteArray(b, 0, b.size, BitmapFactory.Options().apply {
            inSampleSize = sample
            inPreferredConfig = Bitmap.Config.ARGB_8888
        }) ?: return null
        return if (bmp.width > px * 3 / 2) Bitmap.createScaledBitmap(bmp, px, px * bmp.height / bmp.width, true) else bmp
    }

    private fun prune() {
        val files = dir.listFiles() ?: return
        var total = files.sumOf { it.length() }
        if (total <= DISK_CAP) return
        for (f in files.sortedBy { it.lastModified() }) {
            total -= f.length()
            f.delete()
            if (total <= DISK_CAP * 3 / 4) break
        }
    }
}

/** A thumbnail of [size], or a plain grey square while loading / when there is none. */
@Composable
fun Thumb(url: String?, size: Dp, shape: Shape, modifier: Modifier = Modifier) {
    val px = with(LocalDensity.current) { size.roundToPx() }
    var img by remember(url, px) { mutableStateOf(url?.let { Images.cached(it, px) }) }
    if (url != null && img == null) {
        LaunchedEffect(url, px) { img = withContext(Dispatchers.IO) { Images.load(url, px) } }
    }
    val m = modifier.size(size).clip(shape)
    val i = img
    if (i != null) {
        Image(i, contentDescription = null, contentScale = ContentScale.Crop, modifier = m)
    } else {
        Box(m.background(Ui.raised))
    }
}
