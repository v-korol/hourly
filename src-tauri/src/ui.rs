use crate::applog;
use crate::plan::{self, TaskStatus};
use crate::state::AppState;
use std::time::{Duration, Instant};
use tauri::{
    image::Image, AppHandle, Emitter, Manager, PhysicalPosition, Rect, UserAttentionType,
    WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};

/// Window creation must not happen on the event-loop thread that delivers tray
/// and shortcut events, so every entry point hands the work to a new thread.
pub fn run_off_event_loop(app: &AppHandle, work: impl FnOnce(&AppHandle) + Send + 'static) {
    let app = app.clone();
    std::thread::spawn(move || work(&app));
}

pub fn show_popup(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("popup") {
        let _ = window.show();
        let _ = window.set_focus();
        let _ = window.request_user_attention(Some(UserAttentionType::Informational));
        // The placeholder may have gone stale while the popup waited unanswered.
        let _ = window.emit("refresh-context", ());
        return;
    }

    let built = WebviewWindowBuilder::new(app, "popup", WebviewUrl::App("index.html".into()))
        .title("What did you just do?")
        .inner_size(420.0, 480.0)
        .min_inner_size(360.0, 320.0)
        .resizable(true)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .closable(false)
        .center()
        .focused(true)
        .build();

    match built {
        Ok(window) => {
            let _ = window.set_focus();
            let _ = window.request_user_attention(Some(UserAttentionType::Informational));
        }
        Err(error) => applog::error(&format!("Cannot open the check-in popup: {error}")),
    }
}

pub fn show_tray_hint(app: &AppHandle) {
    use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
    app.dialog()
        .message(
            "Hourly is set up and now runs in the background.\n\n\
             Its icon is in the system tray at the right end of the taskbar. On \
             Windows 11 it may sit behind the ^ arrow: drag it onto the taskbar to \
             keep it in view. Click it to see your entries.\n\n\
             Once every hour of activity Hourly asks what you did. Press \
             Ctrl+Shift+L to write an entry at any time.",
        )
        .title("Hourly is running")
        .kind(MessageDialogKind::Info)
        .show(|_| {});
}

pub fn close_popup(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("popup") {
        // destroy() skips the close-request guard that keeps the popup open.
        let _ = window.destroy();
    }
}

/// The focus-lock screen: full-screen, no close button, always on top. It
/// reads the active task itself (`get_active_task`), so nothing needs to be
/// passed in here.
pub fn show_focus_lock(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("focus-lock") {
        let _ = window.show();
        let _ = window.set_focus();
        let _ = window.emit("refresh-task", ());
        return;
    }

    let monitor = app.primary_monitor().ok().flatten();
    let mut builder = WebviewWindowBuilder::new(app, "focus-lock", WebviewUrl::App("lock.html".into()))
        .title("Focus")
        .decorations(false)
        .transparent(false)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .closable(false)
        .resizable(false)
        .focused(true);

    builder = match &monitor {
        Some(monitor) => {
            let size = monitor.size();
            let position = monitor.position();
            builder
                .inner_size(f64::from(size.width), f64::from(size.height))
                .position(f64::from(position.x), f64::from(position.y))
        }
        None => builder.fullscreen(true).inner_size(800.0, 600.0),
    };

    match builder.build() {
        Ok(window) => {
            let _ = window.set_focus();
        }
        Err(error) => applog::error(&format!("Cannot open the focus lock: {error}")),
    }
}

/// destroy(), not hide(): there is nothing to come back to once a focus run
/// is over or aborted, and `closable(false)` would otherwise keep hide() from
/// being undone by anything but this.
pub fn close_focus_lock(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("focus-lock") {
        let _ = window.destroy();
    }
}

/// The popup is as tall as what it shows (the plan sections vary a lot), never
/// taller than the screen, and nudged up if growing would push it off the bottom.
pub fn fit_popup(app: &AppHandle, height: f64) {
    let Some(window) = app.get_webview_window("popup") else {
        return;
    };
    let scale = window.scale_factor().unwrap_or(1.0);
    let Ok(size) = window.inner_size() else {
        return;
    };
    let width = f64::from(size.width) / scale;
    let monitor = window.current_monitor().ok().flatten();
    let max = monitor
        .as_ref()
        .map(|m| f64::from(m.size().height) / scale - 80.0)
        .unwrap_or(800.0);
    let height = height.clamp(260.0, max.max(260.0));
    let _ = window.set_size(tauri::LogicalSize::new(width, height));
    if let (Some(monitor), Ok(position)) = (monitor, window.outer_position()) {
        let bottom = f64::from(monitor.position().y) + f64::from(monitor.size().height) - 40.0 * scale;
        let over = f64::from(position.y) + height * scale - bottom;
        if over > 0.0 {
            let y = (f64::from(position.y) - over).max(f64::from(monitor.position().y));
            let _ = window.set_position(PhysicalPosition::new(position.x, y as i32));
        }
    }
}

