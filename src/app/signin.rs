//! Sign-in page and sign-out. The flow itself lives in `auth::signin`; this drives it from a
//! background thread and shows where it is.
//!
//! 1. "Open sign-in window" launches the default browser (dedicated profile, no automation).
//! 2. The user signs in there and closes it (or presses Done here, which closes it for them).
//! 3. The profile is read headless, the cookies are checked against youtube.com, then saved
//!    (DPAPI) and the app restarts so the stream resolvers use the account.

use super::{AccountCache, App, Event, account_cache_path};
use crate::auth::browser::{self, Browser};
use crate::auth::signin::{self, SignInError, SignInWindow};
use crate::auth::{CookieJar, check_account};
use egui::RichText;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tracing::{info, warn};

#[derive(Debug)]
pub enum Progress {
    Opened,
    Capturing,
    Done(String),
    Failed(String),
    Cancelled,
}

#[derive(Default)]
enum Stage {
    #[default]
    Idle,
    Waiting { close_req: Arc<AtomicBool>, cancel: Arc<AtomicBool> },
    Capturing,
    Done(String),
    Failed(String),
}

#[derive(Default)]
pub struct SignInUi {
    detected: Option<(Option<Browser>, String)>,
    stage: Stage,
    restart: bool,
}

impl SignInUi {
    pub fn on_progress(&mut self, p: Progress) {
        match p {
            Progress::Opened => {}
            Progress::Capturing => self.stage = Stage::Capturing,
            Progress::Done(label) => {
                self.stage = Stage::Done(label);
                self.restart = true;
            }
            Progress::Failed(e) => self.stage = Stage::Failed(e),
            Progress::Cancelled => self.stage = Stage::Idle,
        }
    }

    pub fn restart_requested(&self) -> bool {
        self.restart
    }

    /// The browser to use and a sentence about why.
    fn detect(&mut self) -> &(Option<Browser>, String) {
        self.detected.get_or_insert_with(|| match browser::default_browser() {
            Ok(b) => {
                let why = format!("{} is your default browser.", b.name);
                (Some(b), why)
            }
            Err(e) => {
                warn!("default browser: {e}");
                match browser::edge() {
                    Some(b) => (Some(b), format!("Your default browser couldn't be used ({e}), so Edge is used instead.")),
                    None => (None, format!("No supported browser found ({e}).")),
                }
            }
        })
    }
}

