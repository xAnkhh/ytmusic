//! Desktop themes, drawn icons and the few custom widgets the layout uses.
//!
//! Icons are painted as shapes (not emoji glyphs), so they follow the theme's colours and
//! look the same on every machine.

use egui::epaint::{PathShape, PathStroke};
use egui::{Color32, CornerRadius, Pos2, Rect, Response, Sense, Stroke, Ui, Vec2, pos2, vec2};
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeId {
    Dusk,
    Onyx,
    Graphite,
    Paper,
}

impl ThemeId {
    pub const ALL: [ThemeId; 4] = [ThemeId::Dusk, ThemeId::Onyx, ThemeId::Graphite, ThemeId::Paper];

    pub fn name(self) -> &'static str {
        match self {
            ThemeId::Dusk => "Dusk",
            ThemeId::Onyx => "Onyx",
            ThemeId::Graphite => "Graphite",
            ThemeId::Paper => "Paper",
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            ThemeId::Dusk => "Sunset panorama, compact player",
            ThemeId::Onyx => "Black, flat, white highlights",
            ThemeId::Graphite => "Dark grey, framed panels",
            ThemeId::Paper => "Light: white with black",
        }
    }

    fn parse(s: &str) -> Option<ThemeId> {
        ThemeId::ALL.into_iter().find(|t| t.name().eq_ignore_ascii_case(s.trim()))
    }

    fn theme(self) -> &'static Theme {
        match self {
            ThemeId::Dusk => &DUSK,
            ThemeId::Onyx => &ONYX,
            ThemeId::Graphite => &GRAPHITE,
            ThemeId::Paper => &PAPER,
        }
    }
}

/// Colours and shape of one theme.
pub struct Theme {
    pub id: ThemeId,
    pub dark: bool,
    /// Window background (shows between framed panels).
    pub bg: Color32,
    /// Panel fill.
    pub panel: Color32,
    /// Buttons, inputs, placeholders.
    pub raised: Color32,
    pub border: Color32,
    pub text: Color32,
    pub weak: Color32,
    pub hover: Color32,
    /// The playing row, the current queue item.
    pub active_row: Color32,
    /// Primary button and selected nav item.
    pub accent: Color32,
    pub on_accent: Color32,
    /// Panels drawn as separate rounded cards (otherwise flat with hairlines).
    pub framed: bool,
}

static DUSK: Theme = Theme {
    id: ThemeId::Dusk,
    dark: true,
    bg: Color32::from_rgb(17, 18, 21),
    panel: Color32::from_rgb(23, 24, 28),
    raised: Color32::from_rgb(33, 34, 39),
    border: Color32::from_rgb(53, 54, 59),
    text: Color32::from_rgb(248, 246, 242),
    weak: Color32::from_rgb(183, 183, 189),
    hover: Color32::from_rgb(43, 44, 50),
    active_row: Color32::from_rgb(58, 43, 41),
    accent: Color32::from_rgb(255, 153, 110),
    on_accent: Color32::from_rgb(22, 18, 18),
    framed: false,
};

static ONYX: Theme = Theme {
    id: ThemeId::Onyx,
    dark: true,
    bg: Color32::from_rgb(0, 0, 0),
    panel: Color32::from_rgb(8, 8, 8),
    raised: Color32::from_rgb(24, 24, 24),
    border: Color32::from_rgb(38, 38, 38),
    text: Color32::from_rgb(242, 242, 242),
    weak: Color32::from_rgb(140, 140, 140),
    hover: Color32::from_rgb(22, 22, 22),
    active_row: Color32::from_rgb(30, 30, 30),
    accent: Color32::from_rgb(255, 255, 255),
    on_accent: Color32::from_rgb(0, 0, 0),
    framed: false,
};

static GRAPHITE: Theme = Theme {
    id: ThemeId::Graphite,
    dark: true,
    bg: Color32::from_rgb(14, 14, 14),
    panel: Color32::from_rgb(28, 28, 28),
    raised: Color32::from_rgb(40, 40, 40),
    border: Color32::from_rgb(52, 52, 52),
    text: Color32::from_rgb(232, 232, 232),
    weak: Color32::from_rgb(150, 150, 150),
    hover: Color32::from_rgb(38, 38, 38),
    active_row: Color32::from_rgb(48, 48, 48),
    accent: Color32::from_rgb(222, 222, 222),
    on_accent: Color32::from_rgb(20, 20, 20),
    framed: true,
};