pub fn open_settings(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("settings") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }

    // Starts hidden: the page measures its own height, resizes the window and
    // then shows it (see settings.js), so the window never visibly jumps.
    let built = WebviewWindowBuilder::new(app, "settings", WebviewUrl::App("settings.html".into()))
        .title("Settings")
        .inner_size(500.0, 480.0)
        .resizable(false)
        .maximizable(false)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .center()
        .visible(false)
        .build();

    match built {
        Ok(window) => {
            // Safety net: if the page's script fails, the window must still appear.
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(3));
                if !window.is_visible().unwrap_or(true) {
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            });
        }
        Err(error) => applog::error(&format!("Cannot open settings: {error}")),
    }
}

/// The dashboard is created once, hidden, at start-up; the tray icon only shows
/// and hides it. Creating its web view on every click took half a second or more.
pub fn create_dashboard(app: &AppHandle) {
    if app.get_webview_window("dashboard").is_some() {
        return;
    }
    let built =
        WebviewWindowBuilder::new(app, "dashboard", WebviewUrl::App("dashboard.html".into()))
            .title("Hourly")
            .inner_size(380.0, 520.0)
            .resizable(true)
            .decorations(false)
            .transparent(true)
            .shadow(false)
            .skip_taskbar(true)
            .always_on_top(true)
            .visible(false)
            .focused(false)
            .build();
    if let Err(error) = built {
        applog::error(&format!("Cannot create the dashboard: {error}"));
    }
}

pub fn hide_dashboard(window: &WebviewWindow) {
    window.state::<AppState>().lock().dashboard_closed_at = Some(Instant::now());
    let _ = window.hide();
    let _ = window.emit("dashboard-hidden", ());
}

pub fn toggle_dashboard(app: &AppHandle, tray_icon: Option<Rect>) {
    let Some(window) = app.get_webview_window("dashboard") else {
        // Only if creating it at start-up failed: try again, the next click shows it.
        create_dashboard(app);
        return;
    };
    if window.is_visible().unwrap_or(false) {
        hide_dashboard(&window);
        return;
    }

    // Clicking the tray icon while the flyout is open first takes focus away
    // from it (hiding it), then arrives here. Without this check the click
    // that meant "close" would immediately open it again.
    let closed_just_now = app
        .state::<AppState>()
        .lock()
        .dashboard_closed_at
        .is_some_and(|at| at.elapsed() < Duration::from_millis(300));
    if closed_just_now {
        return;
    }

    // The page re-reads the entries on this event, so they are fresh every time.
    let _ = window.emit("dashboard-shown", ());
    place_near_tray(app, &window, tray_icon);
    let _ = window.show();
    let _ = window.set_focus();
}

/// Puts the flyout just above the tray icon (or below it when the taskbar is at
/// the top of the screen) and keeps it fully on the monitor.
fn place_near_tray(app: &AppHandle, window: &WebviewWindow, tray_icon: Option<Rect>) {
    let scale = window.scale_factor().unwrap_or(1.0);
    let Ok(size) = window.outer_size() else {
        return;
    };
    let (width, height) = (f64::from(size.width), f64::from(size.height));
    let gap = 8.0 * scale;

    let (x, y) = match tray_icon {
        Some(icon) => {
            let position = icon.position.to_physical::<f64>(scale);
            let icon_size = icon.size.to_physical::<f64>(scale);
            let mut x = position.x + icon_size.width / 2.0 - width / 2.0;
            let mut y = position.y - height - gap;
            let monitor = app
                .monitor_from_point(position.x, position.y)
                .ok()
                .flatten()
                .or_else(|| app.primary_monitor().ok().flatten());
            if let Some(monitor) = monitor {
                let (left, top) = (f64::from(monitor.position().x), f64::from(monitor.position().y));
                let (mw, mh) = (f64::from(monitor.size().width), f64::from(monitor.size().height));
                x = x.clamp(left, (left + mw - width).max(left));
                if y < top {
                    y = position.y + icon_size.height + gap;
                }
                y = y.clamp(top, (top + mh - height).max(top));
            }
            (x, y)
        }
        // No icon position (second launch, keyboard): bottom-right corner,
        // where the Windows tray normally is.
        None => match app.primary_monitor().ok().flatten() {
            Some(monitor) => {
                let (left, top) = (f64::from(monitor.position().x), f64::from(monitor.position().y));
                let (mw, mh) = (f64::from(monitor.size().width), f64::from(monitor.size().height));
                (left + mw - width - gap, top + mh - height - 56.0 * scale)
            }
            None => return,
        },
    };
    let _ = window.set_position(PhysicalPosition::new(x as i32, y as i32));
}

