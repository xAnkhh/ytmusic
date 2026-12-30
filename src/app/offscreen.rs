//! Draws the window into an image, without opening one: no window, no network (the runtime
//! never runs), no audio, no user data (all folders point at a temp folder). To look at it:
//!   $env:YTMUSIC_SHOTS="C:\some\folder"; cargo test --release offscreen
//! writes .bmp files there. Without the variable it only checks that every page draws.

use super::*;
use egui::{Event as Ev, Pos2, pos2, vec2};

const W: usize = 1280;

fn song(i: usize) -> Song {
    Song {
        video_id: format!("vid{i}"),
        title: format!("Example song number {i}"),
        artist: "Example Artist".into(),
        artist_id: Some("UCx".into()),
        album: Some("Example Album".into()),
        album_id: Some("MPREx".into()),
        duration: "3:45".into(),
        thumb: None,
        like: None,
    }
}

fn render(sw: &mut egui_software_backend::EguiSoftwareRender, app: &mut App, ctx: &egui::Context, snap: &Snapshot, w: usize, h: usize, name: &str, events: Vec<Vec<Ev>>) {
    let mut buf = vec![[0u8; 4]; w * h];
    let mut frames = events;
    frames.extend([vec![], vec![], vec![]]);
    let mut time = ctx.input(|i| i.time);
    for ev in frames {
        time += 0.4;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(w as f32, h as f32))),
            time: Some(time),
            events: ev,
            ..Default::default()
        };
        let mut out = vec![];
        let mut o = ctx.run_ui(input, |ui| {
            app.panels(ui, snap, 42.0, &mut out);
            app.player_tools(ui.ctx(), snap, 42.0);
        });
        let jobs = ctx.tessellate(o.shapes, o.pixels_per_point);
        let mut b = egui_software_backend::BufferMutRef::new(&mut buf, w, h);
        sw.render(&mut b, &jobs, &o.textures_delta, o.pixels_per_point);
        o.textures_delta.clear();
    }
    let Some(dir) = std::env::var_os("YTMUSIC_SHOTS") else { return };
    let n = (w * h * 4) as u32;
    let mut f = b"BM".to_vec();
    for v in [54 + n, 0, 54, 40, w as u32, (-(h as i32)) as u32, 1 | 32 << 16, 0, n, 0, 0, 0, 0] {
        f.extend(v.to_le_bytes());
    }
    f.extend(buf.iter().flat_map(|p| [p[0], p[1], p[2], 255]));
    std::fs::write(std::path::Path::new(&dir).join(format!("{name}.bmp")), f).unwrap();
}

fn click(x: f32, y: f32, button: egui::PointerButton) -> Vec<Vec<Ev>> {
    let b = |pressed| Ev::PointerButton { pos: pos2(x, y), button, pressed, modifiers: Default::default() };
    vec![vec![Ev::PointerMoved(pos2(x, y))], vec![b(true)], vec![b(false)]]
}