static PAPER: Theme = Theme {
    id: ThemeId::Paper,
    dark: false,
    bg: Color32::from_rgb(226, 226, 226),
    panel: Color32::from_rgb(250, 250, 250),
    raised: Color32::from_rgb(236, 236, 236),
    border: Color32::from_rgb(214, 214, 214),
    text: Color32::from_rgb(17, 17, 17),
    weak: Color32::from_rgb(105, 105, 105),
    hover: Color32::from_rgb(238, 238, 238),
    active_row: Color32::from_rgb(228, 228, 228),
    accent: Color32::from_rgb(17, 17, 17),
    on_accent: Color32::from_rgb(255, 255, 255),
    framed: true,
};

static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn current() -> &'static Theme {
    ThemeId::ALL[CURRENT.load(Ordering::Relaxed) as usize % ThemeId::ALL.len()].theme()
}

fn settings_path() -> std::path::PathBuf {
    crate::paths::config_dir().join("ui.json")
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct UiSettings {
    theme: String,
}

/// Saved theme, or `YTMUSIC_THEME` (used for screenshots), or Dusk.
pub fn load_saved() -> ThemeId {
    if let Some(t) = std::env::var("YTMUSIC_THEME").ok().and_then(|s| ThemeId::parse(&s)) {
        return t;
    }
    std::fs::read(settings_path())
        .ok()
        .and_then(|b| serde_json::from_slice::<UiSettings>(&b).ok())
        .and_then(|s| ThemeId::parse(&s.theme))
        .unwrap_or(ThemeId::Dusk)
}

pub fn save(id: ThemeId) {
    let _ = std::fs::create_dir_all(crate::paths::config_dir());
    let _ = std::fs::write(settings_path(), serde_json::to_vec(&UiSettings { theme: id.name().into() }).unwrap_or_default());
}

/// Make `id` current and restyle egui to match.
pub fn apply(ctx: &egui::Context, id: ThemeId) {
    CURRENT.store(ThemeId::ALL.iter().position(|t| *t == id).unwrap_or(0) as u8, Ordering::Relaxed);
    let t = id.theme();
    let mut v = if t.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.panel_fill = t.panel;
    v.window_fill = t.panel;
    v.window_stroke = Stroke::new(1.0, t.border);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(10);
    v.extreme_bg_color = t.raised;
    v.text_edit_bg_color = Some(t.raised);
    v.faint_bg_color = t.raised;
    v.hyperlink_color = t.text;
    v.warn_fg_color = t.text;
    v.error_fg_color = t.text;
    v.override_text_color = None;
    v.weak_text_color = Some(t.weak);
    v.selection.bg_fill = if t.dark { Color32::from_gray(90) } else { Color32::from_gray(190) };
    v.selection.stroke = Stroke::new(1.0, t.text);
    let r = CornerRadius::same(8);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = t.panel;
    w.noninteractive.weak_bg_fill = t.panel;
    w.noninteractive.bg_stroke = Stroke::new(1.0, t.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0, t.text);
    w.noninteractive.corner_radius = r;
    for (wv, fill) in [(&mut w.inactive, t.raised), (&mut w.hovered, t.hover), (&mut w.active, t.active_row), (&mut w.open, t.active_row)] {
        wv.bg_fill = fill;
        wv.weak_bg_fill = fill;
        wv.bg_stroke = Stroke::new(1.0, t.border);
        wv.fg_stroke = Stroke::new(1.5, t.text);
        wv.corner_radius = r;
        wv.expansion = 0.0;
    }
    w.hovered.bg_stroke = Stroke::new(1.0, t.weak);
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        use egui::{FontFamily, FontId, TextStyle};
        s.text_styles.insert(TextStyle::Body, FontId::new(14.5, FontFamily::Proportional));
        s.text_styles.insert(TextStyle::Button, FontId::new(14.5, FontFamily::Proportional));
        s.text_styles.insert(TextStyle::Small, FontId::new(12.0, FontFamily::Proportional));
        s.text_styles.insert(TextStyle::Heading, FontId::new(22.0, FontFamily::Proportional));
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.button_padding = vec2(10.0, 5.0);
        s.spacing.menu_margin = egui::Margin::same(8);
        s.spacing.scroll.floating = true;
        s.spacing.scroll.bar_width = 6.0;
    });
}

