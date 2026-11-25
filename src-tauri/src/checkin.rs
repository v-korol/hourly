//! The hourly check-in loop: counting real activity and deciding when to ask.

use crate::power::PowerEvent;
use crate::state::{
    active_hour_ms, check_interval_ms, dev_log, dev_show_request, is_dev, load_skip_date, AppState,
};
use crate::{plan, store, ui};
use chrono::{Duration, Local};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration as StdDuration;
use tauri::{AppHandle, Manager};

/// Only one day-plan analysis (a `claude` CLI call) runs at a time. A trigger
/// that arrives while one is already in flight just shows the popup with
/// whatever was last saved, instead of queuing a second call.
static ANALYSIS_BUSY: AtomicBool = AtomicBool::new(false);

/// Every place that wants the check-in popup to appear goes through here, so
/// the day's plan is freshly re-read and re-analyzed first (when there is a
/// notes folder to analyze at all). The popup does not appear until this is
/// done or skipped: there is no loading state in the window itself.
pub fn trigger_checkin(app: &AppHandle) {
    let cfg = app.state::<AppState>().lock().config.clone();
    // A popup that is already open keeps its list as is: re-analysing would
    // re-render it under the user's cursor (and in --dev, every 20 seconds).
    let popup_open = app.get_webview_window("popup").is_some();
    if !popup_open && plan::eligible(&cfg) {
        if !ANALYSIS_BUSY.swap(true, Ordering::SeqCst) {
            plan::analyze_today(&cfg);
            ANALYSIS_BUSY.store(false, Ordering::SeqCst);
        }
    }
    ui::refresh_tray(app);
    ui::show_popup(app);
}

/// Runs at start-up. Hourly records with or without a notes folder, so nothing
/// has to be set up first.
pub fn start_checkin_loop(app: &AppHandle) {
    let state = app.state::<AppState>();
    {
        let mut s = state.lock();
        // The process restarts at every Windows login, so "last entry" is read
        // back from the entries file instead of being kept only in memory.
        if let Some(latest) = store::read_all(&store::path()).pop() {
            let at = latest.instant();
            s.last_entry_at = at;
            s.last_entry_text = Some(latest.text);
            s.last_resolved_at = at;
        }
        s.last_skip_date = load_skip_date();

        if is_dev() && s.last_entry_at.is_none() {
            let yesterday = Local::now() - Duration::hours(20);
            s.last_entry_at = Some(yesterday);
            s.last_entry_text = Some("Refactored the app: added a once-a-day skip button".into());
            s.last_resolved_at = Some(yesterday);
        }
    }

    if is_dev() {
        // With --show=<window> only that window is wanted, not the popup too.
        if dev_show_request().is_none() {
            trigger_checkin(app);
        }
    } else {
        // The computer may have been off longer than an hour while this process
        // did not exist; starting up is the first chance to notice.
        maybe_show_popup_for_gap(app);
    }
}

/// The activity counter cannot see time when the whole process was gone (shut
/// down, hibernated), so the wall-clock gap since the last check-in is
/// compared too. Called at start-up and after unlock / resume.
pub fn maybe_show_popup_for_gap(app: &AppHandle) {
    let state = app.state::<AppState>();
    let due = {
        let mut s = state.lock();
        let Some(resolved) = s.last_resolved_at else {
            return;
        };
        let gap_ms = (Local::now() - resolved).num_milliseconds();
        if gap_ms >= active_hour_ms() as i64 {
            s.active_ms = 0;
            true
        } else {
            false
        }
    };
    if due {
        trigger_checkin(app);
    }
}

pub fn spawn_timer(app: AppHandle) {
    std::thread::spawn(move || loop {
        std::thread::sleep(StdDuration::from_millis(check_interval_ms()));
        let fire = {
            let state = app.state::<AppState>();
            let mut s = state.lock();
            if s.paused {
                false
            } else {
                s.active_ms += check_interval_ms();
                if s.active_ms >= active_hour_ms() {
                    s.active_ms = 0;
                    true
                } else {
                    false
                }
            }
        };
        if fire {
            trigger_checkin(&app);
        }
    });
}

/// An away task with a time in the note locks the screen by itself when that
/// time comes. Skipped while the computer is locked or a run is already on.
pub fn spawn_auto_lock(app: AppHandle) {
    std::thread::spawn(move || loop {
        std::thread::sleep(StdDuration::from_secs(30));
        if app.state::<AppState>().lock().paused || app.get_webview_window("focus-lock").is_some() {
            continue;
        }
        if let Some(task) = plan::claim_auto_lock(Local::now()) {
            crate::applog::info(&format!("Scheduled away time: {}", task.display_title()));
            ui::refresh_tray(&app);
            ui::show_focus_lock(&app);
        }
    });
}

pub fn on_power_event(app: &AppHandle, event: PowerEvent) {
    dev_log(&format!("power event: {event:?}"));
    crate::applog::info(&format!("Windows event: {event:?}"));
    let state = app.state::<AppState>();
    match event {
        PowerEvent::Lock | PowerEvent::Suspend => state.lock().paused = true,
        PowerEvent::Unlock | PowerEvent::Resume => {
            state.lock().paused = false;
            ui::run_off_event_loop(app, maybe_show_popup_for_gap);
        }
    }
}