#[test]
fn offscreen() {
    let tmp = std::env::temp_dir().join(format!("ytmusic-offscreen-{}", std::process::id()));
    crate::paths::set_roots(tmp.join("config"), tmp.join("local"));
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let h = rt.handle().clone();
    let ctx = egui::Context::default();
    theme::apply(&ctx, theme::ThemeId::Graphite);
    let fake = CookieJar::parse_netscape(".youtube.com\tTRUE\t/\tTRUE\t0\tSAPISID\tfake\n");
    let jar = Arc::new(CookieJar::from_cookies(tmp.join("jar"), fake));
    let chain = Arc::new(ResolverChain::standard(None, Arc::new(Tools::default_location()), false));
    let store = AudioStore::new(tmp.join("audio"), h.clone(), Arc::new(ChainRefresher(chain.clone())), 1 << 20);
    let player = Player::start(PlayerConfig { rt: h.clone(), chain, store, session_path: None, on_change: Arc::new(|| {}) });
    let refresher = Arc::new(Refresher::new(jar.clone(), Arc::new(|| {})));
    // One renderer throughout: egui sends the font texture only once.
    let mut sw = egui_software_backend::EguiSoftwareRender::new(egui_software_backend::ColorFieldOrder::Bgra);
    let mut app = App::new(h, ctx.clone(), Arc::new(Api::new(jar.clone())), jar, refresher, player);

    let songs: Vec<Song> = (1..30).map(song).collect();
    let cards: Vec<PlaylistCard> =
        (1..9).map(|i| PlaylistCard { id: format!("PL{i}"), title: format!("My playlist {i}"), subtitle: "Playlist · 30 songs".into(), thumb: None }).collect();
    app.loads.insert(Page::LibPlaylists, Load::Ready(Box::new(Data::Playlists(cards))));
    let album = AlbumPage {
        id: "MPREx".into(),
        title: "Example Album".into(),
        artist: "Example Artist".into(),
        artist_id: Some("UCx".into()),
        info: "Album · 2020 · 12 songs".into(),
        thumb: None,
        tracks: songs.clone(),
        playlist_id: Some("OLAKx".into()),
        in_library: false,
    };
    let list = PlaylistPage { id: "PL1".into(), title: "My playlist 1".into(), author: "Me".into(), info: "30 songs".into(), thumb: None, tracks: songs.clone(), owned: true, partial: false, saved: None };
    let artist = ArtistPage {
        id: "UCx".into(),
        name: "Example Artist".into(),
        info: "1M subscribers".into(),
        subscribed: true,
        thumb: None,
        songs: songs[..5].to_vec(),
        songs_playlist: Some("PLz".into()),
        albums: vec![AlbumCard { id: "MPREx".into(), title: "Example Album".into(), subtitle: "2020".into(), thumb: None }],
        singles: vec![],
        related: vec![],
    };
    let snap = Snapshot { queue: songs.iter().map(|s| s.to_queue_item()).collect(), current: Some(1), status: Status::Paused, duration: Some(225.0), volume: 1.0, ..Default::default() };

    for (page, data, name) in [
        (Page::Album("MPREx".into()), Data::Album(album), "album"),
        (Page::Playlist("PL1".into()), Data::Playlist(list), "playlist"),
        (Page::Artist("UCx".into()), Data::Artist(artist), "artist"),
    ] {
        app.loads.insert(page.clone(), Load::Ready(Box::new(data)));
        app.page = page;
        render(&mut sw, &mut app, &ctx, &snap, W, 780, name, vec![]);
    }
    render(&mut sw, &mut app, &ctx, &snap, 960, 600, "small", vec![]);
    app.page = Page::Playlist("PL1".into());
    render(&mut sw, &mut app, &ctx, &snap, 960, 600, "small-playlist", vec![]);
    let pods = ["New Episodes", "Episodes for Later", "Example Podcast"]
        .map(|t| PlaylistCard { id: format!("MPSP{t}"), title: t.into(), subtitle: "Example".into(), thumb: None });
    app.loads.insert(Page::LibPodcasts, Load::Ready(Box::new(Data::Podcasts(pods.to_vec()))));
    app.page = Page::LibPodcasts;
    render(&mut sw, &mut app, &ctx, &snap, W, 780, "podcasts", vec![]);
    app.results = Some(SearchAll { podcasts: pods.to_vec(), episodes: songs[..3].to_vec(), ..Default::default() });
    app.page = Page::Search;
    render(&mut sw, &mut app, &ctx, &snap, W, 780, "search", vec![]);
    app.page = Page::LibPlaylists;
    render(&mut sw, &mut app, &ctx, &snap, W, 780, "cards", vec![vec![Ev::PointerMoved(pos2(480.0, 350.0))]]);
    render(&mut sw, &mut app, &ctx, &snap, W, 780, "card-menu", click(480.0, 350.0, egui::PointerButton::Secondary));
    render(&mut sw, &mut app, &ctx, &snap, W, 780, "queue-menu", click(1000.0, 400.0, egui::PointerButton::Secondary));
    egui::Popup::close_all(&ctx);
    app.loads.insert(Page::History, Load::Ready(Box::new(Data::History(vec![HistoryGroup { period: "Today".into(), songs: songs.clone() }]))));
    app.page = Page::Home;
    render(&mut sw, &mut app, &ctx, &snap, W, 780, "home", vec![]);
    theme::apply(&ctx, theme::ThemeId::Dusk);
    let mut dusk_snap = snap.clone();
    dusk_snap.queue[1].title = "Last Light".into();
    dusk_snap.queue[1].artist = "Sora Vale".into();
    let samples = [("Glass House","Elio Park"),("Northbound","Low Pines"),("Blue Static","Oren Gray"),("Half Awake","Mira Dawn")];
    let picks = samples.iter().enumerate().map(|(i,(title,artist))|Song { title:title.to_string(),artist:artist.to_string(),..song(i) }).collect();
    app.loads.insert(Page::History, Load::Ready(Box::new(Data::History(vec![HistoryGroup { period: "Today".into(), songs:picks }]))));
    render(&mut sw, &mut app, &ctx, &dusk_snap, W, 780, "dusk", vec![]);
    render(&mut sw, &mut app, &ctx, &dusk_snap, 960, 600, "dusk-small", vec![]);
    render(&mut sw, &mut app, &ctx, &dusk_snap, 960, 600, "dusk-queue", click(853.0, 34.0, egui::PointerButton::Primary));
    assert!(app.dusk.drawer == Some(dusk::Drawer::Queue));
    render(&mut sw, &mut app, &ctx, &dusk_snap, 960, 600, "dusk-switch", click(746.0, 34.0, egui::PointerButton::Primary));
    assert!(app.dusk.drawer == Some(dusk::Drawer::Library));
    render(&mut sw, &mut app, &ctx, &dusk_snap, W, 780, "dusk-library", vec![]);
    app.go(Page::Search);
    assert!(app.dusk.drawer.is_none());
    render(&mut sw, &mut app, &ctx, &dusk_snap, 960, 600, "dusk-search", vec![]);
    app.go(Page::Home);
    let old_jar=std::mem::replace(&mut app.jar, Arc::new(CookieJar::from_cookies(tmp.join("guest"),Vec::new())));
    let history=app.loads.remove(&Page::History).unwrap();
    render(&mut sw, &mut app, &ctx, &Snapshot::default(), 960, 600, "dusk-guest", vec![]);
    app.jar=old_jar;
    app.loads.insert(Page::History,history);
    app.features.tools = true;
    render(&mut sw, &mut app, &ctx, &snap, 960, 600, "player-tools", vec![]);
    app.features.tools = false;
    app.features.mini = true;
    render(&mut sw, &mut app, &ctx, &snap, 420, 150, "mini", vec![]);
    app.features.mini = false;
    app.dialog = Some(Dialog::AddTo { ids: vec!["a".into()] });
    render(&mut sw, &mut app, &ctx, &snap, W, 780, "dialog", vec![]);
    let page = Page::Playlist("PL1".into());
    app.loads.insert(page.clone(), Load::Loading);
    app.apply(Action::Bulk { page: page.clone(), what: Bulk::AddToPlaylist });
    assert!(app.waiting_bulk.is_some());
    app.dialog = None;
    let mut full = songs.clone();
    full.extend((30..=160).map(song));
    let complete = PlaylistPage { id: "PL1".into(), title: "Full".into(), author: String::new(), info: String::new(), thumb: None, tracks: full, owned: true, partial: false, saved: None };
    app.tx.send(Event::Loaded { page, result: Ok(Data::Playlist(complete)), cached: false }).unwrap();
    app.handle_events(&snap);
    assert!(matches!(app.dialog.take(), Some(Dialog::AddTo { ids }) if ids.len() == 160));
    // Play on a mix that is being refreshed waits for the new songs, also if the refresh fails.
    let mix = Page::Playlist("RDTMAK5uy_x".into());
    let version = |n: u64| Data::Playlist(PlaylistPage { id: "RDTMAK5uy_x".into(), title: "Mix".into(), author: String::new(), info: String::new(), thumb: None, tracks: vec![song(n as _)], owned: false, partial: false, saved: None });
    for result in [Ok(version(2)), Err(ApiError("offline".into()))] {
        app.loads.insert(mix.clone(), Load::Ready(Box::new(version(1))));
        app.refreshing.insert(mix.clone());
        app.apply(Action::Bulk { page: mix.clone(), what: Bulk::Play });
        assert!(matches!(&app.waiting_bulk, Some((p, Bulk::Play)) if p == &mix));
        app.tx.send(Event::Loaded { page: mix.clone(), result, cached: false }).unwrap();
        app.handle_events(&snap);
        assert!(app.waiting_bulk.is_none() && !app.refreshing.contains(&mix));
    }
    app.tx.send(Event::RadioReplace { intent: app.play_id, result: Err(ApiError("obsolete".into())) }).unwrap();
    app.cancel_pending_play();
    app.notice = None;
    app.handle_events(&snap);
    assert!(app.notice.is_none());
    drop(app);
    let _ = std::fs::remove_dir_all(tmp);
}
