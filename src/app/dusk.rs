//! Dusk keeps the library and queue one click away while giving Home the full window.
use super::theme::{Icon, icon_button, paint_icon};
use super::*;
use egui::{Align, Color32, FontId, Layout, Rect, RichText, Sense, Ui, Vec2, pos2, vec2};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Drawer {
    Library,
    Queue,
}

#[derive(Default)]
pub(super) struct Dusk {
    pub drawer: Option<Drawer>,
    pub focus_search: bool,
    sunset: Option<egui::TextureHandle>,
}

fn mix(a: [f32; 3], b: [f32; 3], amount: f32) -> [f32; 3] {
    let k = amount.clamp(0., 1.);
    std::array::from_fn(|j| a[j] + (b[j] - a[j]) * k)
}

// A fixed, bounded texture keeps the sky independent of frame rate and window size.
fn panorama() -> egui::ColorImage {
    const W: usize = 1280;
    const H: usize = 420;
    let mut seed = 73u32;
    let mut rand = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) as f32 / 16777216.
    };
    let mut ridges = [[0.; W]; 4];
    for (j, ridge) in ridges.iter_mut().enumerate() {
        let f = j as f32;
        let mut noise = 0.;
        let mut tree = 0.;
        for (x, h) in ridge.iter_mut().enumerate() {
            let u = x as f32;
            noise = noise * 0.9 + rand() * 2.2 - 1.1;
            tree = if tree > 1.0 {
                tree * 0.52
            } else if rand() < 0.22 {
                rand() * 17.0
            } else {
                0.
            };
            *h = 246. + f * 43. - (u - 915.).abs() * (0.15 + f * 0.018)
                + 16. * (u / 78. + f * 2.6).sin()
                + 10. * (u / 33. + f * 1.6).cos()
                + 4. * (u / 13. + f * 1.4).sin()
                + noise;
            if j == 3 {
                *h -= tree;
            }
        }
    }
    let mut pixels = Vec::with_capacity(W * H);
    for y in 0..H {
        let v = y as f32;
        let sky = if y < 161 {
            mix([42., 37., 64.], [220., 104., 98.], v / 161.)
        } else {
            mix([220., 104., 98.], [255., 192., 124.], (v - 161.) / 99.)
        };
        let water = (v - 265.).max(0.);
        let river = 914. + water * 0.18 + (water / 21.).sin() * water * 0.41;
        let glint = rand();
        for x in 0..W {
            let u = x as f32;
            let d = ((u - 915.).powi(2) + (v - 181.).powi(2)).sqrt();
            let mut c = mix(sky, [255., 181., 108.], (1. - d / 305.).max(0.).powi(2));
            c = mix(c, [255., 238., 191.], 62. - d);
            if v < 115. && rand() < 0.00068 {
                c = mix(c, [255., 239., 216.], rand() * 0.83);
            }
            if v > ridges[0][x] {
                c = [174., 83., 86.]
            }
            if v > ridges[1][x] {
                c = [119., 57., 76.]
            }
            if v > 265. && (u - river).abs() < water * 0.43 + glint * 2. {
                c = mix([115., 62., 83.], [255., 159., 99.], 0.3 + glint * 0.28);
            } else {
                if v > ridges[2][x] {
                    c = [66., 42., 64.]
                }
                if v > ridges[3][x] {
                    c = [25., 26., 39.]
                }
            }
            let shade = 0.87 * (1. - u / 950.).clamp(0., 1.);
            c = mix(c, [11., 15., 23.], shade);
            c = mix(c, [12., 13., 19.], (1. - v / 123.) * 0.58);
            let grain = (rand() - 0.5) * 4.;
            c = mix(c.map(|a| a + grain), [17., 18., 21.], (v - 282.) / 137.);
            pixels.push(Color32::from_rgb(c[0] as u8, c[1] as u8, c[2] as u8));
        }
    }
    egui::ColorImage::new([W, H], pixels)
}

fn tab(ui: &mut Ui, text: &str, active: bool) -> bool {
    let t = theme::current();
    let response = ui.add(
        egui::Button::new(RichText::new(text).size(15.).color(if active {
            t.text
        } else {
            Color32::from_gray(214)
        }))
        .frame(false),
    );
    if active {
        ui.painter()
            .circle_filled(response.rect.center_bottom() + vec2(0., 4.), 2.5, t.accent);
    }
    response.clicked()
}

