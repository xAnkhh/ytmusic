//! Reusable pieces: thumbnails, song rows with their menu, card grids.

use super::{Action, Bulk, Page};
use crate::api::{Like, PlaylistCard, Song};
use crate::cache::images::Images;
use super::theme::{self, Icon, icon_button, paint_icon};
use egui::{Align, Layout, Pos2, Rect, RichText, Sense, Vec2, pos2, vec2};
use std::collections::HashMap;

pub const ROW_H: f32 = 64.0;
const ROW_THUMB: f32 = 48.0;
const CARD_W: f32 = 150.0;

/// Draw a square thumbnail (placeholder while it loads). Only fetches when visible.
pub fn thumb(ui: &mut egui::Ui, images: &mut Images, url: Option<&str>, size: f32, round: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    thumb_at(ui, images, url, rect, round);
    resp
}

/// Thumbnail painted into `rect` (no layout).
pub fn thumb_at(ui: &egui::Ui, images: &mut Images, url: Option<&str>, rect: Rect, round: bool) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let size = rect.width();
    let r = if round { size / 2.0 } else { (size * 0.08).clamp(4.0, 12.0) };
    let px = (size * ui.ctx().pixels_per_point()).round() as u32;
    match url.and_then(|u| images.get(u, px)) {
        Some(tex) => egui::Image::new(&tex).corner_radius(r).paint_at(ui, rect),
        None => {
            ui.painter().rect_filled(rect, r, theme::current().raised);
        }
    }
}

/// One line of text at `pos` (left, top), cut with "…" at `max_w`. Returns its rect.
pub fn text_at(ui: &egui::Ui, pos: Pos2, text: &str, size: f32, color: egui::Color32, max_w: f32) -> Rect {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), egui::FontId::proportional(size), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_w.max(10.0));
    let g = ui.painter().layout_job(job);
    let r = Rect::from_min_size(pos, g.size());
    ui.painter().galley(pos, g, color);
    r
}

/// Context shared by all rows of one list.
#[derive(Clone, Copy)]
pub struct RowCtx<'a> {
    /// The whole list (clicking a row plays the list from there).
    pub list: &'a [Song],
    /// Search results: clicking plays that song and then its radio.
    pub radio_on_play: bool,
    /// Playlist the rows belong to, if the user owns it (enables "Remove from playlist").
    pub owned_playlist: Option<&'a str>,
    pub my_playlists: &'a [PlaylistCard],
    pub likes: &'a HashMap<String, Like>,
    pub playing_id: Option<&'a str>,
    pub signed_in: bool,
    /// Show track numbers instead of thumbnails (album pages).
    pub numbered: bool,
}

