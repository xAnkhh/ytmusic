use super::*;
use egui::{ViewportCommand as View, WindowLevel, vec2};

#[derive(Default)]
pub(super) struct Features {
    pub mini: bool,
    pub tools: bool,
    pinned: bool,
    size: Option<egui::Vec2>,
    close_to_tray: bool,
    #[cfg(windows)]
    pub tray: Option<super::tray::Tray>,
    code: String,
    lyrics: bool,
    track: String,
    lines: Option<Vec<(u64, String)>>,
    job: Option<tokio::task::JoinHandle<()>>,
    rx: Option<Receiver<Vec<(u64, String)>>>,
    usage: Option<Receiver<u64>>,
    bytes: Option<u64>,
}

impl Drop for Features {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            job.abort();
        }
    }
}

impl App {
    pub(super) fn home_extras(&mut self, ui: &mut egui::Ui, snap: &Snapshot, out: &mut Vec<Action>) {
        if !snap.episodes.is_empty() {
            ui.add_space(12.0);
            ui.heading("Podcasts");
            for (q, at) in snap.episodes.iter().take(12) {
                let mark = at.map(fmt_time).unwrap_or_else(|| "Played".into());
                if ui
                    .selectable_label(false, format!("{mark}    {}", q.title))
                    .clicked()
                {
                    self.cancel_pending_play();
                    self.player
                        .send(Command::Resume(q.clone(), at.unwrap_or_default()));
                }
            }
        }
        let playlists = pages::my_playlists(&self.loads);
        if playlists.iter().any(|p| p.id.starts_with("RD")) {
            ui.add_space(12.0);
            ui.heading("Your mixes");
            ui.horizontal_wrapped(|ui| {
                for p in playlists.iter().filter(|p| p.id.starts_with("RD")).take(8) {
                    if ui.button(&p.title).clicked() {
                        out.push(Action::Go(Page::Playlist(p.id.clone())));
                    }
                }
            });
        }
    }