// ---- the tray icon ---------------------------------------------------
//
// The icon itself says how the day is going: its tile turns the day-plan
// accent while something is promised for this hour, and a ring around it
// fills with the share of hours kept as promised.

/// The default icon with its dark tile recoloured to the accent (#4f8a85).
/// Built from the icon's own pixels, so its anti-aliasing is kept: how light a
/// pixel is decides how far it sits between the accent and white.
fn accent_rgba(base: &Image<'_>) -> Vec<u8> {
    const ACCENT: [f32; 3] = [79.0, 138.0, 133.0];
    const TILE: f32 = 35.0;
    let mut rgba = base.rgba().to_vec();
    for px in rgba.chunks_exact_mut(4) {
        let light = f32::from(px[0].max(px[1]).max(px[2]));
        let t = ((light - TILE) / (255.0 - TILE)).clamp(0.0, 1.0);
        for c in 0..3 {
            px[c] = (ACCENT[c] + (255.0 - ACCENT[c]) * t).round() as u8;
        }
    }
    rgba
}

/// Draws the progress ring into the icon's outer band: white for the kept
/// share (clockwise from 12 o'clock), the tile darkened for the rest.
fn draw_ring(rgba: &mut [u8], width: u32, height: u32, fraction: f32) {
    let (cx, cy) = (width as f32 / 2.0, height as f32 / 2.0);
    let radius = width.min(height) as f32 / 2.0;
    for y in 0..height {
        for x in 0..width {
            let i = ((y * width + x) * 4) as usize;
            if rgba[i + 3] == 0 {
                continue;
            }
            let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
            let d = (dx * dx + dy * dy).sqrt() / radius;
            if !(0.78..=0.94).contains(&d) {
                continue;
            }
            let angle = dx.atan2(-dy) / std::f32::consts::TAU;
            let angle = if angle < 0.0 { angle + 1.0 } else { angle };
            for c in 0..3 {
                rgba[i + c] = if angle < fraction {
                    255
                } else {
                    (f32::from(rgba[i + c]) * 0.6).round() as u8
                };
            }
        }
    }
}

/// Called at start-up, at each check-in (so a new day resets it) and after
/// anything that changes the plan.
pub fn refresh_tray(app: &AppHandle) {
    let Some(tray) = app.tray_by_id("main") else {
        return;
    };
    let Some(base) = app.default_window_icon() else {
        return;
    };
    let day = plan::load_today();
    let now: Vec<&str> = day
        .current()
        .map(|c| {
            c.task_ids
                .iter()
                .filter_map(|id| day.find(id))
                .filter(|t| t.status != TaskStatus::Done)
                .map(|t| t.display_title())
                .collect()
        })
        .unwrap_or_default();
    let (kept, total) = plan::score(&day);

    let mut rgba = if now.is_empty() {
        base.rgba().to_vec()
    } else {
        accent_rgba(base)
    };
    if total > 0 {
        draw_ring(&mut rgba, base.width(), base.height(), kept as f32 / total as f32);
    }
    let _ = tray.set_icon(Some(Image::new_owned(rgba, base.width(), base.height())));

    let mut tooltip = if now.is_empty() {
        "Hourly".to_string()
    } else {
        format!("Hourly — зараз: {}", now.join(", "))
    };
    if total > 0 {
        tooltip.push_str(&format!("\nЗа планом: {kept} з {total} год"));
    }
    let _ = tray.set_tooltip(Some(tooltip));
}
