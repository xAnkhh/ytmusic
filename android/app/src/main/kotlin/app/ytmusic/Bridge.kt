package app.ytmusic

import android.app.Application
import android.os.Handler
import android.os.Looper
import org.json.JSONObject
import java.io.File
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicLong

/**
 * Kotlin side of the JNI bridge. Rust calls the public methods below by name (kept by
 * proguard-rules.pro); everything else in the app talks to Rust through [call] and [Core].
 */
class Bridge private constructor(private val app: Application) {
    private val main = Handler(Looper.getMainLooper())
    private val nextId = AtomicLong(1)
    private val pending = ConcurrentHashMap<Long, (JSONObject) -> Unit>()
    val playerListeners = CopyOnWriteArrayList<() -> Unit>()

    /**
     * Start an API call. [onMsg] runs on the main thread for each message:
     * `cached` / `partial` (0..n times), then `ok` or `err` (last).
     */
    fun call(method: String, args: JSONObject = JSONObject(), onMsg: (JSONObject) -> Unit): Long {
        val id = nextId.getAndIncrement()
        pending[id] = onMsg
        Core.call(id, method, args.toString())
        return id
    }

    fun cancel(id: Long) {
        pending.remove(id)
    }

    fun player(cmd: JSONObject) {
        if (cmd.optString("cmd") in listOf("set_queue", "jump", "next", "prev", "stop")) Radio.invalidate()
        Core.player(cmd.toString())
    }
    fun player(cmd: String) = player(JSONObject().put("cmd", cmd))

    // ------------------------------------------------------------ called from Rust

    fun onResult(id: Long, json: String) {
        val o = try { JSONObject(json) } catch (e: Exception) { return }
        val last = o.has("ok") || o.has("err")
        main.post { (if (last) pending.remove(id) else pending[id])?.invoke(o) }
    }

    fun onPlayer() {
        main.post { playerListeners.forEach { it() } }
    }

    fun encrypt(data: ByteArray): ByteArray? = try { KeyBox.encrypt(data) } catch (e: Exception) { null }

    fun decrypt(data: ByteArray): ByteArray? = try { KeyBox.decrypt(data) } catch (e: Exception) { null }

    /** Blocking (called from a Rust worker thread, never the main thread). */
    fun refreshCookies(): String? = Cookies.refreshBlocking(app)

    companion object {
        lateinit var instance: Bridge
            private set

        fun install(app: Application) {
            instance = Bridge(app)
            Core.init(File(app.filesDir, "config").path, File(app.filesDir, "data").path, instance, app)
        }
    }
}