fn scene(ui: &Ui, texture: &egui::TextureHandle, rect: Rect) {
    ui.painter().image(
        texture.id(),
        rect,
        Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
        Color32::WHITE,
    );
    for (x, y, s) in [
        (0.777, 0.333, 5.0),
        (0.797, 0.315, 6.),
        (0.809, 0.35, 4.),
        (0.83, 0.309, 3.),
    ] {
        let p = rect.min + vec2(x * rect.width(), y * rect.height());
        let c = Color32::from_rgb(56, 37, 49);
        ui.painter().line_segment([p - vec2(s, 2.), p], (1.5, c));
        ui.painter()
            .line_segment([p, p + vec2(s, -s * 0.7)], (1.5, c));
    }
}

fn cover(ui: &Ui, images: &mut Images, url: Option<&str>, rect: Rect, i: usize) {
    let px = (rect.width() * ui.ctx().pixels_per_point()).round() as u32;
    if let Some(texture) = url.and_then(|u| images.get(u, px)) {
        egui::Image::new(&texture)
            .corner_radius(6.)
            .paint_at(ui, rect);
        return;
    }
    let palette = [
        ([54, 44, 103], [171, 164, 252]),
        ([40, 82, 80], [168, 219, 186]),
        ([36, 52, 91], [93, 194, 233]),
        ([112, 51, 76], [255, 178, 166]),
        ([111, 58, 44], [255, 172, 110]),
    ];
    let (a, b) = palette[i % palette.len()];
    let rgb = |c: [u8; 3]| Color32::from_rgb(c[0], c[1], c[2]);
    let p = ui.painter().with_clip_rect(rect.shrink(1.));
    ui.painter().rect_filled(rect, 6., rgb(a));
    let w = rect.width();
    if i == 1 || i == 4 {
        let at = |x: f32, y: f32| rect.min + vec2(w * x, w * y);
        p.circle_filled(at(0.65, 0.33), w * 0.15, rgb(b));
        for (x, y, c) in [
            (0.25, 0.37, rgb(b).gamma_multiply(0.7)),
            (0.78, 0.48, Color32::from_rgb(20, 30, 37)),
        ] {
            p.add(egui::Shape::convex_polygon(
                vec![at(-0.4, 1.4), at(x, y), at(1.4, 1.4)],
                c,
                egui::Stroke::NONE,
            ));
        }
        return;
    }
    if i == 2 {
        for j in 0..12 {
            let points = (0..26)
                .map(|x| {
                    let u = x as f32 / 25.;
                    rect.min
                        + vec2(
                            u,
                            0.3 + j as f32 * 0.045 + 0.18 * (u * 5.8 + j as f32 * 0.08).sin(),
                        ) * w
                })
                .collect();
            p.add(egui::Shape::line(points, (1.2, rgb(b))));
        }
        return;
    }
    let origin = rect.center() + vec2(0.23, -0.16) * rect.width();
    for j in 0..8 {
        p.circle_stroke(
            origin,
            rect.width() * (0.09 + j as f32 * 0.11),
            (1.6, rgb(b)),
        );
    }
}