impl App {
    pub(super) fn signin_page(&mut self, ui: &mut egui::Ui) {
        ui.add_space(20.0);
        ui.heading("Sign in to YouTube Music");
        ui.add_space(8.0);
        let (b, why) = self.signin.detect().clone();
        let Some(b) = b else {
            ui.label(RichText::new(why).color(ui.visuals().warn_fg_color));
            return;
        };
        ui.label(format!(
            "A {} window opens on the YouTube Music page. Sign in there as usual (two-step verification included), then close that window. \
             The app picks up the sign-in by itself and keeps it fresh from then on.",
            b.name
        ));
        ui.label(RichText::new(why).weak());
        ui.label(
            RichText::new(
                "The window uses its own separate profile, kept in the app's data folder, so your everyday browser profile isn't touched. \
                 Nothing is automated while you sign in.",
            )
            .weak(),
        );
        ui.add_space(12.0);
        match &self.signin.stage {
            Stage::Idle | Stage::Failed(_) => {
                if let Stage::Failed(e) = &self.signin.stage {
                    ui.label(RichText::new(e).color(ui.visuals().warn_fg_color));
                    ui.add_space(6.0);
                }
                if ui.button(RichText::new(format!("Open sign-in window ({})", b.name)).size(16.0)).clicked() {
                    self.start_sign_in(b);
                }
            }
            Stage::Waiting { close_req, cancel } => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("Waiting: sign in in the {} window, then close it (or press Done).", b.name));
                });
                ui.label(RichText::new("If you can't see the window, check the taskbar; it may have opened behind this one.").weak());
                ui.horizontal(|ui| {
                    if ui.button("Done").on_hover_text("Closes the sign-in window for you").clicked() {
                        close_req.store(true, Ordering::Relaxed);
                    }
                    if ui.button("Cancel").clicked() {
                        cancel.store(true, Ordering::Relaxed);
                        close_req.store(true, Ordering::Relaxed);
                    }
                });
            }
            Stage::Capturing => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Saving your sign-in (a hidden browser runs for a few seconds)…");
                });
            }
            Stage::Done(label) => {
                ui.label(RichText::new(format!("{label}. Restarting…")).strong());
            }
        }
    }

    fn start_sign_in(&mut self, b: Browser) {
        let close_req = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        self.signin.stage = Stage::Waiting { close_req: close_req.clone(), cancel: cancel.clone() };
        let (tx, ctx, rt, jar) = (self.tx.clone(), self.ctx.clone(), self.rt.clone(), self.jar.clone());
        let send = move |p: Progress| {
            let _ = tx.send(Event::SignIn(p));
            ctx.request_repaint();
        };
        std::thread::Builder::new()
            .name("sign-in".into())
            .spawn(move || {
                let mut w = match SignInWindow::open(&b) {
                    Ok(w) => w,
                    Err(e) => return send(Progress::Failed(e.to_string())),
                };
                send(Progress::Opened);
                if !w.wait_closed(&close_req, &cancel) {
                    return send(Progress::Cancelled);
                }
                if cancel.load(Ordering::Relaxed) {
                    return send(Progress::Cancelled);
                }
                send(Progress::Capturing);
                let cookies = match signin::capture(&b, &[], false) {
                    Ok(c) => c,
                    Err(SignInError::NotSignedIn) => {
                        return send(Progress::Failed(
                            "You don't seem to be signed in in that window. Open it again and sign in before closing it.".into(),
                        ));
                    }
                    Err(e) => return send(Progress::Failed(e.to_string())),
                };
                // Check the cookies work before keeping them.
                let tmp = CookieJar::from_cookies(CookieJar::default_path(), cookies.clone());
                let http = reqwest::Client::builder().timeout(std::time::Duration::from_secs(12)).build().unwrap_or_default();
                let label = match rt.block_on(check_account(&http, &tmp)) {
                    Ok(a) if a.signed_in => {
                        let _ = std::fs::create_dir_all(crate::paths::config_dir());
                        let _ = std::fs::write(account_cache_path(), serde_json::to_vec(&AccountCache { premium: a.premium }).unwrap_or_default());
                        if a.premium { "Signed in · Premium" } else { "Signed in · free account" }
                    }
                    Ok(_) => return send(Progress::Failed("YouTube says this sign-in isn't valid. Try again.".into())),
                    Err(e) => {
                        // Network trouble: keep the sign-in; the next start checks again.
                        warn!("account check after sign-in failed: {e}");
                        "Signed in"
                    }
                };
                jar.replace(cookies);
                if let Err(e) = jar.save() {
                    return send(Progress::Failed(format!("Could not save the sign-in: {e}")));
                }
                browser::remember(&b);
                info!(browser = %b.name, "signed in");
                send(Progress::Done(label.into()));
            })
            .expect("sign-in thread");
    }

    /// Delete the dedicated profile(s), the stored cookies and the account cache; restart.
    pub(super) fn sign_out(&mut self) {
        if let Err(e) = self.jar.clear_and_delete() {
            warn!("deleting cookie jar: {e}");
        }
        if let Some(b) = browser::remembered() {
            if let Err(e) = signin::delete_profile(&b) {
                warn!("deleting sign-in profile: {e}");
            }
        }
        // Any other profile left from an earlier sign-in with another browser.
        let _ = std::fs::remove_dir_all(browser::profiles_root());
        browser::forget();
        let _ = std::fs::remove_file(account_cache_path());
        // Saved pages hold library data from this account.
        crate::cache::pages::clear();
        info!("signed out");
        self.signin.stage = Stage::Done("Signed out".into());
        self.signin.restart = true;
        self.ctx.request_repaint();
    }
}
