//! Media keys + the Windows media overlay (SMTC) via souvlaki.
//!
//! Metadata is pushed only when the track changes and playback state only when it changes,
//! so this costs nothing per frame.

use crate::player::{Command, PlayerRemote, Snapshot, Status};
use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig, SeekDirection};
use std::time::Duration;

pub struct MediaKeys {
    controls: MediaControls,
    last_track: Option<u64>,
    last_status: Option<Status>,
}

impl MediaKeys {
    /// `hwnd`: the app window (required by SMTC on Windows).
    pub fn new(hwnd: Option<*mut std::ffi::c_void>, remote: PlayerRemote, ctx: egui::Context) -> Result<Self, String> {
        let config = PlatformConfig { display_name: "ytmusic", dbus_name: "ytmusic", hwnd };
        let mut controls = MediaControls::new(config).map_err(|e| format!("media controls: {e:?}"))?;
        controls
            .attach(move |ev| {
                let pos = remote.position();
                match ev {
                    MediaControlEvent::Play => remote.send(Command::Play),
                    MediaControlEvent::Pause => remote.send(Command::Pause),
                    MediaControlEvent::Toggle => remote.send(Command::PlayPause),
                    MediaControlEvent::Next => remote.send(Command::Next),
                    MediaControlEvent::Previous => remote.send(Command::Prev),
                    MediaControlEvent::Stop => remote.send(Command::Pause),
                    MediaControlEvent::Seek(SeekDirection::Forward) => remote.send(Command::Seek(pos + 10.0)),
                    MediaControlEvent::Seek(SeekDirection::Backward) => remote.send(Command::Seek((pos - 10.0).max(0.0))),
                    MediaControlEvent::SeekBy(SeekDirection::Forward, d) => remote.send(Command::Seek(pos + d.as_secs_f64())),
                    MediaControlEvent::SeekBy(SeekDirection::Backward, d) => remote.send(Command::Seek((pos - d.as_secs_f64()).max(0.0))),
                    MediaControlEvent::SetPosition(MediaPosition(d)) => remote.send(Command::Seek(d.as_secs_f64())),
                    MediaControlEvent::SetVolume(v) => remote.send(Command::SetVolume(v as f32)),
                    MediaControlEvent::Raise => ctx.send_viewport_cmd(egui::ViewportCommand::Focus),
                    MediaControlEvent::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                    _ => {}
                }
                ctx.request_repaint();
            })
            .map_err(|e| format!("media controls attach: {e:?}"))?;
        Ok(Self { controls, last_track: None, last_status: None })
    }

    pub fn update(&mut self, snap: &Snapshot, position: f64) {
        let item = snap.current.and_then(|i| snap.queue.get(i));
        let uid = item.map(|i| i.uid);
        if uid != self.last_track {
            self.last_track = uid;
            if let Some(it) = item {
                let duration = snap.duration.or(it.duration_secs.map(|d| d as f64)).map(Duration::from_secs_f64);
                let _ = self.controls.set_metadata(MediaMetadata {
                    title: Some(&it.title),
                    artist: (!it.artist.is_empty()).then_some(it.artist.as_str()),
                    album: None,
                    cover_url: None,
                    duration,
                });
            }
            self.last_status = None; // re-send playback with the new position
        }
        if Some(snap.status) != self.last_status {
            self.last_status = Some(snap.status);
            let progress = Some(MediaPosition(Duration::from_secs_f64(position.max(0.0))));
            let pb = match snap.status {
                Status::Playing | Status::Loading => MediaPlayback::Playing { progress },
                Status::Paused => MediaPlayback::Paused { progress },
                Status::Stopped => MediaPlayback::Stopped,
            };
            let _ = self.controls.set_playback(pb);
        }
    }
}