/// Frame for a panel: a rounded card (framed themes) or a flat fill.
pub fn panel_frame(pad: f32, gap_l: f32, gap_r: f32, gap_t: f32, gap_b: f32) -> egui::Frame {
    let t = current();
    let f = egui::Frame::new().fill(t.panel).inner_margin(egui::Margin::same(pad as i8));
    if t.framed {
        f.corner_radius(CornerRadius::same(14))
            .stroke(Stroke::new(1.0, t.border))
            .outer_margin(egui::Margin { left: gap_l as i8, right: gap_r as i8, top: gap_t as i8, bottom: gap_b as i8 })
    } else {
        f
    }
}

// ----- icons -------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Play,
    Pause,
    Prev,
    Next,
    Shuffle,
    Repeat,
    RepeatOne,
    Heart,
    HeartFilled,
    Volume,
    VolumeMuted,
    Search,
    More,
    Drag,
    Back,
    Note,
    Disc,
    Person,
    Clock,
    Bars,
    Plus,
    Close,
    Reload,
    Radio,
    Check,
    Dislike,
    PlaylistAdd,
    Queue,
    Mic,
}

/// Paint `icon` to fill `rect` (square) in `color`.
pub fn paint_icon(ui: &Ui, rect: Rect, icon: Icon, color: Color32) {
    let p = ui.painter();
    let s = rect.width().min(rect.height());
    let o = rect.center() - vec2(s / 2.0, s / 2.0);
    let at = |x: f32, y: f32| -> Pos2 { pos2(o.x + x * s, o.y + y * s) };
    let w = (s * 0.085).max(1.4);
    let st = Stroke::new(w, color);
    let line = |pts: Vec<Pos2>| {
        p.add(PathShape::line(pts, PathStroke::new(w, color)));
    };
    let poly = |pts: Vec<Pos2>| {
        p.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
    };
    let arrow = |tip: Pos2, dir: Vec2| {
        let d = dir.normalized() * s * 0.13;
        let n = vec2(-d.y, d.x);
        line(vec![tip - d + n, tip, tip - d - n]);
    };
    let arc = |c: Pos2, r: f32, a0: f32, a1: f32| -> Vec<Pos2> {
        (0..=16).map(|i| a0 + (a1 - a0) * i as f32 / 16.0).map(|a| pos2(c.x + r * a.cos(), c.y + r * a.sin())).collect()
    };
    match icon {
        Icon::Play => poly(vec![at(0.3, 0.2), at(0.82, 0.5), at(0.3, 0.8)]),
        Icon::Pause => {
            p.rect_filled(Rect::from_min_max(at(0.27, 0.22), at(0.42, 0.78)), 1.5, color);
            p.rect_filled(Rect::from_min_max(at(0.58, 0.22), at(0.73, 0.78)), 1.5, color);
        }
        Icon::Prev => {
            p.rect_filled(Rect::from_min_max(at(0.22, 0.25), at(0.32, 0.75)), 1.0, color);
            poly(vec![at(0.78, 0.25), at(0.78, 0.75), at(0.34, 0.5)]);
        }
        Icon::Next => {
            p.rect_filled(Rect::from_min_max(at(0.68, 0.25), at(0.78, 0.75)), 1.0, color);
            poly(vec![at(0.22, 0.25), at(0.66, 0.5), at(0.22, 0.75)]);
        }
        Icon::Shuffle => {
            line(vec![at(0.14, 0.3), at(0.34, 0.3), at(0.62, 0.7), at(0.84, 0.7)]);
            line(vec![at(0.14, 0.7), at(0.34, 0.7), at(0.62, 0.3), at(0.84, 0.3)]);
            arrow(at(0.86, 0.3), vec2(1.0, 0.0));
            arrow(at(0.86, 0.7), vec2(1.0, 0.0));
        }
        Icon::Repeat | Icon::RepeatOne => {
            line(vec![at(0.2, 0.56), at(0.2, 0.34), at(0.8, 0.34)]);
            arrow(at(0.82, 0.34), vec2(1.0, 0.0));
            line(vec![at(0.8, 0.44), at(0.8, 0.66), at(0.2, 0.66)]);
            arrow(at(0.18, 0.66), vec2(-1.0, 0.0));
            if icon == Icon::RepeatOne {
                p.rect_filled(Rect::from_min_max(at(0.46, 0.42), at(0.54, 0.6)), 0.0, color);
            }
        }
        Icon::Heart | Icon::HeartFilled => {
            // Two circles and a wedge to the tip. The outline is drawn as separate pieces
            // (no sharp joins, which egui draws as long miter spikes).
            let (l, r, rad) = (at(0.33, 0.40), at(0.67, 0.40), s * 0.18);
            let tip = at(0.5, 0.84);
            let (tl, tr) = (at(0.167, 0.476), at(0.833, 0.476));
            if icon == Icon::HeartFilled {
                p.circle_filled(l, rad, color);
                p.circle_filled(r, rad, color);
                poly(vec![l, r, tr, tip, tl]);
            } else {
                let d = std::f32::consts::PI / 180.0;
                line(arc(l, rad, 155.0 * d, 341.0 * d));
                line(arc(r, rad, 199.0 * d, 385.0 * d));
                line(vec![tl, tip]);
                line(vec![tr, tip]);
                p.circle_filled(tip, w / 2.0, color);
            }
        }
        Icon::Volume | Icon::VolumeMuted => {
            poly(vec![at(0.14, 0.38), at(0.3, 0.38), at(0.5, 0.2), at(0.5, 0.8), at(0.3, 0.62), at(0.14, 0.62)]);
            if icon == Icon::Volume {
                line(arc(at(0.5, 0.5), s * 0.16, -0.9, 0.9));
                line(arc(at(0.5, 0.5), s * 0.3, -0.9, 0.9));
            } else {
                line(vec![at(0.62, 0.38), at(0.84, 0.62)]);
                line(vec![at(0.84, 0.38), at(0.62, 0.62)]);
            }
        }
        Icon::Search => {
            p.circle_stroke(at(0.44, 0.44), s * 0.24, st);
            line(vec![at(0.62, 0.62), at(0.82, 0.82)]);
        }
        Icon::More => {
            for x in [0.28, 0.5, 0.72] {
                p.circle_filled(at(x, 0.5), s * 0.06, color);
            }
        }
        Icon::Drag => {
            for x in [0.4, 0.6] {
                for y in [0.3, 0.5, 0.7] {
                    p.circle_filled(at(x, y), s * 0.055, color);
                }
            }
        }
        Icon::Back => {
            line(vec![at(0.8, 0.5), at(0.22, 0.5)]);
            arrow(at(0.2, 0.5), vec2(-1.0, 0.0));
        }
        Icon::Note => {
            p.circle_filled(at(0.36, 0.72), s * 0.13, color);
            line(vec![at(0.48, 0.72), at(0.48, 0.18), at(0.76, 0.28)]);
        }
        Icon::Disc => {
            p.circle_stroke(at(0.5, 0.5), s * 0.36, st);
            p.circle_filled(at(0.5, 0.5), s * 0.09, color);
        }
        Icon::Person => {
            p.circle_filled(at(0.5, 0.33), s * 0.15, color);
            poly(arc(at(0.5, 0.86), s * 0.31, std::f32::consts::PI, std::f32::consts::TAU));
        }
        Icon::Clock => {
            p.circle_stroke(at(0.5, 0.5), s * 0.36, st);
            line(vec![at(0.5, 0.28), at(0.5, 0.5), at(0.66, 0.6)]);
        }
        Icon::Bars => {
            for (x, h) in [(0.28, 0.3), (0.5, 0.55), (0.72, 0.4)] {
                p.rect_filled(Rect::from_min_max(at(x - 0.07, 0.78 - h), at(x + 0.07, 0.78)), 1.0, color);
            }
        }
        Icon::Plus => {
            line(vec![at(0.5, 0.2), at(0.5, 0.8)]);
            line(vec![at(0.2, 0.5), at(0.8, 0.5)]);
        }
        Icon::Mic => {
            p.rect_filled(Rect::from_min_max(at(0.36, 0.1), at(0.64, 0.58)), s * 0.14, color);
            line(arc(at(0.5, 0.44), s * 0.28, 0.0, std::f32::consts::PI));
            line(vec![at(0.5, 0.72), at(0.5, 0.9)]);
            line(vec![at(0.34, 0.9), at(0.66, 0.9)]);
        }
        Icon::Check => line(vec![at(0.2, 0.52), at(0.42, 0.74), at(0.82, 0.28)]),
        Icon::Dislike => {
            // Thumb down: cuff, hand, thumb.
            p.rect_filled(Rect::from_min_max(at(0.76, 0.16), at(0.92, 0.6)), 1.0, color);
            poly(vec![at(0.26, 0.16), at(0.7, 0.16), at(0.7, 0.6), at(0.12, 0.6), at(0.1, 0.5)]);
            poly(vec![at(0.36, 0.56), at(0.7, 0.56), at(0.5, 0.92), at(0.38, 0.88)]);
        }
        Icon::Queue => {
            line(vec![at(0.06, 0.22), at(0.93, 0.22)]);
            line(vec![at(0.06, 0.48), at(0.93, 0.48)]);
            line(vec![at(0.06, 0.74), at(0.48, 0.74)]);
            poly(vec![at(0.65, 0.61), at(0.93, 0.77), at(0.65, 0.93)]);
        }
        Icon::PlaylistAdd => {
            line(vec![at(0.1, 0.28), at(0.62, 0.28)]);
            line(vec![at(0.1, 0.48), at(0.62, 0.48)]);
            line(vec![at(0.1, 0.68), at(0.42, 0.68)]);
            line(vec![at(0.74, 0.5), at(0.74, 0.88)]);
            line(vec![at(0.55, 0.69), at(0.93, 0.69)]);
        }
        Icon::Close => {
            line(vec![at(0.27, 0.27), at(0.73, 0.73)]);
            line(vec![at(0.73, 0.27), at(0.27, 0.73)]);
        }
        Icon::Reload => {
            line(arc(at(0.5, 0.5), s * 0.28, -1.2, 4.2));
            arrow(at(0.5, 0.5) + vec2((-1.2f32).cos(), (-1.2f32).sin()) * s * 0.28, vec2(1.0, 0.25));
        }
        Icon::Radio => {
            p.circle_filled(at(0.5, 0.5), s * 0.08, color);
            line(arc(at(0.5, 0.5), s * 0.2, -0.8, 0.8));
            line(arc(at(0.5, 0.5), s * 0.2, std::f32::consts::PI - 0.8, std::f32::consts::PI + 0.8));
            line(arc(at(0.5, 0.5), s * 0.34, -0.8, 0.8));
            line(arc(at(0.5, 0.5), s * 0.34, std::f32::consts::PI - 0.8, std::f32::consts::PI + 0.8));
        }
    }
}

