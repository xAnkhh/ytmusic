# Vendored: egui_software_backend

Source: egui_software_backend 0.0.3 from crates.io
(https://github.com/DGriffin91/egui_software_backend), MIT OR Apache-2.0. The licence files
are kept in this folder. Examples, tests, benches and demo data were removed.

Why it's vendored: upstream targets egui 0.34, and this app is on egui 0.38. Rendering on the
CPU avoids loading the GPU/OpenGL driver, which measured ~25 MB of private RAM.

## Local changes (search for "ytmusic" in src/)
- Ported to egui 0.38:
  - `TexturesDelta.set` holds several deltas per texture.
  - `ColorImage::pixels()` is now an accessor.
  - `ImageData::resolution()` replaces `size()`.
  - Added `ViewportBuilder.monitor` plus the new `ViewportCommand`s (`SetMonitor`, `RequestPaintWhileHidden`), which are ignored.
  - `Primitive::Clear` is skipped, like paint callbacks. This app's UI doesn't use it.
  - `ahash` is now a direct dependency.
- Repaint scheduling (winit runner):
  - Upstream redrew immediately on every repaint request, ignoring the delay. `request_repaint_after(1s)` therefore turned into a busy loop at 100% of a core.
  - Requests now record a deadline, and `about_to_wait` fires it with `ControlFlow::WaitUntil`.
  - Each frame's `viewport_output.repaint_delay` is also scheduled, the same way eframe does it.
- The runner fills egui's `ViewportInfo` (minimized, maximized, focus, size) with
  `egui_winit::update_viewport_info`, so the app can stop repainting while minimized.
- `SoftwareBackend::window()` exposes the winit window. The app needs its HWND for media keys (SMTC).
- `test_render` (egui_kittest) was removed.
