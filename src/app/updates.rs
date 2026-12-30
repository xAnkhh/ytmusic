//! Update checks and the update part of the account menu.

use super::*;
use crate::update::{self, UpdateError, Updater};
use egui::RichText;

#[derive(Clone)]
pub(super) enum State {
    Idle,
    Checking,
    Current,
    /// Portable copy: the user downloads it.
    Available(String),
    /// Downloaded; installs when the app closes.
    Ready(String),
    Failed(String),
}

pub(super) struct Updates {
    updater: Arc<Updater>,
    auto: Arc<AtomicBool>,
    state: State,
    announced: String,
}

/// Set by "Restart and update": the app starts again once the update is in.
static RELAUNCH: AtomicBool = AtomicBool::new(false);

impl Default for Updates {
    fn default() -> Self {
        Self { updater: Arc::new(Updater::default()), auto: Arc::new(AtomicBool::new(update::auto_enabled())), state: State::Idle, announced: String::new() }
    }
}

async fn check(updater: &Updater) -> State {
    let installed = update::installed();
    match updater.check(installed).await {
        Ok(Some(r)) if installed => State::Ready(r.version),
        Ok(Some(r)) => State::Available(r.version),
        Ok(None) => State::Current,
        Err(e) => {
            warn!("update check failed: {e}");
            State::Failed(match e {
                UpdateError::Network(_) => "Couldn't reach GitHub.".into(),
                e => format!("{e}"),
            })
        }
    }
}

/// After the window has closed. Returns true if the setup program now restarts the app.
pub(super) fn install_on_exit(restart: bool) -> bool {
    let relaunch = RELAUNCH.load(Ordering::SeqCst);
    if !update::installed() || !(relaunch || update::auto_enabled()) {
        return false;
    }
    let relaunch = relaunch || restart;
    Updater::default().install_after_exit(relaunch) && relaunch
}

pub(super) fn relaunch_requested() -> bool {
    RELAUNCH.load(Ordering::SeqCst)
}

impl App {
    pub(super) fn watch_for_updates(&self) {
        let (updater, auto, tx, ctx) = (self.updates.updater.clone(), self.updates.auto.clone(), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            tokio::time::sleep(update::FIRST_CHECK).await;
            loop {
                if auto.load(Ordering::Relaxed) {
                    // Being offline is not worth a message; the menu's own check reports it.
                    let s = check(&updater).await;
                    if !matches!(s, State::Failed(_)) {
                        let _ = tx.send(Event::Update(s));
                        ctx.request_repaint();
                    }
                }
                tokio::time::sleep(update::CHECK_EVERY).await;
            }
        });
    }

    fn check_now(&mut self) {
        self.updates.state = State::Checking;
        let (updater, tx, ctx) = (self.updates.updater.clone(), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let _ = tx.send(Event::Update(check(&updater).await));
            ctx.request_repaint();
        });
    }

    pub(super) fn on_update(&mut self, s: State) {
        if let State::Ready(v) | State::Available(v) = &s
            && self.updates.announced != *v
        {
            self.updates.announced = v.clone();
            let auto = self.updates.auto.load(Ordering::Relaxed);
            self.set_notice(match &s {
                State::Ready(_) if auto => format!("Version {v} is ready. It installs when you close ytmusic."),
                _ => format!("Version {v} is available. See the account menu."),
            });
        }
        self.updates.state = s;
    }

    pub(super) fn update_menu(&mut self, ui: &mut egui::Ui) {
        let weak = theme::current().weak;
        ui.label(RichText::new(format!("Version {}", update::VERSION)).color(weak));
        match self.updates.state.clone() {
            State::Checking => {
                ui.label("Checking for updates…");
            }
            State::Ready(v) => {
                if ui.button(format!("Restart and update to {v}")).clicked() {
                    RELAUNCH.store(true, Ordering::SeqCst);
                    ui.close();
                }
            }
            State::Available(v) => {
                if ui.button(format!("Get version {v}…")).clicked() {
                    open_releases();
                    ui.close();
                }
            }
            s => {
                if let State::Failed(e) = &s {
                    ui.label(RichText::new(e).color(weak));
                } else if matches!(s, State::Current) {
                    ui.label(RichText::new("You have the latest version.").color(weak));
                }
                if ui.button("Check for updates").clicked() {
                    self.check_now();
                }
            }
        }
        let mut auto = self.updates.auto.load(Ordering::Relaxed);
        if ui.checkbox(&mut auto, "Update automatically").changed() {
            match update::set_auto(auto) {
                Ok(()) => self.updates.auto.store(auto, Ordering::Relaxed),
                Err(e) => self.set_notice(format!("Couldn't save the setting: {e}")),
            }
        }
    }
}

fn open_releases() {
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    // SAFETY: NUL-terminated strings that outlive the call; the URL is a constant.
    unsafe {
        ShellExecuteW(std::ptr::null_mut(), wide("open").as_ptr(), wide(&format!("{}/latest", update::RELEASES)).as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
    }
}