impl<'a> RowCtx<'a> {
    /// Same context for another list.
    pub fn with(&self, list: &'a [Song]) -> RowCtx<'a> {
        RowCtx { list, ..*self }
    }

    fn like_of(&self, s: &Song) -> Like {
        self.likes.get(&s.video_id).copied().or(s.like).unwrap_or(Like::Neutral)
    }

    fn play(&self, i: usize) -> Action {
        if self.radio_on_play {
            Action::PlayWithRadio(self.list[i].clone())
        } else {
            Action::PlayList { songs: self.list.to_vec(), start: i, shuffle: false }
        }
    }
}

/// A list of songs in a scroll area (only visible rows are laid out).
pub fn song_list(ui: &mut egui::Ui, images: &mut Images, rc: &RowCtx, id: &str, out: &mut Vec<Action>) {
    let h = ROW_H + ui.spacing().item_spacing.y;
    egui::ScrollArea::vertical().id_salt(id).auto_shrink([false, false]).show_rows(ui, h, rc.list.len(), |ui, range| {
        for i in range {
            song_row(ui, images, rc, i, out);
        }
    });
}

/// Rows without their own scroll area (inside a page that scrolls as a whole).
pub fn song_rows(ui: &mut egui::Ui, images: &mut Images, rc: &RowCtx, max: usize, out: &mut Vec<Action>) {
    for i in 0..rc.list.len().min(max) {
        song_row(ui, images, rc, i, out);
    }
}

pub fn song_row(ui: &mut egui::Ui, images: &mut Images, rc: &RowCtx, i: usize, out: &mut Vec<Action>) {
    let t = theme::current();
    let s = &rc.list[i];
    let playing = rc.playing_id == Some(s.video_id.as_str());
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let row = rect.shrink2(vec2(0.0, 2.0));
    if playing {
        ui.painter().rect_filled(row, 10.0, t.active_row);
    } else if resp.hovered() {
        ui.painter().rect_filled(row, 10.0, t.hover);
    } else {
        ui.painter().rect_filled(Rect::from_min_max(pos2(rect.left() + 10.0, rect.bottom() - 1.0), pos2(rect.right() - 10.0, rect.bottom())), 0.0, t.border);
    }
    // Left column: playing indicator or track number.
    let lead = Rect::from_min_size(pos2(rect.left() + 6.0, rect.center().y - 11.0), Vec2::splat(22.0));
    if playing {
        paint_icon(ui, lead, Icon::Bars, t.text);
    } else if rc.numbered {
        let g = ui.painter().layout_no_wrap(format!("{}", i + 1), egui::FontId::proportional(14.0), t.weak);
        ui.painter().galley(lead.center() - g.size() / 2.0, g, t.weak);
    }
    let mut x = lead.right() + 10.0;
    if !rc.numbered {
        let art = Rect::from_min_size(pos2(x, rect.center().y - ROW_THUMB / 2.0), Vec2::splat(ROW_THUMB));
        thumb_at(ui, images, s.thumb.clone().or_else(|| crate::api::video_thumb(&s.video_id)).as_deref(), art, false);
        if ui.interact(art, ui.scope_id().with(("art", i, s.video_id.as_str())), Sense::click()).on_hover_text("Play").clicked() {
            out.push(rc.play(i));
        }
        x = art.right() + 14.0;
    }
    // Right side: like, duration, more.
    let right_w = if rc.signed_in { 150.0 } else { 110.0 };
    let tw = (rect.right() - right_w - x).max(40.0);
    text_at(ui, pos2(x, rect.center().y - 21.0), &s.title, 15.5, t.text, tw);
    // Second line: artist · album, each clickable.
    let mut lx = x;
    let y2 = rect.center().y + 2.0;
    let mut link = |ui: &mut egui::Ui, text: &str, page: Option<Page>, max: f32, salt: &str| -> f32 {
        let r = text_at(ui, pos2(lx, y2), text, 13.5, t.weak, max);
        if let Some(p) = page {
            let lr = ui.interact(r, ui.scope_id().with((salt, i, s.video_id.as_str())), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            if lr.hovered() {
                ui.painter().hline(r.x_range(), r.bottom(), egui::Stroke::new(1.0, t.weak));
            }
            if lr.clicked() {
                out.push(Action::Go(p));
            }
        }
        lx = r.right();
        r.width()
    };
    let used = link(ui, &s.artist, s.artist_id.as_ref().map(|id| Page::Artist(id.clone())), tw * 0.6, "artist");
    if let Some(a) = &s.album {
        let left = tw - used - 16.0;
        if left > 40.0 {
            link(ui, "  ·  ", None, 30.0, "dot");
            link(ui, a, s.album_id.as_ref().map(|id| Page::Album(id.clone())), left, "album");
        }
    }
    // Right-hand controls, laid out right to left.
    let mut rx = rect.right() - 8.0;
    let more = Rect::from_min_size(pos2(rx - 32.0, rect.center().y - 16.0), Vec2::splat(32.0));
    rx = more.left() - 8.0;
    let mr = ui.interact(more, ui.scope_id().with(("more", i, s.video_id.as_str())), Sense::click()).on_hover_text("More");
    if mr.hovered() {
        ui.painter().rect_filled(more, 8.0, t.hover);
    }
    paint_icon(ui, more.shrink(7.0), Icon::More, if mr.hovered() { t.text } else { t.weak });
    egui::Popup::menu(&mr).show(|ui| song_menu(ui, s, rc, out));
    let g = ui.painter().layout_no_wrap(s.duration.clone(), egui::FontId::monospace(14.0), t.weak);
    ui.painter().galley(pos2(rx - g.size().x, rect.center().y - g.size().y / 2.0), g.clone(), t.weak);
    rx -= g.size().x.max(36.0) + 14.0;
    if rc.signed_in {
        let heart = Rect::from_min_size(pos2(rx - 30.0, rect.center().y - 15.0), Vec2::splat(30.0));
        let like = rc.like_of(s);
        let hr = ui.interact(heart, ui.scope_id().with(("like", i, s.video_id.as_str())), Sense::click());
        let liked = like == Like::Liked;
        let c = if liked || hr.hovered() { t.text } else { t.weak };
        paint_icon(ui, heart.shrink(7.0), if liked { Icon::HeartFilled } else { Icon::Heart }, c);
        if hr.on_hover_text(if liked { "Remove from Liked music" } else { "Like" }).clicked() {
            out.push(Action::Rate(s.clone(), if liked { Like::Neutral } else { Like::Liked }));
        }
    }
    if resp.double_clicked() {
        out.push(rc.play(i));
    }
    resp.context_menu(|ui| song_menu(ui, s, rc, out));
}

pub fn like_button(ui: &mut egui::Ui, s: &Song, like: Like, size: f32, out: &mut Vec<Action>) {
    let liked = like == Like::Liked;
    let tip = if liked { "Remove from Liked music" } else { "Like" };
    if icon_button(ui, if liked { Icon::HeartFilled } else { Icon::Heart }, size, liked, tip).clicked() {
        out.push(Action::Rate(s.clone(), if liked { Like::Neutral } else { Like::Liked }));
    }
}

/// The per-song menu (row "⋯", right-click, player bar).
pub fn song_menu(ui: &mut egui::Ui, s: &Song, rc: &RowCtx, out: &mut Vec<Action>) {
    ui.set_min_width(190.0);
    let episode = s.album_id.as_deref().is_some_and(|a| a.starts_with("MPSP"));
    if ui.button("Play next").clicked() {
        out.push(Action::PlayNext(vec![s.clone()]));
        ui.close();
    }
    if ui.button("Add to queue").clicked() {
        out.push(Action::Queue(vec![s.clone()]));
        ui.close();
    }
    if ui.button("Start radio").clicked() {
        out.push(Action::Radio(s.clone()));
        ui.close();
    }
    if rc.signed_in {
        ui.separator();
        let like = rc.like_of(s);
        if like == Like::Liked {
            if ui.button("Remove from Liked music").clicked() {
                out.push(Action::Rate(s.clone(), Like::Neutral));
                ui.close();
            }
        } else if ui.button("Like").clicked() {
            out.push(Action::Rate(s.clone(), Like::Liked));
            ui.close();
        }
        if like == Like::Disliked {
            if ui.button("Remove dislike").clicked() {
                out.push(Action::Rate(s.clone(), Like::Neutral));
                ui.close();
            }
        } else if ui.button("Dislike").clicked() {
            out.push(Action::Rate(s.clone(), Like::Disliked));
            ui.close();
        }
        add_to_playlist_menu(ui, std::slice::from_ref(s), rc.my_playlists, out);
        if episode && ui.button("Save for later").clicked() {
            out.push(Action::AddToPlaylist { playlist: crate::api::EPISODES_FOR_LATER.into(), name: "Episodes for Later".into(), ids: vec![s.video_id.clone()] });
            ui.close();
        }
        if let Some(pl) = rc.owned_playlist {
            if ui.button("Remove from this playlist").clicked() {
                out.push(Action::RemoveFromPlaylist { playlist: pl.to_string(), video_id: s.video_id.clone() });
                ui.close();
            }
        }
    }
    if s.album_id.is_some() || s.artist_id.is_some() {
        ui.separator();
    }
    if let Some(id) = &s.album_id {
        if ui.button(if episode { "Go to podcast" } else { "Go to album" }).clicked() {
            out.push(Action::Go(Page::Album(id.clone())));
            ui.close();
        }
    }
    if let Some(id) = &s.artist_id {
        if ui.button("Go to artist").clicked() {
            out.push(Action::Go(Page::Artist(id.clone())));
            ui.close();
        }
    }
}

/// Menu of a card or sidebar playlist: acts on all its songs.
pub fn page_menu(ui: &mut egui::Ui, page: &Page, out: &mut Vec<Action>) {
    ui.set_min_width(180.0);
    for (label, what) in [
        ("Play", Bulk::Play),
        ("Shuffle", Bulk::Shuffle),
        ("Play next", Bulk::PlayNext),
        ("Add to queue", Bulk::Queue),
        ("Add to playlist…", Bulk::AddToPlaylist),
    ] {
        if ui.button(label).clicked() {
            out.push(Action::Bulk { page: page.clone(), what });
            ui.close();
        }
    }
}

pub fn ids_of(songs: &[Song]) -> Vec<String> {
    songs.iter().map(|s| s.video_id.clone()).collect()
}

pub fn add_to_playlist_menu(ui: &mut egui::Ui, songs: &[Song], mine: &[PlaylistCard], out: &mut Vec<Action>) {
    ui.menu_button("Add to playlist", |ui| {
        ui.set_min_width(200.0);
        let ids: Vec<String> = songs.iter().map(|s| s.video_id.clone()).collect();
        if ui.button("New playlist…").clicked() {
            out.push(Action::NewPlaylist(ids.clone()));
            ui.close();
        }
        ui.separator();
        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
            // Only playlists the user can edit are useful here: user playlists have "PL" ids;
            // mixes (RD…) and albums (OLAK…) can't take songs.
            for p in mine.iter().filter(|p| p.id.starts_with("PL")) {
                if ui.button(&p.title).clicked() {
                    out.push(Action::AddToPlaylist { playlist: p.id.clone(), name: p.title.clone(), ids: ids.clone() });
                    ui.close();
                }
            }
        });
    });
}

