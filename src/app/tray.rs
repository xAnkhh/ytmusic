use crate::player::{Command, PlayerRemote};
use std::cell::RefCell;
use windows_sys::Win32::{
    Foundation::*,
    UI::{Shell::*, WindowsAndMessaging::*},
};

const TRAY: u32 = WM_APP + 419;
thread_local! {
    static PLAYER: RefCell<Option<PlayerRemote>> = const { RefCell::new(None) };
    static HIDE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub struct Tray(HWND);

fn icon(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: TRAY,
        ..Default::default()
    };
    unsafe {
        data.hIcon = SendMessageW(hwnd, WM_GETICON, ICON_SMALL as usize, 0) as _;
        if data.hIcon.is_null() {
            data.hIcon = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
        }
    }
    for (dst, c) in data.szTip.iter_mut().zip("ytmusic".encode_utf16()) {
        *dst = c;
    }
    data
}

impl Tray {
    pub fn attach(hwnd: HWND, player: PlayerRemote) -> Option<Self> {
        unsafe {
            if SetWindowSubclass(hwnd, Some(callback), 1, 0) == 0 {
                return None;
            }
            if Shell_NotifyIconW(NIM_ADD, &icon(hwnd)) == 0 {
                RemoveWindowSubclass(hwnd, Some(callback), 1);
                return None;
            }
        }
        PLAYER.with(|p| p.replace(Some(player)));
        Some(Self(hwnd))
    }

    pub fn close_to_tray(&self, enabled: bool) {
        HIDE.set(enabled);
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &icon(self.0));
            RemoveWindowSubclass(self.0, Some(callback), 1);
        }
        PLAYER.with(|p| p.replace(None));
        HIDE.set(false);
    }
}

// Subclass callbacks run on the owning winit thread. No borrowed Rust pointers cross Win32.
unsafe extern "system" fn callback(
    h: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    unsafe {
        if msg == WM_CLOSE && HIDE.get() && Shell_NotifyIconW(NIM_MODIFY, &icon(h)) != 0 {
            ShowWindow(h, SW_HIDE);
            return 0;
        }
        if msg != TRAY {
            return DefSubclassProc(h, msg, w, l);
        }
        if l as u32 == WM_LBUTTONUP {
            ShowWindow(h, SW_RESTORE);
            SetForegroundWindow(h);
        } else if l as u32 == WM_RBUTTONUP {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return 0;
            }
            for (i, label) in ["Show player", "Play / pause", "Previous", "Next", "Quit"]
                .iter()
                .enumerate()
            {
                let wide: Vec<_> = label.encode_utf16().chain([0]).collect();
                AppendMenuW(menu, MF_STRING, i + 1, wide.as_ptr());
            }
            let mut pt = POINT::default();
            GetCursorPos(&mut pt);
            SetForegroundWindow(h);
            let action = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                pt.x,
                pt.y,
                0,
                h,
                std::ptr::null(),
            );
            DestroyMenu(menu);
            match action {
                1 => {
                    PostMessageW(h, TRAY, 0, WM_LBUTTONUP as isize);
                }
                2..=4 => PLAYER.with(|p| {
                    if let Some(remote) = p.borrow().as_ref() {
                        remote.send(match action {
                            2 => Command::PlayPause,
                            3 => Command::Prev,
                            _ => Command::Next,
                        });
                    }
                }),
                5 => {
                    HIDE.set(false);
                    PostMessageW(h, WM_CLOSE, 0, 0);
                }
                _ => {}
            }
        }
        0
    }
}
