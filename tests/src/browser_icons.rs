use super::*;

#[test]
fn stable_sessions_sleep_until_metadata_changes_or_a_deadline_arrives() {
    let now = Instant::now();
    let mut schedule = Schedule::default();
    assert!(!schedule.due(now + Duration::from_secs(600)));
    schedule.changed = true;
    assert!(schedule.due(now));
    schedule.changed = false;
    schedule.documents_at = Some(now + Duration::from_secs(2));
    assert!(!schedule.due(now));
    assert!(schedule.due(now + Duration::from_secs(2)));
    schedule.reload_at = Some(now + Duration::from_secs(1));
    assert!(schedule.due(now + Duration::from_secs(1)));
}
