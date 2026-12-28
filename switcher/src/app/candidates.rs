use super::App;
use crate::{
    model::{Entry, Mode},
    native::Tracker,
};

impl App {
    pub(super) fn entries(&self, mode: Mode, front: Option<i32>) -> Vec<Entry> {
        collect(&self.tracker, mode, front)
    }
}

pub(super) fn collect(tracker: &Tracker, mode: Mode, front: Option<i32>) -> Vec<Entry> {
    let mut entries = Vec::new();
    for app in tracker.apps.values() {
        let info = &app.info;
        if mode == Mode::AppWindows && front != Some(info.pid) {
            continue;
        }
        for window in &app.windows {
            entries.push(Entry {
                pid: info.pid,
                window_id: Some(window.key.id),
                title: window.title.clone(),
                app_name: info.name.clone(),
                minimized: window.minimized,
                closed: false,
                fullscreen: window.fullscreen,
            });
        }
        if mode == Mode::AllWindows && app.windows.is_empty() {
            entries.push(Entry {
                pid: info.pid,
                window_id: None,
                title: if info.hidden {
                    format!("{} (hidden)", info.name)
                } else {
                    info.name.clone()
                },
                app_name: info.name.clone(),
                minimized: false,
                closed: tracker.app_windows_closed(info.pid),
                fullscreen: None,
            });
        }
    }
    entries
}
