use super::*;

#[test]
fn restoration_preserves_original_states_and_retries_only_failures() {
    static CALLS: std::sync::Mutex<Vec<(i32, bool)>> = std::sync::Mutex::new(Vec::new());
    unsafe extern "C" fn set(id: i32, enabled: bool) -> i32 {
        let mut calls = CALLS.lock().unwrap();
        calls.push((id, enabled));
        if calls.len() == 1 { 1 } else { 0 }
    }
    let mut shortcuts = NativeShortcuts {
        set,
        original: vec![(1, true), (2, false)],
    };
    assert!(shortcuts.restore().is_err());
    assert_eq!(shortcuts.original, [(1, true)]);
    shortcuts.restore().unwrap();
    assert_eq!(*CALLS.lock().unwrap(), [(1, true), (2, false), (1, true)]);
    assert!(shortcuts.original.is_empty());
}