    pub(super) fn home(&mut self, ui: &mut egui::Ui, snap: &Snapshot, out: &mut Vec<Action>) {
        egui::ScrollArea::vertical().id_salt("home").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Home");
                if ui.button("Search").clicked() {
                    out.push(Action::Go(Page::Search));
                }
                if self.signed_in() && ui.button("Refresh").clicked() {
                    out.push(Action::Reload(Page::History));
                    out.push(Action::Reload(Page::LibPlaylists));
                }
            });
            self.home_extras(ui, snap, out);
            let playlists = pages::my_playlists(&self.loads);
            ui.add_space(12.0);

            match self.loads.get(&Page::History) {
                Some(Load::Ready(data)) => {
                    if let Data::History(groups) = &**data {
                        let recent: Vec<_> = groups
                            .iter()
                            .flat_map(|g| &g.songs)
                            .take(12)
                            .cloned()
                            .collect();
                        if recent.is_empty() {
                            ui.label("No recent songs yet.");
                        }
                        ui.add_space(12.0);
                        ui.heading("Quick picks");
                        ui.label("Start a radio station from a recent artist");
                        let mut artists = std::collections::HashSet::new();
                        ui.horizontal_wrapped(|ui| {
                            for s in recent
                                .iter()
                                .filter(|s| !s.artist.is_empty() && artists.insert(&s.artist))
                                .take(6)
                            {
                                if ui.button(&s.artist).clicked() {
                                    out.push(Action::Radio(s.clone()));
                                }
                            }
                        });
                        ui.add_space(15.0);
                        ui.heading("Recently played");
                        let rc = widgets::RowCtx {
                            list: &recent,
                            radio_on_play: false,
                            owned_playlist: None,
                            my_playlists: playlists,
                            likes: &self.likes,
                            playing_id: snap
                                .current
                                .and_then(|i| snap.queue.get(i))
                                .map(|q| q.video_id.as_str()),
                            signed_in: self.jar.signed_in(),
                            numbered: false,
                        };
                        widgets::song_rows(ui, &mut self.images, &rc, 12, out);
                    }
                }
                Some(Load::Failed(_)) => {
                    ui.label("History unavailable. Refresh to try again.");
                }
                _ if !self.signed_in() => {
                    if ui.button("Sign in for recent songs and mixes").clicked() {
                        out.push(Action::Go(Page::SignIn));
                    }
                }
                _ => {
                    ui.spinner();
                }
            }
        });
    }

    pub(super) fn toggle_mini(&mut self, ctx: &egui::Context) {
        let f = &mut self.features;
        f.mini = !f.mini;
        f.tools = false;
        if f.mini {
            f.size = Some(ctx.content_rect().size());
        }
        ctx.send_viewport_cmd(View::Maximized(false));
        ctx.send_viewport_cmd(View::MinInnerSize(if f.mini {
            vec2(360., 130.)
        } else {
            vec2(960., 600.)
        }));
        ctx.send_viewport_cmd(View::InnerSize(if f.mini {
            vec2(420., 150.)
        } else {
            f.size.unwrap_or(vec2(1280., 780.))
        }));
        ctx.send_viewport_cmd(View::WindowLevel(if f.mini && f.pinned {
            WindowLevel::AlwaysOnTop
        } else {
            WindowLevel::Normal
        }));
        ctx.request_repaint();
    }

    pub(super) fn mini_player(&mut self, ui: &mut egui::Ui, snap: &Snapshot, pos: f64) {
        egui::CentralPanel::default().show(ui, |ui| {
            let song = snap.current.and_then(|i| snap.queue.get(i));
            ui.add(
                egui::Label::new(
                    egui::RichText::new(song.map_or("ytmusic", |s| s.title.as_str()))
                        .size(18.)
                        .strong(),
                )
                .truncate(),
            );
            ui.add(egui::Label::new(song.map_or("", |s| s.artist.as_str())).truncate());
            ui.horizontal(|ui| {
                if ui.button("Prev").clicked() {
                    self.cancel_pending_play();
                    self.player.send(Command::Prev);
                }
                if ui
                    .button(if snap.status == Status::Playing {
                        "Pause"
                    } else {
                        "Play"
                    })
                    .clicked()
                {
                    self.player.send(Command::PlayPause);
                }
                if ui.button("Next").clicked() {
                    self.cancel_pending_play();
                    self.player.send(Command::Next);
                }
                if ui.checkbox(&mut self.features.pinned, "Pin").changed() {
                    ui.ctx()
                        .send_viewport_cmd(View::WindowLevel(if self.features.pinned {
                            WindowLevel::AlwaysOnTop
                        } else {
                            WindowLevel::Normal
                        }));
                }
                if ui.button("Expand").clicked() {
                    self.toggle_mini(ui.ctx());
                }
            });
            if let Some(d) = snap.duration {
                ui.spacing_mut().slider_width = (ui.available_width() - 150.).max(90.);
                let mut p = pos;
                if ui
                    .add(
                        egui::Slider::new(&mut p, 0.0..=d)
                            .show_value(false)
                            .text(format!("{} / {}", fmt_time(pos), fmt_time(d))),
                    )
                    .changed()
                {
                    self.player.send(Command::Seek(p));
                }
            }
        });
    }

    pub(super) fn player_tools(&mut self, ctx: &egui::Context, snap: &Snapshot, pos: f64) {
        let f = &mut self.features;
        if !f.tools {
            if let Some(job) = f.job.take() {
                job.abort();
                f.track.clear();
            }
            f.bytes = None;
            return;
        }
        let current = snap.current.and_then(|i| snap.queue.get(i));
        let mut resume = None;
        if f.bytes.is_none() && f.usage.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            f.usage = Some(rx);
            let repaint = ctx.clone();
            self.rt.spawn_blocking(move || {
                let total = std::fs::read_dir(AudioStore::default_dir())
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter_map(|e| e.metadata().ok())
                    .map(|m| m.len())
                    .sum();
                let _ = tx.send(total);
                repaint.request_repaint();
            });
        }
        if let Some(n) = f.usage.as_ref().and_then(|rx| rx.try_recv().ok()) {
            f.bytes = Some(n);
            f.usage = None;
        }
        egui::Window::new("Player tools")
            .open(&mut f.tools)
            .default_width(440.)
            .vscroll(true)
            .show(ctx, |ui| {
                #[cfg(windows)]
                if let Some(tray) = &f.tray {
                    if ui
                        .checkbox(&mut f.close_to_tray, "Close to tray this session")
                        .changed()
                    {
                        tray.close_to_tray(f.close_to_tray);
                    }
                }
                ui.heading("Sleep timer");
                ui.horizontal(|ui| {
                    for n in [15, 30, 45, 60] {
                        if ui.button(format!("{n} min")).clicked() {
                            self.player
                                .send(Command::Sleep(Some(Duration::from_secs(n * 60))));
                        }
                    }
                    if let Some(end) = snap.sleep_until {
                        if ui
                            .button(format!(
                                "Cancel ({})",
                                fmt_time(
                                    end.saturating_duration_since(Instant::now()).as_secs_f64()
                                )
                            ))
                            .clicked()
                        {
                            self.player.send(Command::Sleep(None));
                        }
                        ctx.request_repaint_after(Duration::from_secs(1));
                    }
                });
                ui.separator();
                ui.heading("Continue on another device");
                ui.label("Copy the track ID and time, then paste on your other device.");
                ui.horizontal(|ui| {
                    if let Some(q) = current {
                        if ui.button("Copy code").clicked() {
                            ctx.copy_text(format!("ytm:{}:{}", q.video_id, pos as u64));
                        }
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut f.code)
                            .char_limit(40)
                            .desired_width(195.)
                            .hint_text("Paste code"),
                    );
                    let parsed = crate::player::handoff(&f.code);
                    if ui
                        .add_enabled(parsed.is_some(), egui::Button::new("Resume"))
                        .clicked()
                    {
                        resume = parsed;
                    }
                });
                ui.collapsing("Playback diagnostics", |ui| {
                    ui.label(format!(
                        "{:?}   /   {} underruns",
                        snap.status,
                        self.player.underruns()
                    ));
                    ui.label(format!("Output buffer   {} ms", self.player.buffered_ms()));
                    if let Some(n) = &snap.now {
                        ui.label(n.format.describe());
                        ui.label(format!(
                            "{}   /   {} Hz output",
                            n.unit,
                            snap.output_rate.unwrap_or_default()
                        ));
                    }
                    if let Some(bytes) = f.bytes {
                        ui.label(format!("Audio cache   {:.1} MiB", bytes as f64 / 1048576.));
                    }
                });
                ui.separator();
                ui.checkbox(&mut f.lyrics, "Show lyrics");
                if !f.lyrics {
                    if let Some(job) = f.job.take() {
                        job.abort();
                        f.track.clear();
                    }
                    return;
                }
                let Some(q) = current else {
                    ui.label("Choose a song first.");
                    return;
                };
                if q.video_id != f.track {
                    if let Some(job) = f.job.take() {
                        job.abort();
                    }
                    f.track = q.video_id.clone();
                    f.lines = None;
                    let (tx, rx) = std::sync::mpsc::channel();
                    f.rx = Some(rx);
                    let (api, id, repaint) = (self.api.clone(), f.track.clone(), ctx.clone());
                    f.job = Some(self.rt.spawn(async move {
                        let lines = tokio::time::timeout(Duration::from_secs(15), api.lyrics(&id))
                            .await
                            .ok()
                            .and_then(Result::ok)
                            .unwrap_or_default();
                        let _ = tx.send(lines);
                        repaint.request_repaint();
                    }));
                }
                if let Some(lines) = f.rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
                    f.lines = Some(lines);
                }
                let Some(lines) = &f.lines else {
                    ui.spinner();
                    return;
                };
                if lines.is_empty() {
                    ui.label("Lyrics unavailable.");
                    if ui.button("Retry").clicked() {
                        f.track.clear();
                    }
                } else if lines.len() == 1 {
                    ui.label(&lines[0].1);
                } else {
                    let ix = lines.partition_point(|l| l.0 <= (pos * 1000.) as u64);
                    for (i, (ms, line)) in
                        lines.iter().enumerate().skip(ix.saturating_sub(4)).take(9)
                    {
                        if ui.selectable_label(i + 1 == ix, line).clicked() {
                            self.player.send(Command::Seek(*ms as f64 / 1000.));
                        }
                    }
                    if snap.status == Status::Playing
                        && let Some(next) = lines.get(ix)
                    {
                        ctx.request_repaint_after(Duration::from_millis(
                            next.0.saturating_sub((pos * 1000.) as u64),
                        ));
                    }
                }
            });
        if let Some((mut item, at)) = resume {
            if let Some(existing) = snap
                .queue
                .iter()
                .chain(snap.episodes.iter().map(|e| &e.0))
                .find(|q| q.video_id == item.video_id)
            {
                item = existing.clone();
            }
            self.cancel_pending_play();
            self.player.send(Command::Resume(item, at));
            self.features.tools = false;
        }
    }
}
