#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod account_import;
mod app;
mod db;
mod downloads;
mod embed;
mod notes;
mod pip;
mod player;
mod rename;
mod signin;
mod sponsor;
mod stream;
mod summary;
mod summary_auth;
mod sync;
mod theme;
mod tools;
mod update;

use app::App;
use eframe::egui;

fn main() -> eframe::Result<()> {
    let t0 = std::time::Instant::now();
    // Before anything else, and before any thread: see `mend_path`.
    tools::mend_path();
    if crate::stream::timing_enabled() {
        eprintln!(
            "[unlistd startup] main_begin: {:.3}s",
            t0.elapsed().as_secs_f64()
        );
    }
    // Before anything opens the library: the folders still named RustTube.
    if let Err(message) = rename::move_old_folders() {
        eprintln!("[unlistd] {message}");
        rfd::MessageDialog::new()
            .set_title("UnlistD")
            .set_description(message)
            .set_level(rfd::MessageLevel::Error)
            .show();
        return Ok(());
    }
    // Draw the app into the titlebar area: the top bar becomes the window
    // chrome. The macOS traffic lights start hidden and are revealed when the
    // pointer comes near them; on Windows the OS cannot hide just the caption
    // buttons, so the frame is dropped and the bar draws its own.
    let viewport = egui::ViewportBuilder::default()
        .with_inner_size(window_size())
        .with_min_inner_size(app::MIN_WINDOW_SIZE)
        .with_title("UnlistD")
        .with_app_id("unlistd")
        .with_fullsize_content_view(true)
        .with_titlebar_shown(false)
        .with_title_shown(false)
        .with_titlebar_buttons_shown(false)
        .with_icon(window_icon());
    #[cfg(target_os = "windows")]
    let viewport = viewport.with_decorations(false);

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    if crate::stream::timing_enabled() {
        eprintln!(
            "[unlistd startup] before_run_native: {:.3}s",
            t0.elapsed().as_secs_f64()
        );
    }
    let result = eframe::run_native(
        "UnlistD",
        options,
        Box::new(|cc| {
            #[cfg(target_os = "windows")]
            round_window_corners(cc);
            if crate::stream::timing_enabled() {
                eprintln!(
                    "[unlistd startup] app_new_enter: {:.3}s",
                    t0.elapsed().as_secs_f64()
                );
            }
            Ok(Box::new(App::new(cc)))
        }),
    );
    if crate::stream::timing_enabled() {
        eprintln!(
            "[unlistd startup] run_native_returned: {:.3}s",
            t0.elapsed().as_secs_f64()
        );
    }
    result
}

/// Windows 11 rounds decorated windows by itself. UnlistD has no frame on
/// Windows (the top bar draws its own caption buttons), so the window opts into
/// DWM's rounding explicitly. On Windows 10 the attribute is simply ignored.
#[cfg(target_os = "windows")]
fn round_window_corners(cc: &eframe::CreationContext<'_>) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    };

    let Ok(handle) = cc.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(window) = handle.as_raw() else {
        return;
    };
    let preference = DWMWCP_ROUND;
    unsafe {
        DwmSetWindowAttribute(
            window.hwnd.get() as _,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            &preference as *const _ as *const _,
            std::mem::size_of_val(&preference) as u32,
        );
    }
}

/// The window's first size: the one it last closed with on this device, or
/// for a capture 1200 by 740 or the size `UNLISTD_WINDOW=<width>x<height>`
/// names, so a frame can be taken at the smallest and at a large size. The
/// minimum size still applies.
fn window_size() -> [f32; 2] {
    if std::env::var_os("UNLISTD_SHOT").is_none() {
        return app::saved_window_size();
    }
    std::env::var("UNLISTD_WINDOW")
        .ok()
        .and_then(|value| {
            let (width, height) = value.trim().split_once('x')?;
            Some([width.parse().ok()?, height.parse().ok()?])
        })
        .unwrap_or([1200.0, 740.0])
}

/// Embed the generated icon so bundled builds do not depend on the working
/// directory containing `icons/`.
fn window_icon() -> egui::IconData {
    let fallback = || egui::IconData {
        rgba: vec![0, 0, 0, 0],
        width: 1,
        height: 1,
    };
    let Ok(image) = image::load_from_memory(include_bytes!("../icons/128x128.png")) else {
        return fallback();
    };
    let rgba = image.to_rgba8();
    egui::IconData {
        width: rgba.width(),
        height: rgba.height(),
        rgba: rgba.into_raw(),
    }
}