impl App {
    pub(super) fn dusk_panels(
        &mut self,
        ui: &mut Ui,
        snap: &Snapshot,
        pos: f64,
        out: &mut Vec<Action>,
    ) {
        let t = theme::current();
        let bounds = ui.ctx().content_rect();
        let home = self.page == Page::Home;
        let height = (bounds.width() * 0.331)
            .min(bounds.height() * 0.56)
            .clamp(275., 560.);
        let pad = (bounds.width() * 0.04).clamp(24., 72.) as i8;
        ui.painter().rect_filled(bounds, 0., t.bg);
        if home {
            let tex = self.dusk.sunset.get_or_insert_with(|| {
                ui.ctx()
                    .load_texture("Dusk sky", panorama(), egui::TextureOptions::LINEAR)
            });
            scene(
                ui,
                tex,
                Rect::from_min_size(bounds.min, vec2(bounds.width(), height)),
            );
        }
        if ui.input(|i| i.key_pressed(egui::Key::Escape))
            && self.dialog.is_none()
            && !self.features.tools
        {
            self.dusk.drawer = None;
        }
        let open_search = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::K));
        if open_search {
            self.dusk.focus_search = true;
            self.go(Page::Search);
        }
        let bar = egui::Frame::NONE.inner_margin(egui::Margin::symmetric(pad, 0));
        egui::Panel::top("dusk header")
            .show_separator_line(false)
            .frame(bar)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.set_height(68.);
                    let (logo, click) = ui.allocate_exact_size(vec2(121., 40.), Sense::click());
                    for (i, h) in [7., 17., 25., 14., 8.].iter().enumerate() {
                        let c = logo.left_center() + vec2(i as f32 * 5. + 2., 0.);
                        ui.painter().line_segment(
                            [c - vec2(0., h / 2.), c + vec2(0., h / 2.)],
                            (2.5, t.accent),
                        );
                    }
                    ui.painter().text(
                        logo.left_center() + vec2(33., -1.),
                        egui::Align2::LEFT_CENTER,
                        "ytmusic",
                        FontId::proportional(23.),
                        t.text,
                    );
                    if click.on_hover_text("Home").clicked() {
                        out.push(Action::Go(Page::Home));
                    }
                    if !home && icon_button(ui, Icon::Back, 34., false, "Back").clicked() {
                        self.go_back();
                    }
                    if self.page == Page::Search {
                        let reserved = if self.signed_in() { 386. } else { 466. };
                        let w = (ui.available_width() - reserved).clamp(180., 610.);
                        self.search_field(ui, w);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 15.;
                        self.account_menu(ui, out);
                        let queue = self.dusk.drawer == Some(Drawer::Queue);
                        if icon_button(ui, Icon::Queue, 36., queue, "Up next").clicked() {
                            self.dusk.drawer = (!queue).then_some(Drawer::Queue);
                        }
                        if icon_button(ui, Icon::Search, 36., false, "Search (Ctrl+K)").clicked() {
                            self.dusk.focus_search = true;
                            out.push(Action::Go(Page::Search));
                        }
                        let lib = self.dusk.drawer == Some(Drawer::Library);
                        if tab(ui, "Library", lib) {
                            self.dusk.drawer = (!lib).then_some(Drawer::Library);
                        }
                        if tab(ui, "Favorites", self.page == Page::Liked) {
                            out.push(Action::Go(Page::Liked));
                        }
                        if tab(ui, "Home", home && self.dusk.drawer.is_none()) {
                            out.push(Action::Go(Page::Home));
                        }
                    });
                });
                self.suggestions_ui(ui, out);
            });
        egui::Panel::bottom("dusk player")
            .show_separator_line(true)
            .frame(bar.fill(t.bg))
            .show(ui, |ui| self.dusk_player(ui, snap, pos, out));
        match self.dusk.drawer {
            Some(Drawer::Queue) => {
                egui::Panel::right("dusk queue")
                    .default_size(340.)
                    .min_size(285.)
                    .max_size(bounds.width() * 0.44)
                    .frame(egui::Frame::new().fill(t.panel).inner_margin(14))
                    .show(ui, |ui| self.queue_panel(ui, snap, out));
            }
            Some(Drawer::Library) => {
                egui::Panel::left("dusk library")
                    .resizable(false)
                    .exact_size(230.)
                    .frame(egui::Frame::new().fill(t.panel).inner_margin(10))
                    .show(ui, |ui| self.sidebar(ui, out));
            }
            None => {}
        }
        egui::CentralPanel::default().frame(bar).show(ui, |ui| {
            if self.page == Page::Home {
                self.dusk_home(ui, snap, out, height);
            } else {
                ui.add_space(10.);
                self.page_ui(ui, snap, out);
            }
        });
    }
}