/// One clickable card in a grid (album, artist, playlist).
pub struct Card<'a> {
    pub page: Page,
    /// Drawn on the placeholder when there's no art (e.g. Liked music).
    pub icon: Option<Icon>,
    pub title: &'a str,
    pub subtitle: &'a str,
    pub thumb: Option<&'a str>,
    pub round: bool,
}

pub fn card_grid<'a>(ui: &mut egui::Ui, images: &mut Images, cards: impl IntoIterator<Item = Card<'a>>, out: &mut Vec<Action>) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(14.0, 14.0);
        for c in cards {
            ui.allocate_ui_with_layout(Vec2::new(CARD_W, CARD_W + 50.0), Layout::top_down(Align::Min), |ui| {
                ui.set_width(CARD_W);
                ui.spacing_mut().item_spacing.y = 2.0;
                let tr = thumb(ui, images, c.thumb, CARD_W, c.round).on_hover_cursor(egui::CursorIcon::PointingHand);
                if c.thumb.is_none() {
                    if let Some(i) = c.icon {
                        paint_icon(ui, Rect::from_center_size(tr.rect.center(), Vec2::splat(CARD_W * 0.32)), i, theme::current().weak);
                    }
                }
                // "⋯" over the art while hovered (or its menu is open); right-click works too.
                let t = theme::current();
                let mrect = Rect::from_min_size(tr.rect.right_top() + vec2(-36.0, 6.0), Vec2::splat(30.0));
                let mr = ui.interact(mrect, ui.scope_id().with(("card-more", &c.page)), Sense::click());
                let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&mr));
                if open || ui.rect_contains_pointer(tr.rect) {
                    ui.painter().rect(mrect, 8.0, t.panel, egui::Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
                    paint_icon(ui, mrect.shrink(6.0), Icon::More, t.text);
                }
                let mr = mr.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("More");
                egui::Popup::menu(&mr).show(|ui| page_menu(ui, &c.page, out));
                tr.context_menu(|ui| page_menu(ui, &c.page, out));
                let mut clicked = tr.clicked();
                ui.add_space(4.0);
                clicked |= ui.add(egui::Label::new(RichText::new(c.title).size(15.0).color(theme::current().text)).truncate().sense(Sense::click())).clicked();
                if !c.subtitle.is_empty() {
                    ui.add(egui::Label::new(RichText::new(c.subtitle).size(12.5).color(theme::current().weak)).truncate());
                }
                if clicked {
                    out.push(Action::Go(c.page.clone()));
                }
            });
        }
    });
}

