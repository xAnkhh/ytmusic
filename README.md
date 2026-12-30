# ytmusic

[![Download Here](docs/download.svg)](https://github.com/xAnkhh/ytmusic/releases/latest/download/ytmusic-setup.exe "Download ytmusic for Windows x64")

Windows 11 x64 | 20 MB installer | Free and open source

A small, native YouTube Music player for Windows. No embedded browser and no Electron. It plays the original audio stream your account has access to, without converting it.

![ytmusic home screen with sample songs](docs/screenshot.png)

**[All releases and checksums](https://github.com/xAnkhh/ytmusic/releases)** · [Report a problem](https://github.com/xAnkhh/ytmusic/issues/new) · [MIT license](LICENSE)

## Install

1. Click **Download Here** above and run **ytmusic-setup.exe**. It installs for your account without administrator access.
2. Windows may warn you because the installer isn't signed. You can compare its SHA-256 with the one on the release page using PowerShell: `Get-FileHash .\ytmusic-setup.exe`.
3. Open **ytmusic**. Search and play right away, or sign in for your library, likes, playlists and Premium quality.

Prefer no installer? Download **ytmusic.exe** from the release page and run it directly.

## Features

- Search songs, albums, artists, playlists and podcasts
- Library, liked songs, history, mixes and playlist editing
- Queue with drag to reorder, shuffle, repeat and song radio
- Podcasts that remember where you stopped
- Up to 256 kbps with Premium, with the codec and bitrate shown while playing
- Lyrics, sleep timer, mini player, tray icon and media keys
- Four themes
- Updates itself
- Keeps your place when the internet drops and carries on when it returns

## Sign-in and privacy

Signing in opens your default browser with a separate profile. You sign in on Google's own page, and ytmusic never sees your password. It keeps the resulting cookies on your PC, encrypted for your Windows account.

There is no telemetry. ytmusic talks to YouTube and Google, and to GitHub for updates and the fallback tools below. If its own way of finding a song fails, it downloads [yt-dlp](https://github.com/yt-dlp/yt-dlp) and [Deno](https://github.com/denoland/deno) from their official releases and checks their hashes. While yt-dlp runs, it uses a temporary copy of your cookies, which is deleted afterwards.

To remove everything, uninstall through Windows Settings and choose to delete your data when asked.

Reporting a problem? The log is in `%LOCALAPPDATA%\ytmusic\logs`. Never share the `auth`, `login-profile` or `tmp` folders next to it. They can contain your sign-in.

## Updates

The installed app checks this page's releases shortly after it starts and every four hours. It downloads a new version in the background, verifies its signature and installs it when you close ytmusic. It never interrupts what is playing. To update right away, or to turn this off, open the account menu (or the **⋯** button when signed out).

Version 0.1.0 has no updater, so install a newer version once by hand. The portable ytmusic.exe only tells you when there is a new version.

## Limits

- This uses YouTube's unofficial interfaces. It can stop working when YouTube changes something, until an update is released.
- Audio only. There is no video and no way to export songs.
- Tested on Windows 11 x64. An Android version is included as source code, without a ready-made app.

## Build it yourself

You need Rust, the Visual Studio C++ build tools, the Windows SDK and CMake.

```powershell
cargo build --release --bin ytmusic
.\build-installer.ps1
```

Run the tests with `cargo test --all-targets`. See [ARCHITECTURE.md](ARCHITECTURE.md) for how it works, [TESTING.md](TESTING.md) for checks and [ROADMAP.md](ROADMAP.md) for what is next.

## Credits

Built on [ytmapi-rs](https://crates.io/crates/ytmapi-rs), [innertube-rs](https://crates.io/crates/innertube-rs), [Symphonia](https://github.com/pdeljanov/Symphonia), [Opus](https://opus-codec.org) and [egui](https://github.com/emilk/egui). See [third-party notices](THIRD_PARTY_NOTICES.txt) for every component and its license.

ytmusic is an independent project. It is not affiliated with or endorsed by YouTube or Google. YouTube and YouTube Music are trademarks of Google LLC.