// ----- widgets -------------------------------------------------------------------------------

/// A borderless icon button (hover circle). `on` draws it highlighted (toggles).
pub fn icon_button(ui: &mut Ui, icon: Icon, size: f32, on: bool, tip: &str) -> Response {
    let t = current();
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    if ui.is_rect_visible(rect) {
        if on {
            ui.painter().rect_filled(rect, CornerRadius::same((size / 4.0) as u8), t.raised);
        } else if resp.hovered() {
            ui.painter().rect_filled(rect, CornerRadius::same((size / 4.0) as u8), t.hover);
        }
        let c = if on || resp.hovered() { t.text } else { t.weak };
        paint_icon(ui, rect.shrink(size * 0.22), icon, c);
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if tip.is_empty() { resp } else { resp.on_hover_text(tip) }
}

/// A square button with a border (transport prev/next).
pub fn square_button(ui: &mut Ui, icon: Icon, size: Vec2, primary: bool, tip: &str) -> Response {
    let t = current();
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let r = CornerRadius::same(10);
        let (fill, fg) = if primary {
            (if resp.hovered() { t.accent.gamma_multiply(0.85) } else { t.accent }, t.on_accent)
        } else {
            (if resp.hovered() { t.hover } else { t.raised }, t.text)
        };
        ui.painter().rect(rect, r, fill, Stroke::new(1.0, if primary { fill } else { t.border }), egui::StrokeKind::Inside);
        let side = size.y * if primary { 0.5 } else { 0.48 };
        paint_icon(ui, Rect::from_center_size(rect.center(), Vec2::splat(side)), icon, fg);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip)
}

