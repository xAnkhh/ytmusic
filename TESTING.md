# Verification

## Repeatable desktop checks

Run cargo test --offline --all-targets after fetching dependencies. The offscreen test renders synthetic album, playlist, artist, podcast, search, menu, Home, player tools, mini and dialog states. It also simulates delayed playlist completion and stale radio results. Set YTMUSIC_SHOTS to an existing folder to inspect BMP captures.

Run cargo build --release --bin ytmusic for the portable application. Run .\build-installer.ps1 for the optional installer. Compare the embedded executable bytes to target\release\ytmusic.exe before distribution.

Run .\measure-player.ps1 -Scenario Idle -Seconds 30 against a running player. Use Playing, Browsing and Extended for matched workloads. Use -MaxPrivateMiB and -MaxCpuPercent to enforce a baseline. The script reads process counters only. Record the window size, scaling, queue size, device, release revision and duration. Use Startup immediately after launch to get an upper bound on first window latency. Measure browser spikes separately. CPU is relative to one logical core. The script measures a workload supplied by the caller and does not start playback.

Run ytm-dev update <version> <folder> --download to check the published release as if an older version were installed. Set YTMUSIC_SETUP_TEST_DIR to try ytmusic-setup.exe --update without touching the installed app.

## Desktop smoke checks

- Start a delayed playlist load, press Add and check the picker has all IDs. Switch from a slow radio action to another song and confirm the late reply has no effect.
- On Dusk, check Home with no account, a restored queue and a populated history. Use Ctrl+K to search, open Favorites, then switch between Library and Up next. Escape closes an open drawer. Open Tools and Mini from Library. Check theme changes persist across restarts.
- Open Player tools. Check tray close and restore, right-click controls, mini pin and expand. Check pause at the sleep deadline while minimized. Verify no background playback after Quit.
- Change the default endpoint during playback and while paused. Check for missing audio, duplicate sound, dropouts and position changes. Compare the diagnostics with the selected stream and device.
- Switch between two episodes, restart, clear the queue and resume from Home. Complete an episode and check Played. Verify an older session loads. Test timestamped and untimed lyrics separately.
- Use a dedicated test account only with permission for live writes. Simulate lost replies locally. Do not repeat an uncertain mutation.

## Android

Use JDK 21, Android SDK 37.1, NDK, CMake, cargo-ndk and the aarch64-linux-android target. Point ANDROID_HOME and android/local.properties at the same SDK. Use a new YTMUSIC_ANDROID_TARGET directory after changing NDK paths. Run .\android\build.ps1 to build the local debug-key-signed release APK. Verify the signature and match the packaged arm64 library to the Rust build.

On a phone check a cold launch, large font sizes, lock screen controls, an incoming call, focus denial, headset disconnect, Bluetooth reconnection, task removal while paused and playing, low-memory restart and one hour of battery use. Test transfer in both directions using a short non-sensitive example. Verify the app does not resume after a permanent focus loss.
