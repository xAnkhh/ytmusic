package app.ytmusic

/** The Rust core (android/rust, libytmusic_android.so). All data crosses as JSON. */
object Core {
    init {
        System.loadLibrary("ytmusic_android")
    }

    @JvmStatic external fun init(configDir: String, localDir: String, bridge: Bridge, context: android.content.Context)
    /** Async; answers arrive in [Bridge.onResult]. */
    @JvmStatic external fun call(id: Long, method: String, args: String)
    @JvmStatic external fun player(cmd: String)
    @JvmStatic external fun snapshot(): String
    @JvmStatic external fun position(): Double
    /** Cookies (JSON list) from the sign-in WebView. False if they don't sign in. */
    @JvmStatic external fun signIn(cookies: String): Boolean
    @JvmStatic external fun signOut()
}