/// A rounded pill with an optional icon and a label: filled (primary) or outlined.
pub fn pill(ui: &mut Ui, icon: Option<Icon>, label: &str, primary: bool) -> Response {
    let t = current();
    let font = egui::FontId::proportional(15.0);
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, t.text);
    let icon_w = if icon.is_some() { 26.0 } else { 0.0 };
    let size = vec2(galley.size().x + icon_w + 30.0, 38.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let r = CornerRadius::same(10);
        let (fill, fg, stroke) = if primary {
            (if resp.hovered() { t.accent.gamma_multiply(0.85) } else { t.accent }, t.on_accent, Stroke::NONE)
        } else {
            (if resp.hovered() { t.hover } else { t.panel }, t.text, Stroke::new(1.0, t.border))
        };
        ui.painter().rect(rect, r, fill, stroke, egui::StrokeKind::Inside);
        let mut x = rect.left() + 15.0;
        if let Some(i) = icon {
            paint_icon(ui, Rect::from_min_size(pos2(x - 2.0, rect.center().y - 10.0), Vec2::splat(20.0)), i, fg);
            x += icon_w;
        }
        ui.painter().galley_with_override_text_color(pos2(x, rect.center().y - galley.size().y / 2.0), galley, fg);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Sidebar entry: icon + label, full width; the selected one is a filled pill.
pub fn nav_item(ui: &mut Ui, icon: Option<Icon>, label: &str, selected: bool) -> Response {
    let t = current();
    let w = ui.available_width();
    let h = if icon.is_some() { 38.0 } else { 32.0 };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    if ui.is_rect_visible(rect) {
        let r = CornerRadius::same(9);
        let (fill, fg) = if selected {
            (Some(t.accent), t.on_accent)
        } else if resp.hovered() {
            (Some(t.hover), t.text)
        } else {
            (None, t.text)
        };
        if let Some(f) = fill {
            ui.painter().rect_filled(rect, r, f);
        }
        let mut x = rect.left() + 12.0;
        if let Some(i) = icon {
            paint_icon(ui, Rect::from_min_size(pos2(x, rect.center().y - 10.0), Vec2::splat(20.0)), i, fg);
            x += 32.0;
        }
        let size = if icon.is_some() { 15.5 } else { 14.5 };
        let galley = ui.painter().layout(label.to_string(), egui::FontId::proportional(size), fg, rect.right() - x - 8.0);
        let galley = if galley.rows.len() > 1 {
            // One line only: elide.
            let mut job = egui::text::LayoutJob::simple_singleline(label.to_string(), egui::FontId::proportional(size), fg);
            job.wrap = egui::text::TextWrapping::truncate_at_width(rect.right() - x - 8.0);
            ui.painter().layout_job(job)
        } else {
            galley
        };
        ui.painter().galley(pos2(x, rect.center().y - galley.size().y / 2.0), galley, fg);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A thin bar slider (seek, volume). Returns `Some(value)` while dragged/clicked, and whether
/// the drag ended this frame.
pub fn bar_slider(ui: &mut Ui, value: f64, max: f64, width: f32, enabled: bool) -> (Option<f64>, bool) {
    let t = current();
    let h = 18.0;
    let sense = if enabled { Sense::click_and_drag() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(width, h), sense);
    let frac = if max > 0.0 { (value / max).clamp(0.0, 1.0) as f32 } else { 0.0 };
    let mut out = None;
    if enabled && (resp.dragged() || resp.clicked()) {
        if let Some(pos) = resp.interact_pointer_pos() {
            out = Some((((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64) * max);
        }
    }
    let shown = out.map(|v| (v / max.max(1e-9)) as f32).unwrap_or(frac);
    if ui.is_rect_visible(rect) {
        let rail = Rect::from_min_max(pos2(rect.left(), rect.center().y - 2.0), pos2(rect.right(), rect.center().y + 2.0));
        ui.painter().rect_filled(rail, 2.0, t.border);
        let x = rect.left() + rect.width() * shown;
        if enabled {
            ui.painter().rect_filled(Rect::from_min_max(rail.min, pos2(x, rail.max.y)), 2.0, t.accent);
            let rad = if resp.hovered() || resp.dragged() { 7.5 } else { 6.0 };
            ui.painter().circle(pos2(x, rect.center().y), rad, t.accent, Stroke::new(1.5, t.panel));
        }
    }
    if enabled {
        let _ = resp.clone().on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    (out, resp.drag_stopped() || (resp.clicked() && !resp.dragged()))
}
