//! Panels and pages.

use super::theme::{self, Icon, bar_slider, icon_button, nav_item, paint_icon, pill, square_button};
use super::widgets::{self, Card, RowCtx, card_grid, header, song_list, song_rows, thumb};
use super::{Action, App, Bulk, Data, Dialog, Load, NOTICE_SECS, Page, fmt_time};
use crate::api::{Like, PlaylistCard, Song};
use crate::player::{Command, QueueItem, Repeat, Snapshot, Status};
use egui::{Align, Layout, Rect, RichText, Sense, Vec2, pos2, vec2};
use std::collections::HashMap;

pub fn my_playlists(loads: &HashMap<Page, Load>) -> &[PlaylistCard] {
    match loads.get(&Page::LibPlaylists) {
        Some(Load::Ready(d)) => match &**d {
            Data::Playlists(p) => p,
            _ => &[],
        },
        _ => &[],
    }
}

pub(super) fn song_of(it: &QueueItem) -> Song {
    Song {
        video_id: it.video_id.clone(),
        title: it.title.clone(),
        artist: it.artist.clone(),
        artist_id: it.artist_id.clone(),
        album: None,
        album_id: it.album_id.clone(),
        duration: it.duration_secs.map(|d| fmt_time(d as f64)).unwrap_or_default(),
        thumb: it.thumb.clone(),
        like: None,
    }
}

fn loading_or_error(ui: &mut egui::Ui, load: Option<&Load>, page: &Page, out: &mut Vec<Action>) -> bool {
    match load {
        Some(Load::Ready(_)) => false,
        Some(Load::Failed(e)) => {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(e).color(ui.visuals().warn_fg_color));
                if !e.starts_with("Sign in") && ui.button("Try again").clicked() {
                    out.push(Action::Reload(page.clone()));
                }
                if e.starts_with("Sign in") && ui.button("Sign in").clicked() {
                    out.push(Action::Go(Page::SignIn));
                }
            });
            true
        }
        _ => {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                ui.spinner();
            });
            true
        }
    }
}

impl App {
    // ----- top bar ----------------------------------------------------------------------------