impl App {
    fn dusk_player(&mut self, ui: &mut Ui, snap: &Snapshot, pos: f64, out: &mut Vec<Action>) {
        let t = theme::current();
        let item = snap.current.and_then(|i| snap.queue.get(i));
        if let Some((msg, at)) = &self.notice {
            if at.elapsed().as_secs_f64() < NOTICE_SECS {
                ui.add(egui::Label::new(RichText::new(msg).size(13.).color(t.accent)).truncate())
                    .on_hover_text(msg);
            }
        }
        ui.horizontal(|ui| {
            ui.set_height(86.);
            let wide = ui.available_width() > 990.;
            let w = (ui.available_width() * 0.21).clamp(172., 320.);
            let (rect, resp) = ui.allocate_exact_size(vec2(w, 54.), Sense::click());
            let art = Rect::from_min_size(rect.min, Vec2::splat(54.));
            let url = item.and_then(|it| {
                it.thumb
                    .clone()
                    .or_else(|| crate::api::video_thumb(&it.video_id))
            });
            cover(ui, &mut self.images, url.as_deref(), art, 4);
            let start = rect.min + vec2(67., 5.);
            let title = item.map_or("Nothing playing", |it| it.title.as_str());
            let artist = item.map_or("Find music", |it| it.artist.as_str());
            widgets::text_at(ui, start, title, 16., t.text, w - 69.);
            widgets::text_at(ui, start + vec2(0., 24.), artist, 13., t.weak, w - 69.);
            if resp.on_hover_text(format!("{title} · {artist}")).clicked() {
                out.push(Action::Go(if item.is_some() {
                    Page::Home
                } else {
                    Page::Search
                }));
            }
            if let Some(it) = item {
                let song = pages::song_of(it);
                let like = self
                    .likes
                    .get(&song.video_id)
                    .copied()
                    .or_else(|| recent_like(&self.loads, &song.video_id))
                    .unwrap_or(Like::Neutral);
                if self.signed_in() {
                    widgets::like_button(ui, &song, like, 32., out);
                }
                let r = icon_button(ui, Icon::More, 30., false, "Track actions");
                egui::Popup::menu(&r).show(|ui| {
                    let rc = widgets::RowCtx {
                        list: std::slice::from_ref(&song),
                        radio_on_play: false,
                        owned_playlist: None,
                        my_playlists: pages::my_playlists(&self.loads),
                        likes: &self.likes,
                        playing_id: None,
                        signed_in: self.signed_in(),
                        numbered: false,
                    };
                    widgets::song_menu(ui, &song, &rc, out);
                });
            }
            ui.add_space(if wide { 16. } else { 2. });
            if icon_button(ui, Icon::Prev, 38., false, "Previous").clicked() {
                self.cancel_pending_play();
                self.player.send(Command::Prev);
            }
            let playing = matches!(snap.status, Status::Playing | Status::Loading);
            let (r, b) = ui.allocate_exact_size(Vec2::splat(50.), Sense::click());
            ui.painter().circle_filled(
                r.center(),
                25.,
                if b.hovered() {
                    Color32::from_rgb(255, 183, 143)
                } else {
                    t.accent
                },
            );
            paint_icon(
                ui,
                r.shrink(13.),
                if playing { Icon::Pause } else { Icon::Play },
                t.on_accent,
            );
            if b.on_hover_text("Play / pause (Space)").clicked() {
                self.player.send(Command::PlayPause);
            }
            if icon_button(ui, Icon::Next, 38., false, "Next").clicked() {
                self.cancel_pending_play();
                self.player.send(Command::Next);
            }
            ui.add_space(if wide { 18. } else { 4. });
            let duration = snap
                .duration
                .or_else(|| item.and_then(|it| it.duration_secs.map(f64::from)))
                .unwrap_or(0.);
            self.transport_sliders(ui, snap, pos, duration);
        });
    }

