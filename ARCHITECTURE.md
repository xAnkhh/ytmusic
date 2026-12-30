# How the player fits together

## UI and account

Windows uses egui, winit and the vendored CPU renderer. The window collects actions in src/app/pages.rs. src/app/mod.rs applies them and consumes events from Tokio. src/app/dusk.rs draws the default Dusk layout and caches a single 1280 × 420 sunset texture. src/app/features.rs owns the shared Home sections, classic Home layout, mini layout, diagnostics and lyrics. The tray subclass lives on the window thread. Closing to the tray is opt-in for each session.

The desktop honors YTMUSIC_THEME first and then the saved theme in ui.json. Dusk is the default when neither specifies a valid theme. Graphite, Onyx and Paper retain the original layout. Dusk opens one drawer at a time for the library or queue. Its On repeat row ranks up to four unique tracks by frequency among the first 100 history entries and breaks ties by recency. If history is unavailable, queue shortcuts jump within the existing queue.

Android uses Compose and Media3. Bridge.kt passes JSON commands to android/rust/src/lib.rs. PlaybackService.kt manages audio focus, noisy-device events and the wake lock. The shared core owns playback.

The desktop checks the current account before requesting browser refresh. Account state uses a dedicated profile and DPAPI. The Android client uses the system WebView for authentication. Private data stays in app folders.

## Requests and playback

src/api uses ytmapi-rs and tolerant JSON parsers. Reads can rebuild the client and retry. Writes use a single submission with a 30-second response timeout. Concurrent playlist mutations are rejected while an edit is running. Library pages follow continuation tokens with a 50-page guard. Mixes intentionally stop after two pages. Shows have a separate ten-page window.

src/stream/chain.rs tries authenticated InnerTube, desktop yt-dlp where available, and guest InnerTube. Quality checks and source health affect order. Episodes use a different quality expectation and skip download prefetch. After a unit fails with a network, tool or unknown error, one request to YouTube decides whether the PC is offline. If it is, the chain stops, no unit is blamed, and the engine holds the current song and retries after 2 to 60 seconds.

Every network wait has a limit: 30 seconds per API request on Windows, 45 seconds per InnerTube resolve, 90 seconds per yt-dlp run, and two to ten minutes for a tool download. Each yt-dlp run belongs to a Windows job object, so its whole process tree ends with the run or the app.

src/player/engine.rs owns the queue, decoder, ring buffer, sleep deadline and bookmarks. Symphonia and libopus decode into cpal. On Windows the player compares the default device ID every two seconds during active playback. The displayed rate is the stream submitted to the output API. Windows shared mixing may still resample.

## Updates

src/update.rs reads ytmusic.json from the latest GitHub release 45 seconds after start and every four hours. The file holds the version, size and SHA-256 of ytmusic-setup.exe, signed with RSA-3072. The app has the public key built in and ignores anything unsigned, older or equal. The setup is saved in %LOCALAPPDATA%\ytmusic\update and checked again before use.

After the window closes, the app starts the setup with --update. It waits for the app's process to end, takes the single-instance name so a new copy waits, and swaps the exe with a rename. If another copy is already open it does nothing and the next exit tries again. Errors go to logs\update.log. Windows shutdown ends the app without this step, so the update waits for the next normal exit.

release.ps1 tests, builds, signs and publishes a version. The private key is non-exportable and lives in the maintainer's Windows account. If it is lost, users must install the next version by hand.

## State and limits

- Windows configuration lives under %APPDATA%\ytmusic. Local caches, tools and authentication data live under %LOCALAPPDATA%\ytmusic. Android sets private roots before initializing Rust.
- session.json retains the queue, volume, position and up to 256 recent episode records. A missing episodes field loads as empty. A null episode position marks completion. The session is local to the installation. A sleep deadline expires with the process.
- session.bak.json is a synced copy made at the first save of a run and then every 30 minutes. It is used when session.json is missing or unreadable. An unreadable file is kept as session.bad.json.
- One desktop copy runs per user (src/app/instance.rs). Starting another shows the existing window. %LOCALAPPDATA%\ytmusic\tmp is emptied at start and exit, because it can hold readable cookies. ytm-dev does not take part, so don't start the app while ytm-dev is resolving.
- The 256 MiB completed audio cache protects recent files smaller than 32 MiB up to a third of its budget. Large episodes borrow unused space. In-progress files are extra. The page cache warms up to four candidates based on saved copy age.
- Home combines account history, library mixes and radio shortcuts. The history model exposes durations but no resume offsets. A manual handoff code contains a public video ID and elapsed whole seconds. Importing one starts a single-item queue. Metadata may be limited if the destination has never seen that track.
- Lyrics follow cue timestamps when available. Plain responses display without invented timing.