    pub(super) fn top_bar(&mut self, ui: &mut egui::Ui, out: &mut Vec<Action>) {
        let t = theme::current();
        ui.horizontal(|ui| {
            ui.set_height(46.0);
            ui.add_space(8.0);
            ui.label(RichText::new("ytmusic").size(26.0).strong().color(t.text));
            ui.add_space(22.0);
            if icon_button(ui, Icon::Back, 34.0, false, "Back (Alt+Left)").clicked() {
                self.go_back();
            }
            ui.add_space(6.0);
            let w = (ui.available_width() - 230.0).clamp(220.0, 760.0);
            self.search_field(ui, w);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(6.0);
                self.account_menu(ui, out);
            });
        });
        self.suggestions_ui(ui, out);
    }

    pub(super) fn search_field(&mut self, ui: &mut egui::Ui, w: f32) {
        let t = theme::current();
        let edit = egui::TextEdit::singleline(&mut self.query)
            .hint_text(if w < 380. { "Search music" } else { "Search songs, albums, artists, playlists, podcasts" })
            .desired_width(w)
            .margin(egui::Margin { left: 40, right: 12, top: 9, bottom: 9 })
            .font(egui::FontId::proportional(15.0));
        let resp = ui.add(edit);
        if self.dusk.focus_search {
            resp.request_focus();
            self.dusk.focus_search = false;
        }
        paint_icon(ui, Rect::from_min_size(resp.rect.left_center() + vec2(12.0, -10.0), Vec2::splat(20.0)), Icon::Search, t.weak);
        if resp.changed() {
            self.last_edit = Some(std::time::Instant::now());
        }
        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            self.go(Page::Search);
            self.spawn_search();
            resp.request_focus();
        }
    }

    pub(super) fn account_menu(&mut self, ui: &mut egui::Ui, out: &mut Vec<Action>) {
        let t = theme::current();
        if self.signed_in() {
            let r = icon_button(ui, Icon::Person, 36.0, false, "Account");
            egui::Popup::menu(&r).show(|ui| {
                ui.set_min_width(230.0);
                ui.label(RichText::new(&self.account).color(t.weak));
                ui.separator();
                self.theme_menu(ui, out);
                ui.separator();
                #[cfg(windows)]
                self.update_menu(ui);
                ui.separator();
                if ui.button("Sign out…").clicked() {
                    out.push(Action::SignOut);
                    ui.close();
                }
            });
        } else {
            if pill(ui, None, "Sign in", true).clicked() {
                out.push(Action::Go(Page::SignIn));
            }
            let r = icon_button(ui, Icon::More, 36.0, false, "Theme");
            egui::Popup::menu(&r).show(|ui| {
                ui.set_min_width(230.0);
                self.theme_menu(ui, out);
                ui.separator();
                #[cfg(windows)]
                self.update_menu(ui);
            });
        }
    }

    pub(super) fn suggestions_ui(&mut self, ui: &mut egui::Ui, out: &mut Vec<Action>) {
        let t = theme::current();
        if self.refresher.needs_sign_in.load(std::sync::atomic::Ordering::Relaxed) && self.page != Page::SignIn {
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                ui.label(RichText::new("Your YouTube sign-in has expired.").strong());
                if ui.small_button("Sign in again").clicked() {
                    out.push(Action::Go(Page::SignIn));
                }
            });
        }
        // Suggestions under the search box while typing.
        if (theme::current().id != theme::ThemeId::Dusk || self.page == Page::Search) && !self.suggestions.is_empty() && self.query.trim() == self.suggest_done_for.trim() && !self.query.trim().is_empty() {
            let mut picked = None;
            ui.horizontal_wrapped(|ui| {
                ui.add_space(8.0);
                ui.label(RichText::new("Suggestions").color(t.weak));
                for s in self.suggestions.iter().take(6) {
                    if ui.small_button(s).clicked() {
                        picked = Some(s.clone());
                    }
                }
            });
            if let Some(s) = picked {
                self.query = s;
                self.go(Page::Search);
                self.spawn_search();
            }
        }
    }

    fn theme_menu(&mut self, ui: &mut egui::Ui, out: &mut Vec<Action>) {
        let cur = theme::current().id;
        ui.label(RichText::new("Theme").small().color(theme::current().weak));
        for id in theme::ThemeId::ALL {
            let r = ui.add(egui::Button::selectable(cur == id, format!("{}  ·  {}", id.name(), id.describe())));
            if r.clicked() {
                out.push(Action::SetTheme(id));
                ui.close();
            }
        }
    }

    // ----- now playing (big band under the top bar) -------------------------------------------

    pub(super) fn now_playing(&mut self, ui: &mut egui::Ui, snap: &Snapshot, out: &mut Vec<Action>) {
        let t = theme::current();
        let item = snap.current.and_then(|i| snap.queue.get(i));
        let playing = matches!(snap.status, Status::Playing | Status::Loading);
        ui.horizontal(|ui| {
            ui.set_height(112.0);
            ui.add_space(8.0);
            let (bar, _) = ui.allocate_exact_size(vec2(4.0, 64.0), Sense::hover());
            ui.painter().rect_filled(bar, 2.0, if playing { t.accent } else { t.border });
            ui.add_space(14.0);
            let art = item.and_then(|it| it.thumb.clone().or_else(|| crate::api::video_thumb(&it.video_id)));
            if thumb(ui, &mut self.images, art.as_deref(), 108.0, false).on_hover_text("Go to album").clicked() {
                if let Some(a) = item.and_then(|it| it.album_id.clone()) {
                    out.push(Action::Go(Page::Album(a)));
                }
            }
            ui.add_space(20.0);
            let quality_w = 250.0;
            let text_w = (ui.available_width() - quality_w).max(120.0);
            ui.allocate_ui_with_layout(vec2(text_w, 108.0), Layout::top_down(Align::Min), |ui| {
                ui.set_width(text_w);
                ui.add_space(14.0);
                match item {
                    Some(it) => {
                        ui.add(egui::Label::new(RichText::new(&it.title).size(27.0).strong().color(t.text)).truncate());
                        let a = ui.add(egui::Label::new(RichText::new(&it.artist).size(17.0).color(t.weak)).truncate().sense(Sense::click()));
                        if a.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                            if let Some(id) = &it.artist_id {
                                out.push(Action::Go(Page::Artist(id.clone())));
                            }
                        }
                        ui.add_space(2.0);
                        let song = song_of(it);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            if self.jar.signed_in() {
                                let like = self.likes.get(&song.video_id).copied().unwrap_or(Like::Neutral);
                                widgets::like_button(ui, &song, like, 30.0, out);
                                let no = like == Like::Disliked;
                                if icon_button(ui, Icon::Dislike, 30.0, no, if no { "Remove dislike" } else { "Dislike" }).clicked() {
                                    out.push(Action::Rate(song.clone(), if no { Like::Neutral } else { Like::Disliked }));
                                }
                                if icon_button(ui, Icon::PlaylistAdd, 30.0, false, "Add to playlist").clicked() {
                                    out.push(Action::PickPlaylist(vec![song.video_id.clone()]));
                                }
                            }
                            if icon_button(ui, Icon::Radio, 30.0, false, "Start radio from this song").clicked() {
                                out.push(Action::Radio(song.clone()));
                            }
                            let mine = my_playlists(&self.loads);
                            let rc = RowCtx {
                                list: std::slice::from_ref(&song),
                                radio_on_play: false,
                                owned_playlist: None,
                                my_playlists: mine,
                                likes: &self.likes,
                                playing_id: None,
                                signed_in: self.jar.signed_in(),
                                numbered: false,
                            };
                            let r = icon_button(ui, Icon::More, 30.0, false, "More");
                            egui::Popup::menu(&r).show(|ui| widgets::song_menu(ui, &song, &rc, out));
                        });
                    }
                    None => {
                        ui.label(RichText::new("Nothing playing").size(27.0).strong().color(t.weak));
                        ui.label(RichText::new("Pick a song, album or playlist to start.").size(15.0).color(t.weak));
                    }
                }
            });
            // Right: what is actually playing (codec, bitrate, itag, source).
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(14.0);
                ui.allocate_ui_with_layout(vec2(quality_w - 30.0, 90.0), Layout::top_down(Align::Max), |ui| {
                    ui.add_space(18.0);
                    if let Some(n) = &snap.now {
                        let f = &n.format;
                        ui.label(RichText::new(format!("{} · {} kbps", f.codec, f.bitrate_bps / 1000)).size(17.0).strong().color(t.text));
                        let sr = f.sample_rate.map(|r| format!("{:.1} kHz · ", r as f64 / 1000.0)).unwrap_or_default();
                        ui.label(RichText::new(format!("{sr}itag {}", f.itag)).monospace().color(t.weak));
                        let src = if n.degraded {
                            format!("{} · below your account's quality", n.unit)
                        } else if n.from_cache {
                            format!("{} · cached", n.unit)
                        } else {
                            n.unit.clone()
                        };
                        ui.label(RichText::new(src).small().color(t.weak));
                    } else if snap.status == Status::Loading {
                        ui.label(RichText::new("Loading…").color(t.weak));
                    }
                });
            });
        });
    }

    // ----- sidebar ----------------------------------------------------------------------------

    pub(super) fn sidebar(&mut self, ui: &mut egui::Ui, out: &mut Vec<Action>) {
        let t = theme::current();
        let mut go = None;
        let cur = self.page.clone();
        let mine: Vec<(String, String)> = my_playlists(&self.loads).iter().map(|p| (p.id.clone(), p.title.clone())).collect();
        let heading = |ui: &mut egui::Ui, s: &str| {
            ui.add_space(6.0);
            ui.label(RichText::new(s).size(12.5).color(t.weak).extra_letter_spacing(1.2));
            ui.add_space(2.0);
        };
        ui.horizontal(|ui| {
            if ui.selectable_label(cur == Page::Home, "Home").clicked() { go = Some(Page::Home); }
            if ui.button("Tools").on_hover_text("Player tools, lyrics and sleep timer").clicked() { self.features.tools = true; }
            if ui.button("Mini").clicked() { self.toggle_mini(ui.ctx()); }
        });
        heading(ui, "LIBRARY");
        ui.spacing_mut().item_spacing.y = 4.0;
        for (icon, label, p) in [
            (Icon::HeartFilled, "Liked music", Page::Liked),
            (Icon::Note, "Playlists", Page::LibPlaylists),
            (Icon::Disc, "Albums", Page::LibAlbums),
            (Icon::Person, "Artists", Page::LibArtists),
            (Icon::Mic, "Podcasts", Page::LibPodcasts),
            (Icon::Clock, "History", Page::History),
        ] {
            if nav_item(ui, Some(icon), label, cur == p).clicked() {
                go = Some(p);
            }
        }
        if !mine.is_empty() {
            ui.add_space(10.0);
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
            ui.painter().rect_filled(r, 0.0, t.border);
            ui.add_space(6.0);
            heading(ui, "YOUR PLAYLISTS");
            if nav_item(ui, Some(Icon::Plus), "New playlist", false).clicked() {
                out.push(Action::NewPlaylist(vec![]));
            }
            egui::ScrollArea::vertical().id_salt("nav-pl").auto_shrink([false, false]).show(ui, |ui| {
                for (id, title) in &mine {
                    let p = Page::Playlist(id.clone());
                    let r = nav_item(ui, None, title, cur == p);
                    r.context_menu(|ui| widgets::page_menu(ui, &p, out));
                    if r.clicked() {
                        go = Some(p);
                    }
                }
            });
        }
        if let Some(p) = go {
            if !self.loads.contains_key(&p) || p != self.page {
                self.go(p.clone());
            }
            // Re-clicking a library entry reloads it (fresh data after changes elsewhere).
            if p == self.page && p.needs_sign_in() && matches!(self.loads.get(&p), Some(Load::Ready(_))) && cur == p {
                self.load(p);
            }
        }
    }

    // ----- queue ("Up next") ------------------------------------------------------------------

    pub(super) fn queue_panel(&mut self, ui: &mut egui::Ui, snap: &Snapshot, out: &mut Vec<Action>) {
        let t = theme::current();
        let n = snap.queue.len();
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Up next").size(26.0).strong().color(t.text));
                ui.label(RichText::new(format!("{n} in queue")).size(14.5).color(t.weak));
            });
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                ui.add_space(4.0);
                let (ic, tip) = match snap.repeat {
                    Repeat::Off => (Icon::Repeat, "Repeat: off"),
                    Repeat::All => (Icon::Repeat, "Repeat: all"),
                    Repeat::One => (Icon::RepeatOne, "Repeat: one"),
                };
                if icon_button(ui, ic, 34.0, snap.repeat != Repeat::Off, tip).clicked() {
                    self.player.send(Command::SetRepeat(snap.repeat.cycle()));
                }
                if icon_button(ui, Icon::Shuffle, 34.0, snap.shuffle, if snap.shuffle { "Shuffle: on" } else { "Shuffle: off" }).clicked() {
                    self.player.send(Command::SetShuffle(!snap.shuffle));
                }
            });
        });
        ui.add_space(6.0);
        let signed_in = self.jar.signed_in();
        if n > 0 {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                if signed_in && pill(ui, Some(Icon::PlaylistAdd), "Save as playlist", false).clicked() {
                    out.push(Action::PickPlaylist(snap.queue.iter().map(|q| q.video_id.clone()).collect()));
                }
                if pill(ui, Some(Icon::Close), "Clear", false).clicked() {
                    self.cancel_pending_play();
                    self.player.send(Command::SetQueue { items: vec![], start: 0 });
                }
            });
            ui.add_space(6.0);
        }
        let mut cmd = None;
        let row_h = 64.0;
        let released = ui.input(|i| i.pointer.any_released());
        let pointer = ui.input(|i| i.pointer.interact_pos());
        egui::ScrollArea::vertical().id_salt("queue").auto_shrink([false, false]).show_rows(ui, row_h, n.max(1), |ui, range| {
            if n == 0 {
                ui.label(RichText::new("The queue is empty.").color(t.weak));
                return;
            }
            ui.spacing_mut().item_spacing.y = 0.0;
            for i in range {
                let it = &snap.queue[i];
                let current = Some(i) == snap.current;
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click());
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                let p = ui.painter();
                if current {
                    p.rect_filled(rect.shrink2(vec2(0.0, 2.0)), 10.0, t.active_row);
                } else if resp.hovered() {
                    p.rect_filled(rect.shrink2(vec2(0.0, 2.0)), 10.0, t.hover);
                }
                if !current && i + 1 < n && Some(i + 1) != snap.current {
                    p.rect_filled(Rect::from_min_max(pos2(rect.left() + 8.0, rect.bottom() - 1.0), pos2(rect.right() - 8.0, rect.bottom())), 0.0, t.border);
                }
                // Drag handle.
                let handle = Rect::from_min_size(pos2(rect.left() + 2.0, rect.center().y - 12.0), vec2(20.0, 24.0));
                let h = ui.interact(handle, ui.scope_id().with(("qdrag", i)), Sense::drag()).on_hover_cursor(egui::CursorIcon::Grab);
                paint_icon(ui, handle, Icon::Drag, if h.hovered() { t.text } else { t.weak });
                if h.drag_started() {
                    self.queue_drag = Some(i);
                }
                if self.queue_drag.is_some() {
                    if let Some(pp) = pointer {
                        if pp.y >= rect.top() && pp.y < rect.bottom() {
                            self.queue_drop = Some(i);
                            let y = if Some(i) > self.queue_drag { rect.bottom() } else { rect.top() };
                            ui.painter().rect_filled(Rect::from_min_max(pos2(rect.left(), y - 1.0), pos2(rect.right(), y + 1.0)), 0.0, t.accent);
                        }
                    }
                }
                // Art.
                let art_r = Rect::from_min_size(pos2(rect.left() + 28.0, rect.center().y - 24.0), Vec2::splat(48.0));
                let art = it.thumb.clone().or_else(|| crate::api::video_thumb(&it.video_id));
                widgets::thumb_at(ui, &mut self.images, art.as_deref(), art_r, false);
                // Text.
                let x = art_r.right() + 12.0;
                let right_w = 90.0;
                let tw = (rect.right() - right_w - x).max(30.0);
                let title = if it.title.is_empty() { it.video_id.as_str() } else { it.title.as_str() };
                widgets::text_at(ui, pos2(x, rect.center().y - 20.0), title, 15.5, t.text, tw);
                widgets::text_at(ui, pos2(x, rect.center().y + 2.0), &it.artist, 13.5, t.weak, tw);
                // Right: duration, or remove on hover.
                let rr = Rect::from_min_size(pos2(rect.right() - 70.0, rect.center().y - 16.0), Vec2::splat(32.0));
                if resp.hovered() || ui.rect_contains_pointer(rr) {
                    let x_resp = ui.interact(rr, ui.scope_id().with(("qrm", i)), Sense::click()).on_hover_text("Remove");
                    paint_icon(ui, rr.shrink(9.0), Icon::Close, if x_resp.hovered() { t.text } else { t.weak });
                    if x_resp.clicked() {
                        cmd = Some(Command::Remove(i));
                    }
                } else if let Some(d) = it.duration_secs {
                    let g = ui.painter().layout_no_wrap(fmt_time(d as f64), egui::FontId::monospace(14.0), t.weak);
                    ui.painter().galley(pos2(rect.right() - 40.0 - g.size().x, rect.center().y - g.size().y / 2.0), g, t.weak);
                }
                if resp.double_clicked() {
                    cmd = Some(Command::Jump(i));
                }
                let song = song_of(it);
                let rc = RowCtx {
                    list: std::slice::from_ref(&song),
                    radio_on_play: false,
                    owned_playlist: None,
                    my_playlists: my_playlists(&self.loads),
                    likes: &self.likes,
                    playing_id: None,
                    signed_in,
                    numbered: false,
                };
                let mut menu = |ui: &mut egui::Ui| {
                    if ui.button("Play").clicked() {
                        cmd = Some(Command::Jump(i));
                        ui.close();
                    }
                    if ui.button("Remove from queue").clicked() {
                        cmd = Some(Command::Remove(i));
                        ui.close();
                    }
                    ui.separator();
                    widgets::song_menu(ui, &song, &rc, out);
                };
                let mrect = Rect::from_min_size(pos2(rect.right() - 34.0, rect.center().y - 16.0), Vec2::splat(32.0));
                let mr = ui.interact(mrect, ui.scope_id().with(("qmore", i)), Sense::click()).on_hover_text("More");
                paint_icon(ui, mrect.shrink(7.0), Icon::More, if mr.hovered() { t.text } else { t.weak });
                egui::Popup::menu(&mr).show(&mut menu);
                resp.context_menu(&mut menu);
            }
        });
        if released {
            if let (Some(from), Some(to)) = (self.queue_drag.take(), self.queue_drop.take()) {
                if from != to {
                    cmd = Some(Command::Move { from, to });
                }
            }
            self.queue_drop = None;
        }
        if let Some(c) = cmd {
            self.cancel_pending_play();
            self.player.send(c);
        }
    }

    // ----- transport bar ----------------------------------------------------------------------

    pub(super) fn player_bar(&mut self, ui: &mut egui::Ui, snap: &Snapshot, pos: f64, _out: &mut Vec<Action>) {
        let t = theme::current();
        let item = snap.current.and_then(|i| snap.queue.get(i));
        let duration = snap.duration.or(item.and_then(|i| i.duration_secs).map(|d| d as f64)).unwrap_or(0.0);
        if let Some((n, at)) = &self.notice {
            if at.elapsed().as_secs_f64() < NOTICE_SECS {
                ui.horizontal(|ui| {
                    ui.add_space(14.0);
                    ui.label(RichText::new(n).size(13.0).color(t.text));
                });
            }
        }
        ui.horizontal(|ui| {
            ui.set_height(72.0);
            ui.add_space(14.0);
            if square_button(ui, Icon::Prev, vec2(54.0, 42.0), false, "Previous").clicked() {
                self.cancel_pending_play();
                self.player.send(Command::Prev);
            }
            ui.add_space(10.0);
            let playing = matches!(snap.status, Status::Playing | Status::Loading);
            if square_button(ui, if playing { Icon::Pause } else { Icon::Play }, vec2(62.0, 56.0), true, "Play / pause (Space)").clicked() {
                self.player.send(Command::PlayPause);
            }
            ui.add_space(10.0);
            if square_button(ui, Icon::Next, vec2(54.0, 42.0), false, "Next").clicked() {
                self.cancel_pending_play();
                self.player.send(Command::Next);
            }
            ui.add_space(26.0);
            self.transport_sliders(ui, snap, pos, duration);
        });
    }

    pub(super) fn transport_sliders(&mut self, ui: &mut egui::Ui, snap: &Snapshot, pos: f64, duration: f64) {
        let t = theme::current();
        let shown = if duration > 0.0 { self.seek_drag.unwrap_or(pos) } else { 0.0 };
        let time = |s: String| RichText::new(s).size(if t.id == theme::ThemeId::Dusk { 13.0 } else { 16.0 }).monospace().color(t.text);
        ui.label(time(fmt_time(shown)));
        ui.add_space(8.0);
        let compact = t.id == theme::ThemeId::Dusk;
        let vol_w = if compact { 152.0 } else { 190.0 };
        let time_w = if compact && duration >= 3600. { 130.0 } else { 90.0 };
        let seek_w = (ui.available_width() - vol_w - time_w).max(60.0);
        let enabled = duration > 0.0 && matches!(snap.status, Status::Playing | Status::Paused);
        let (v, done) = bar_slider(ui, shown, duration.max(1.0), seek_w, enabled);
        if let Some(v) = v {
            self.seek_drag = Some(v);
        }
        if done {
            if let Some(t) = self.seek_drag.take() {
                self.player.send(Command::Seek(t));
            }
        }
        ui.add_space(8.0);
        ui.label(time(if duration > 0.0 { fmt_time(duration) } else { "-:--".into() }));
        ui.add_space(14.0);
        let (sep, _) = ui.allocate_exact_size(vec2(1.0, 40.0), Sense::hover());
        ui.painter().rect_filled(sep, 0.0, t.border);
        ui.add_space(10.0);
        let muted = snap.volume <= 0.001;
        if icon_button(ui, if muted { Icon::VolumeMuted } else { Icon::Volume }, 34.0, false, "Mute").clicked() {
            if muted {
                self.player.send(Command::SetVolume(self.unmute_volume.max(0.05)));
            } else {
                self.unmute_volume = snap.volume;
                self.player.send(Command::SetVolume(0.0));
            }
        }
        let (v, _) = bar_slider(ui, snap.volume as f64, 1.0, if compact { 84.0 } else { 120.0 }, true);
        if let Some(v) = v {
            self.player.send(Command::SetVolume(v as f32));
        }
    }

    // ----- pages ------------------------------------------------------------------------------

    pub(super) fn page_ui(&mut self, ui: &mut egui::Ui, snap: &Snapshot, out: &mut Vec<Action>) {
        let page = self.page.clone();
        if page == Page::Home {
            self.home(ui, snap, out);
            return;
        }
        if page == Page::SignIn {
            self.signin_page(ui);
            return;
        }
        if page == Page::Search {
            self.search_page(ui, snap, out);
            return;
        }
        let playing_id = snap.current.and_then(|i| snap.queue.get(i)).map(|i| i.video_id.clone());
        let signed_in = self.jar.signed_in();
        let App { images, loads, likes, refreshing, .. } = self;
        let refreshing_now = refreshing.contains(&page);
        let load = loads.get(&page);
        if loading_or_error(ui, load, &page, out) {
            return;
        }
        let Some(Load::Ready(data)) = load else { return };
        let mine = my_playlists(loads);
        let base = RowCtx {
            list: &[],
            radio_on_play: false,
            owned_playlist: None,
            my_playlists: mine,
            likes,
            playing_id: playing_id.as_deref(),
            signed_in,
            numbered: false,
        };
        let rc = |list| base.with(list);
        let reload_btn = |ui: &mut egui::Ui, out: &mut Vec<Action>| {
            if icon_button(ui, Icon::Reload, 32.0, false, "Reload").clicked() {
                out.push(Action::Reload(page.clone()));
            }
        };
        match &**data {
            Data::Album(a) => {
                let lines = [a.artist.as_str(), a.info.as_str()];
                header(ui, images, a.thumb.as_deref(), false, &a.title, &lines, |ui| {
                    if pill(ui, Some(Icon::Play), "Play", true).clicked() {
                        out.push(Action::PlayList { songs: a.tracks.clone(), start: 0, shuffle: false });
                    }
                    if pill(ui, Some(Icon::Shuffle), "Shuffle", false).clicked() {
                        out.push(Action::PlayList { songs: a.tracks.clone(), start: 0, shuffle: true });
                    }
                    if signed_in {
                        if let Some(pl) = &a.playlist_id {
                            if save_pill(ui, a.in_library).clicked() {
                                out.push(Action::SaveToLibrary { playlist_id: pl.clone(), on: !a.in_library, page: page.clone() });
                            }
                        }
                        if pill(ui, Some(Icon::PlaylistAdd), "Add", false).on_hover_text("Add all songs to a playlist").clicked() {
                            out.push(Action::PickPlaylist(widgets::ids_of(&a.tracks)));
                        }
                    }
                    let r = more_pill(ui);
                    egui::Popup::menu(&r).show(|ui| {
                        ui.set_min_width(200.0);
                        if ui.button("Play next").clicked() {
                            out.push(Action::PlayNext(a.tracks.clone()));
                            ui.close();
                        }
                        if ui.button("Add to queue").clicked() {
                            out.push(Action::Queue(a.tracks.clone()));
                            ui.close();
                        }
                        if let Some(f) = a.tracks.first() {
                            if ui.button("Start radio").clicked() {
                                out.push(Action::Radio(f.clone()));
                                ui.close();
                            }
                        }
                        if let Some(id) = &a.artist_id {
                            if ui.button("Go to artist").clicked() {
                                out.push(Action::Go(Page::Artist(id.clone())));
                                ui.close();
                            }
                        }
                        ui.separator();
                        if ui.button("Reload").clicked() {
                            out.push(Action::Reload(page.clone()));
                            ui.close();
                        }
                    });
                });
                let mut r = rc(&a.tracks);
                r.numbered = true;
                song_list(ui, images, &r, "album", out);
            }
            Data::Artist(a) => {
                let lines = [a.info.as_str()];
                // All of the artist's songs when there's a list of them, else the top few.
                let all = match &a.songs_playlist {
                    Some(p) => Page::Playlist(p.clone()),
                    None => page.clone(),
                };
                let play = |what, out: &mut Vec<Action>| out.push(Action::Bulk { page: all.clone(), what });
                header(ui, images, a.thumb.as_deref(), true, &a.name, &lines, |ui| {
                    if pill(ui, Some(Icon::Play), "Play", true).clicked() {
                        play(Bulk::Play, out);
                    }
                    if pill(ui, Some(Icon::Shuffle), "Shuffle", false).clicked() {
                        play(Bulk::Shuffle, out);
                    }
                    if let Some(first) = a.songs.first() {
                        if pill(ui, Some(Icon::Radio), "Radio", false).on_hover_text("A mix based on this artist").clicked() {
                            out.push(Action::Radio(first.clone()));
                        }
                    }
                    if signed_in {
                        let (label, on) = if a.subscribed { ("Subscribed", false) } else { ("Subscribe", true) };
                        if pill(ui, Some(if a.subscribed { Icon::Check } else { Icon::Plus }), label, false).clicked() {
                            out.push(Action::Subscribe { id: a.id.clone(), on });
                        }
                    }
                    let r = more_pill(ui);
                    egui::Popup::menu(&r).show(|ui| {
                        ui.set_min_width(200.0);
                        for (label, what) in [("Play songs next", Bulk::PlayNext), ("Add songs to queue", Bulk::Queue), ("Add songs to playlist…", Bulk::AddToPlaylist)] {
                            if ui.button(label).clicked() {
                                play(what, out);
                                ui.close();
                            }
                        }
                        ui.separator();
                        if ui.button("Reload").clicked() {
                            out.push(Action::Reload(page.clone()));
                            ui.close();
                        }
                    });
                });
                egui::ScrollArea::vertical().id_salt("artist").auto_shrink([false, false]).show(ui, |ui| {
                    if !a.songs.is_empty() {
                        ui.horizontal(|ui| {
                            widgets::section(ui, "Songs");
                            if let Some(p) = &a.songs_playlist {
                                if ui.small_button("Show all").clicked() {
                                    out.push(Action::Go(Page::Playlist(p.clone())));
                                }
                            }
                        });
                        song_rows(ui, images, &rc(&a.songs), 10, out);
                    }
                    for (title, list) in [("Albums", &a.albums), ("Singles & EPs", &a.singles)] {
                        if !list.is_empty() {
                            ui.add_space(10.0);
                            widgets::section(ui, title);
                            card_grid(
                                ui,
                                images,
                                list.iter().map(|c| Card { page: Page::Album(c.id.clone()), icon: None, title: &c.title, subtitle: &c.subtitle, thumb: c.thumb.as_deref(), round: false }),
                                out,
                            );
                        }
                    }
                    if !a.related.is_empty() {
                        ui.add_space(10.0);
                        widgets::section(ui, "Fans also like");
                        ui.horizontal_wrapped(|ui| {
                            for r in &a.related {
                                if ui.button(&r.name).on_hover_text(&r.subtitle).clicked() {
                                    out.push(Action::Go(Page::Artist(r.id.clone())));
                                }
                            }
                        });
                    }
                });
            }
            Data::Playlist(p) => {
                let more = if p.partial { format!("{} songs so far, loading the rest…", p.tracks.len()) } else { String::new() };
                let lines = [p.author.as_str(), p.info.as_str(), more.as_str()];
                let thumb_url = p.thumb.as_deref().or(p.tracks.first().and_then(|t| t.thumb.as_deref()));
                // Mixes have no parsable header: use the name from the library list if known.
                let title = match mine.iter().find(|m| m.id == p.id) {
                    Some(m) if p.title == "Playlist" => m.title.as_str(),
                    _ => p.title.as_str(),
                };
                header(ui, images, thumb_url, false, title, &lines, |ui| {
                    if pill(ui, Some(Icon::Play), "Play", true).clicked() {
                        out.push(Action::Bulk { page: page.clone(), what: Bulk::Play });
                    }
                    if pill(ui, Some(Icon::Shuffle), "Shuffle", false).clicked() {
                        out.push(Action::Bulk { page: page.clone(), what: Bulk::Shuffle });
                    }
                    // Mixes (My Supermix, radio lists) are regenerated by YouTube Music:
                    // Refresh fetches the current mix.
                    if p.id.starts_with("RD") {
                        let label = if refreshing_now { "Refreshing…" } else { "Refresh" };
                        let r = ui.add_enabled_ui(!refreshing_now, |ui| pill(ui, Some(Icon::Reload), label, false)).inner;
                        if r.on_hover_text("Get the latest version of this mix").clicked() {
                            out.push(Action::Reload(page.clone()));
                        }
                    }
                    if signed_in {
                        if p.owned && p.id != "LM" {
                            if pill(ui, None, "Rename", false).clicked() {
                                out.push(Action::RenamePlaylist { id: p.id.clone(), title: p.title.clone() });
                            }
                            if pill(ui, None, "Delete", false).clicked() {
                                out.push(Action::DeletePlaylist { id: p.id.clone(), title: p.title.clone() });
                            }
                        } else if !matches!(p.id.as_str(), "LM" | crate::api::NEW_EPISODES | crate::api::EPISODES_FOR_LATER) {
                            let saved = p.saved.unwrap_or_else(|| mine.iter().any(|m| m.id == p.id));
                            if save_pill(ui, saved).clicked() {
                                out.push(Action::SaveToLibrary { playlist_id: p.id.clone(), on: !saved, page: page.clone() });
                            }
                        }
                        if pill(ui, Some(Icon::PlaylistAdd), "Add", false).on_hover_text("Add all songs to a playlist").clicked() {
                            out.push(Action::Bulk { page: page.clone(), what: Bulk::AddToPlaylist });
                        }
                    }
                    let r = more_pill(ui);
                    egui::Popup::menu(&r).show(|ui| {
                        ui.set_min_width(200.0);
                        if ui.button("Play next").clicked() {
                            out.push(Action::Bulk { page: page.clone(), what: Bulk::PlayNext });
                            ui.close();
                        }
                        if ui.button("Add to queue").clicked() {
                            out.push(Action::Bulk { page: page.clone(), what: Bulk::Queue });
                            ui.close();
                        }
                        if let Some(f) = p.tracks.first() {
                            if ui.button("Start radio").clicked() {
                                out.push(Action::Radio(f.clone()));
                                ui.close();
                            }
                        }
                        ui.separator();
                        if ui.button("Reload").clicked() {
                            out.push(Action::Reload(page.clone()));
                            ui.close();
                        }
                    });
                });
                let mut r = rc(&p.tracks);
                if p.owned || p.id == crate::api::EPISODES_FOR_LATER {
                    r.owned_playlist = Some(&p.id);
                }
                if p.tracks.is_empty() {
                    ui.label(RichText::new("This playlist is empty.").weak());
                }
                let before = out.len();
                song_list(ui, images, &r, "playlist", out);
                if p.partial {
                    for action in &mut out[before..] {
                        if let Action::PlayList { start, .. } = action {
                            *action = Action::Bulk { page: page.clone(), what: Bulk::From(*start) };
                        }
                    }
                }
            }
            Data::Playlists(list) => {
                ui.horizontal(|ui| {
                    widgets::section(ui, "Playlists");
                    if pill(ui, Some(Icon::Plus), "New playlist", false).clicked() {
                        out.push(Action::NewPlaylist(vec![]));
                    }
                    reload_btn(ui, out);
                });
                ui.add_space(6.0);
                egui::ScrollArea::vertical().id_salt("libpl").auto_shrink([false, false]).show(ui, |ui| {
                    let liked = Card { page: Page::Liked, icon: Some(Icon::HeartFilled), title: "Liked music", subtitle: "Auto playlist", thumb: None, round: false };
                    card_grid(
                        ui,
                        images,
                        std::iter::once(liked).chain(list.iter().map(|c| Card {
                            page: Page::Playlist(c.id.clone()),
                            icon: Some(Icon::Note),
                            title: &c.title,
                            subtitle: &c.subtitle,
                            thumb: c.thumb.as_deref(),
                            round: false,
                        })),
                        out,
                    );
                });
            }
            Data::Podcasts(list) => {
                ui.horizontal(|ui| {
                    widgets::section(ui, "Podcasts");
                    reload_btn(ui, out);
                });
                ui.add_space(6.0);
                egui::ScrollArea::vertical().id_salt("libpod").auto_shrink([false, false]).show(ui, |ui| {
                    card_grid(
                        ui,
                        images,
                        list.iter().map(|c| Card {
                            page: Page::Playlist(c.id.clone()),
                            icon: Some(Icon::Mic),
                            title: &c.title,
                            subtitle: &c.subtitle,
                            thumb: c.thumb.as_deref(),
                            round: false,
                        }),
                        out,
                    );
                });
            }
            Data::Albums(list) => {
                ui.horizontal(|ui| {
                    widgets::section(ui, "Albums");
                    reload_btn(ui, out);
                });
                ui.add_space(6.0);
                if list.is_empty() {
                    ui.label(RichText::new("No saved albums yet.").weak());
                }
                egui::ScrollArea::vertical().id_salt("libal").auto_shrink([false, false]).show(ui, |ui| {
                    card_grid(
                        ui,
                        images,
                        list.iter().map(|c| Card { page: Page::Album(c.id.clone()), icon: None, title: &c.title, subtitle: &c.subtitle, thumb: c.thumb.as_deref(), round: false }),
                        out,
                    );
                });
            }
            Data::Artists(list) => {
                ui.horizontal(|ui| {
                    widgets::section(ui, "Artists");
                    reload_btn(ui, out);
                });
                ui.add_space(6.0);
                if list.is_empty() {
                    ui.label(RichText::new("No subscribed artists yet.").weak());
                }
                egui::ScrollArea::vertical().id_salt("libar").auto_shrink([false, false]).show(ui, |ui| {
                    card_grid(
                        ui,
                        images,
                        list.iter().map(|c| Card { page: Page::Artist(c.id.clone()), icon: None, title: &c.name, subtitle: &c.subtitle, thumb: c.thumb.as_deref(), round: true }),
                        out,
                    );
                });
            }
            Data::History(groups) => {
                ui.horizontal(|ui| {
                    widgets::section(ui, "History");
                    reload_btn(ui, out);
                });
                egui::ScrollArea::vertical().id_salt("history").auto_shrink([false, false]).show(ui, |ui| {
                    for g in groups {
                        ui.add_space(8.0);
                        ui.label(RichText::new(&g.period).size(16.0).strong().color(theme::current().text));
                        song_rows(ui, images, &rc(&g.songs), usize::MAX, out);
                    }
                });
            }
        }
    }

    fn search_page(&mut self, ui: &mut egui::Ui, snap: &Snapshot, out: &mut Vec<Action>) {
        if self.searching {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!("Searching for \"{}\"…", self.searched_for));
            });
        }
        if let Some(e) = &self.search_error {
            ui.label(RichText::new(e).color(ui.visuals().warn_fg_color));
        }
        let Some(r) = &self.results else {
            if !self.searching {
                ui.add_space(40.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("Search for songs, albums, artists or playlists.").weak());
                    if !self.jar.signed_in() {
                        ui.add_space(8.0);
                        ui.label(RichText::new("Sign in for your library, likes and Premium quality.").weak());
                    }
                });
            }
            return;
        };
        let playing_id = snap.current.and_then(|i| snap.queue.get(i)).map(|i| i.video_id.clone());
        let signed_in = self.jar.signed_in();
        let App { images, loads, likes, .. } = self;
        let rc = RowCtx {
            list: &r.songs,
            radio_on_play: true,
            owned_playlist: None,
            my_playlists: my_playlists(loads),
            likes,
            playing_id: playing_id.as_deref(),
            signed_in,
            numbered: false,
        };
        egui::ScrollArea::vertical().id_salt("search").auto_shrink([false, false]).show(ui, |ui| {
            if !r.songs.is_empty() {
                widgets::section(ui, "Songs");
                song_rows(ui, images, &rc, 20, out);
            }
            if !r.artists.is_empty() {
                ui.add_space(10.0);
                widgets::section(ui, "Artists");
                card_grid(
                    ui,
                    images,
                    r.artists.iter().take(10).map(|c| Card { page: Page::Artist(c.id.clone()), icon: None, title: &c.name, subtitle: &c.subtitle, thumb: c.thumb.as_deref(), round: true }),
                    out,
                );
            }
            if !r.albums.is_empty() {
                ui.add_space(10.0);
                widgets::section(ui, "Albums");
                card_grid(
                    ui,
                    images,
                    r.albums.iter().take(15).map(|c| Card { page: Page::Album(c.id.clone()), icon: None, title: &c.title, subtitle: &c.subtitle, thumb: c.thumb.as_deref(), round: false }),
                    out,
                );
            }
            if !r.playlists.is_empty() {
                ui.add_space(10.0);
                widgets::section(ui, "Playlists");
                card_grid(
                    ui,
                    images,
                    r.playlists.iter().take(15).map(|c| Card { page: Page::Playlist(c.id.clone()), icon: None, title: &c.title, subtitle: &c.subtitle, thumb: c.thumb.as_deref(), round: false }),
                    out,
                );
            }
            if !r.podcasts.is_empty() {
                ui.add_space(10.0);
                widgets::section(ui, "Podcasts");
                card_grid(
                    ui,
                    images,
                    r.podcasts.iter().take(10).map(|c| Card { page: Page::Playlist(c.id.clone()), icon: Some(Icon::Mic), title: &c.title, subtitle: &c.subtitle, thumb: c.thumb.as_deref(), round: false }),
                    out,
                );
            }
            if !r.episodes.is_empty() {
                ui.add_space(10.0);
                widgets::section(ui, "Episodes");
                ui.push_id("episodes", |ui| song_rows(ui, images, &RowCtx { radio_on_play: false, ..rc.with(&r.episodes) }, 10, out));
            }
        });
    }

    // ----- dialogs ----------------------------------------------------------------------------

    pub(super) fn dialogs(&mut self, ctx: &egui::Context, _out: &mut Vec<Action>) {
        if self.dialog.is_none() {
            return;
        }
        let mine = my_playlists(&self.loads);
        let Some(d) = &mut self.dialog else { return };
        let mut close = false;
        let mut run: Option<Box<dyn FnOnce(&mut App)>> = None;
        egui::Modal::new(egui::Id::unique("ytmusic-dialog")).show(ctx, |ui| {
            ui.set_width(360.0);
            match d {
                Dialog::NewPlaylist { name, ids } => {
                    widgets::section(ui, "New playlist");
                    if !ids.is_empty() {
                        ui.label(RichText::new(format!("{} song(s) will be added.", ids.len())).weak());
                    }
                    let r = ui.add(egui::TextEdit::singleline(name).hint_text("Title"));
                    r.request_focus();
                    ui.label(RichText::new("Created as private; change it on YouTube Music if needed.").weak().small());
                    ui.horizontal(|ui| {
                        let ok = !name.trim().is_empty() && (ui.button("Create").clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)));
                        if ok {
                            let (t, ids) = (name.trim().to_string(), ids.clone());
                            run = Some(Box::new(move |app: &mut App| {
                                let msg = format!("Created \"{t}\".");
                                app.write(msg, vec![Page::LibPlaylists], move |api| async move { api.create_playlist(&t, &ids).await.map(|_| ()) });
                            }));
                            close = true;
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::AddTo { ids } => {
                    widgets::section(ui, "Add to playlist");
                    ui.label(RichText::new(if ids.len() == 1 { "1 song".into() } else { format!("{} songs", ids.len()) }).weak());
                    ui.add_space(4.0);
                    if pill(ui, Some(Icon::Plus), "New playlist", true).clicked() {
                        let ids = ids.clone();
                        run = Some(Box::new(move |app: &mut App| app.apply(Action::NewPlaylist(ids))));
                        close = true;
                    }
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical().max_height(340.0).show(ui, |ui| {
                        // Only "PL" lists can take songs (not mixes or Liked music).
                        for p in mine.iter().filter(|p| p.id.starts_with("PL")) {
                            if nav_item(ui, Some(Icon::Note), &p.title, false).clicked() {
                                let a = Action::AddToPlaylist { playlist: p.id.clone(), name: p.title.clone(), ids: ids.clone() };
                                run = Some(Box::new(move |app: &mut App| app.apply(a)));
                                close = true;
                            }
                        }
                    });
                    ui.add_space(6.0);
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                }
                Dialog::Rename { id, name } => {
                    widgets::section(ui, "Rename playlist");
                    ui.add(egui::TextEdit::singleline(name)).request_focus();
                    ui.horizontal(|ui| {
                        let ok = !name.trim().is_empty() && (ui.button("Rename").clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)));
                        if ok {
                            let (id, t) = (id.clone(), name.trim().to_string());
                            run = Some(Box::new(move |app: &mut App| {
                                let reload = vec![Page::Playlist(id.clone()), Page::LibPlaylists];
                                app.write("Renamed.".into(), reload, move |api| async move { api.rename_playlist(&id, &t).await });
                            }));
                            close = true;
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::ConfirmDelete { id, title } => {
                    widgets::section(ui, "Delete playlist?");
                    ui.label(format!("\"{title}\" will be deleted from your YouTube Music account. This can't be undone."));
                    ui.horizontal(|ui| {
                        if ui.button("Delete").clicked() {
                            let id = id.clone();
                            run = Some(Box::new(move |app: &mut App| {
                                let p = Page::Playlist(id.clone());
                                app.loads.remove(&p);
                                if app.page == p {
                                    app.go_back();
                                }
                                app.write("Playlist deleted.".into(), vec![Page::LibPlaylists], move |api| async move { api.delete_playlist(&id).await });
                            }));
                            close = true;
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::ConfirmSignOut => {
                    widgets::section(ui, "Sign out?");
                    ui.label("This deletes the saved sign-in (the dedicated browser profile and the stored cookies) from this computer. Your YouTube account itself isn't changed. The app restarts as a guest.");
                    ui.horizontal(|ui| {
                        if ui.button("Sign out").clicked() {
                            run = Some(Box::new(|app: &mut App| app.sign_out()));
                            close = true;
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                }
            }
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                close = true;
            }
        });
        if close {
            self.dialog = None;
        }
        if let Some(f) = run {
            f(self);
        }
    }
}

/// The "⋯" button next to Play / Shuffle in page headers.
fn more_pill(ui: &mut egui::Ui) -> egui::Response {
    let t = theme::current();
    let (rect, resp) = ui.allocate_exact_size(vec2(46.0, 38.0), Sense::click());
    ui.painter().rect(rect, 10.0, if resp.hovered() { t.hover } else { t.panel }, egui::Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
    paint_icon(ui, Rect::from_center_size(rect.center(), Vec2::splat(22.0)), Icon::More, t.text);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("More")
}

/// Save to / saved in the library.
fn save_pill(ui: &mut egui::Ui, saved: bool) -> egui::Response {
    let (icon, label, tip) = if saved { (Icon::Check, "Saved", "Remove from your library") } else { (Icon::Plus, "Save", "Save to your library") };
    pill(ui, Some(icon), label, false).on_hover_text(tip)
}