/// Page header: big art, title, subtitle lines, and a row of buttons from `buttons`.
pub fn header(
    ui: &mut egui::Ui,
    images: &mut Images,
    art: Option<&str>,
    round: bool,
    title: &str,
    lines: &[&str],
    buttons: impl FnOnce(&mut egui::Ui),
) {
    let t = theme::current();
    ui.add_space(4.0);
    // Narrow page (small window): smaller art, buttons on their own row under it.
    let narrow = ui.available_width() < 480.0;
    let size = if narrow { 72.0 } else { 136.0 };
    let mut buttons = Some(buttons);
    let mut row = |ui: &mut egui::Ui| {
        ui.add_space(if narrow { 8.0 } else { 10.0 });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = if narrow { 6.0 } else { 10.0 };
            if let Some(b) = buttons.take() {
                b(ui);
            }
        });
    };
    ui.horizontal(|ui| {
        thumb(ui, images, art, size, round);
        ui.add_space(if narrow { 8.0 } else { 18.0 });
        ui.vertical(|ui| {
            ui.add_space(if narrow { 0.0 } else { 6.0 });
            ui.add(egui::Label::new(RichText::new(title).size(if narrow { 24.0 } else { 32.0 }).strong().color(t.text)).truncate());
            for l in lines.iter().filter(|l| !l.is_empty()) {
                let text = egui::Label::new(RichText::new(*l).size(15.0).color(t.weak));
                ui.add(if narrow { text.truncate() } else { text });
            }
            if !narrow {
                row(ui);
            }
        });
    });
    if narrow {
        row(ui);
    }
    ui.add_space(12.0);
}

/// Section title inside a page ("Songs", "Albums").
pub fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(8.0);
    ui.label(RichText::new(title).size(21.0).strong().color(theme::current().text));
    ui.add_space(2.0);
}
