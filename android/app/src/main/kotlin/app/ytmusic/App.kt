package app.ytmusic

import android.app.Application

class App : Application() {
    override fun onCreate() {
        super.onCreate()
        Bridge.install(this)
    }
}