    fn dusk_home(&mut self, ui: &mut Ui, snap: &Snapshot, out: &mut Vec<Action>, height: f32) {
        let t = theme::current();
        let item = snap.current.and_then(|i| snap.queue.get(i));
        let width = ui.available_width();
        let (hero, _) = ui.allocate_exact_size(
            vec2(width, (height - 72.).min(ui.available_height() * 0.66)),
            Sense::hover(),
        );
        let start = hero.left_center() + vec2(2., -67.);
        let label = match (item, snap.status) {
            (None, _) => "Y O U R   M U S I C",
            (_, Status::Playing) => "N O W   P L A Y I N G",
            (_, Status::Loading) => "L O A D I N G",
            (_, Status::Paused) => "P A U S E D",
            _ => "O N   D E C K",
        };
        widgets::text_at(ui, start, label, 13., t.accent, width);
        let title = item.map_or("Find your sound", |it| it.title.as_str());
        let size = (width * 0.061).clamp(36., 72.).min(hero.height() * 0.30);
        let max = if self.dusk.drawer.is_none() {
            width * 0.64
        } else {
            width - 10.
        };
        let font_size = size
            .min(max / (title.chars().count().max(1) as f32 * 0.50))
            .max(31.);
        let title_rect =
            widgets::text_at(ui, start + vec2(-2., 18.), title, font_size, t.text, max);
        if ui
            .interact(title_rect, ui.scope_id().with("dusk title"), Sense::click())
            .on_hover_text(title)
            .clicked()
        {
            if let Some(id) = item.and_then(|it| it.album_id.clone()) {
                out.push(Action::Go(Page::Album(id)));
            } else if item.is_none() {
                self.dusk.focus_search = true;
                out.push(Action::Go(Page::Search));
            }
        }
        let by = item.map_or("Search songs, artists, albums and podcasts", |it| {
            it.artist.as_str()
        });
        let ar = widgets::text_at(
            ui,
            title_rect.left_bottom() + vec2(2., 6.),
            by,
            19.,
            Color32::from_rgb(239, 225, 221),
            max,
        );
        if ui
            .interact(ar, ui.scope_id().with("dusk artist"), Sense::click())
            .clicked()
        {
            if let Some(id) = item.and_then(|it| it.artist_id.clone()) {
                out.push(Action::Go(Page::Artist(id)));
            } else if item.is_none() {
                self.dusk.focus_search = true;
                out.push(Action::Go(Page::Search));
            }
        }
        if let Some(n) = &snap.now {
            let quality = format!(
                "{}   ·   {} kbps   ·   itag {}{}",
                n.format.codec,
                n.format.bitrate_bps / 1000,
                n.format.itag,
                if n.degraded {
                    "   ·   Lower quality"
                } else {
                    ""
                }
            );
            let r = widgets::text_at(
                ui,
                ar.left_bottom() + vec2(0., 10.),
                &quality,
                13.,
                t.weak,
                max,
            );
            if ui
                .interact(r, ui.scope_id().with("quality"), Sense::click())
                .on_hover_text("Playback diagnostics")
                .clicked()
            {
                self.features.tools = true;
            }
        }
        egui::ScrollArea::vertical()
            .id_salt("dusk feed")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut songs = recent(&self.loads);
                let history = !songs.is_empty();
                if !history {
                    songs.extend(snap.queue.iter().take(4).map(pages::song_of));
                }
                if songs.is_empty() {
                    ui.add_space(10.);
                    ui.horizontal_wrapped(|ui| {
                        if theme::pill(ui, Some(Icon::Search), "Search music", true).clicked() {
                            self.dusk.focus_search = true;
                            out.push(Action::Go(Page::Search));
                        }
                        if self.signed_in() {
                            if theme::pill(ui, Some(Icon::Note), "My playlists", false).clicked() {
                                out.push(Action::Go(Page::LibPlaylists));
                            }
                            if matches!(self.loads.get(&Page::History), Some(Load::Failed(_)))
                                && ui.button("Retry history").clicked()
                            {
                                out.push(Action::Reload(Page::History));
                            }
                        } else if theme::pill(
                            ui,
                            Some(Icon::Person),
                            "Sign in for your library",
                            false,
                        )
                        .clicked()
                        {
                            out.push(Action::Go(Page::SignIn));
                        }
                    });
                } else {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(if history { "On repeat" } else { "Your queue" })
                                .size(23.)
                                .strong(),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if tab(ui, "View all", false) {
                                if history {
                                    out.push(Action::Go(Page::History));
                                } else {
                                    self.dusk.drawer = Some(Drawer::Queue);
                                }
                            }
                            if history
                                && icon_button(ui, Icon::Reload, 29., false, "Refresh history")
                                    .clicked()
                            {
                                out.push(Action::Reload(Page::History));
                            }
                        });
                    });
                    ui.add_space(6.);
                    let cols = if ui.available_width() < 740. { 2 } else { 4 };
                    let w = (ui.available_width() - 12. * (cols as f32 - 1.)) / cols as f32;
                    for (row, chunk) in songs.chunks(cols).enumerate() {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 12.;
                            for (col, s) in chunk.iter().enumerate() {
                                let i = row * cols + col;
                                let (rect, resp) =
                                    ui.allocate_exact_size(vec2(w, 80.), Sense::click());
                                ui.painter().rect_filled(
                                    rect,
                                    12.,
                                    if resp.hovered() {
                                        t.hover
                                    } else {
                                        Color32::from_rgb(30, 31, 35)
                                    },
                                );
                                let a = Rect::from_min_size(
                                    rect.min + Vec2::splat(9.),
                                    Vec2::splat(62.),
                                );
                                let url = s
                                    .thumb
                                    .clone()
                                    .or_else(|| crate::api::video_thumb(&s.video_id));
                                cover(ui, &mut self.images, url.as_deref(), a, i);
                                let p = rect.min + vec2(83., 18.);
                                widgets::text_at(ui, p, &s.title, 15.5, t.text, w - 92.);
                                widgets::text_at(
                                    ui,
                                    p + vec2(0., 23.),
                                    &s.artist,
                                    13.5,
                                    t.weak,
                                    w - 92.,
                                );
                                resp.context_menu(|ui| {
                                    let rc = widgets::RowCtx {
                                        list: &songs,
                                        radio_on_play: false,
                                        owned_playlist: None,
                                        my_playlists: pages::my_playlists(&self.loads),
                                        likes: &self.likes,
                                        playing_id: None,
                                        signed_in: self.signed_in(),
                                        numbered: false,
                                    };
                                    widgets::song_menu(ui, s, &rc, out);
                                });
                                if resp
                                    .on_hover_text(format!("{} · {}", s.title, s.artist))
                                    .clicked()
                                {
                                    if history {
                                        out.push(Action::PlayList {
                                            songs: songs.clone(),
                                            start: i,
                                            shuffle: false,
                                        });
                                    } else {
                                        self.cancel_pending_play();
                                        self.player.send(Command::Jump(i));
                                    }
                                }
                            }
                        });
                    }
                }
                ui.add_space(6.);
                self.home_extras(ui, snap, out);
                if history {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Artist radio").color(t.weak).size(14.));
                        ui.add_space(4.);
                        let mut artists = std::collections::HashSet::new();
                        for s in &songs {
                            if !s.artist.is_empty()
                                && !s
                                    .album_id
                                    .as_deref()
                                    .is_some_and(|id| id.starts_with("MPSP"))
                                && artists.insert(&s.artist)
                                && theme::pill(
                                    ui,
                                    Some(Icon::Radio),
                                    &s.artist.chars().take(24).collect::<String>(),
                                    false,
                                )
                                .on_hover_text(&s.artist)
                                .clicked()
                            {
                                out.push(Action::Radio(s.clone()));
                            }
                        }
                    });
                }
            });
    }
}

