use super::*;

fn entry(pid: i32, id: u32) -> Entry {
    Entry {
        pid,
        window_id: Some(id),
        title: format!("{pid}-{id}"),
        app_name: String::new(),
        minimized: false,
        closed: false,
        fullscreen: None,
    }
}

#[path = "model/navigation.rs"]
mod navigation;

#[path = "model/ordering.rs"]
mod ordering;

#[path = "model/transitions.rs"]
mod transitions;