fn history_rows(loads: &HashMap<Page, Load>) -> impl Iterator<Item = &Song> {
    let groups = match loads.get(&Page::History) {
        Some(Load::Ready(data)) => match &**data {
            Data::History(groups) => groups.as_slice(),
            _ => &[],
        },
        _ => &[],
    };
    groups.iter().flat_map(|g| &g.songs).take(100)
}

fn recent_like(loads: &HashMap<Page, Load>, id: &str) -> Option<Like> {
    history_rows(loads)
        .find(|s| s.video_id == id)
        .and_then(|s| s.like)
}

fn recent(loads: &HashMap<Page, Load>) -> Vec<Song> {
    let mut counts = HashMap::new();
    let mut songs = Vec::new();
    for song in history_rows(loads) {
        let count = counts.entry(song.video_id.as_str()).or_insert(0usize);
        if *count == 0 {
            songs.push(song);
        }
        *count += 1;
    }
    songs.sort_by_key(|s| std::cmp::Reverse(counts[s.video_id.as_str()]));
    songs.into_iter().take(4).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeat_picks_rank_unique_tracks_and_keep_recent_ties() {
        let songs = ["a", "b", "c", "b", "d", "e", "e"].map(|id| Song {
            video_id: id.to_owned(),
            title: id.to_owned(),
            artist: String::new(),
            artist_id: None,
            album: None,
            album_id: None,
            duration: String::new(),
            thumb: None,
            like: None,
        });
        let mut loads = HashMap::new();
        loads.insert(
            Page::History,
            Load::Ready(Box::new(Data::History(vec![HistoryGroup {
                period: String::new(),
                songs: songs.into(),
            }]))),
        );
        let ids: Vec<_> = recent(&loads).into_iter().map(|s| s.video_id).collect();
        assert_eq!(ids, ["b", "e", "a", "c"]);
    }
}
