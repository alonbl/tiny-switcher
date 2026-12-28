use super::*;

#[test]
fn window_callbacks_coalesce_before_dispatch_and_recovery_discards_old_notifications() {
    let first = WindowKey {
        pid: 42,
        id: u32::MAX,
    };
    let second = WindowKey { pid: 43, ..first };
    let name = CFString::new("AXWindowMiniaturized");
    let notify = |key| unsafe {
        ax_notification(
            ptr::null_mut(),
            ptr::null_mut(),
            name.as_concrete_TypeRef(),
            window_context(key),
        )
    };
    for _ in 0..2048 {
        notify(first);
    }
    notify(second);
    mark_changed(window_context(second), "AXTitleChanged");
    mark_changed(window_context(second), "AXWindowDeminiaturized");
    assert_eq!(next_changed(), Some((first, Change::State)));
    assert_eq!(next_changed(), Some((second, Change::Document)));
    assert_eq!(next_changed(), None);
    notify(first);
    assert_eq!(next_changed(), Some((first, Change::State)));
    notify(second);
    super::super::Tracker::default().resume();
    assert_eq!(next_changed(), None);
}

#[test]
fn failed_focus_subscription_retries_without_readding_successful_notifications() {
    let now = Instant::now();
    let mut subscriptions = Subscriptions::new(now);
    let mut attempted = Vec::new();
    assert!(!subscriptions.retry(42, now, |name| {
        attempted.push(name.to_owned());
        if name == "AXFocusedWindowChanged" {
            kAXErrorCannotComplete
        } else {
            kAXErrorSuccess
        }
    }));
    assert_eq!(
        attempted,
        [
            "AXFocusedWindowChanged",
            "AXMainWindowChanged",
            "AXWindowCreated"
        ]
    );
    assert!(
        !subscriptions.retry(42, now + Duration::from_millis(1999), |_| {
            panic!("Subscription retried before its deadline");
        })
    );
    assert!(
        subscriptions.retry(42, now + Duration::from_secs(2), |name| {
            assert_eq!(name, "AXFocusedWindowChanged");
            kAXErrorSuccess
        })
    );
    assert!(!subscriptions.retry(42, now + Duration::from_secs(4), |_| {
        panic!("Successful subscription was added again");
    }));
}

#[test]
fn initially_unresponsive_app_recovers_partial_subscriptions_and_accepts_already_registered() {
    let now = Instant::now();
    let mut subscriptions = Subscriptions::new(now);
    assert!(!subscriptions.retry(42, now, |_| kAXErrorCannotComplete));
    assert!(
        !subscriptions.retry(42, now + Duration::from_secs(2), |name| {
            if name == "AXFocusedWindowChanged" {
                kAXErrorCannotComplete
            } else {
                kAXErrorSuccess
            }
        })
    );
    assert!(!subscriptions.retry(42, now + Duration::from_secs(3), |_| {
        panic!("Failed subscription retried too soon");
    }));
    assert!(
        subscriptions.retry(42, now + Duration::from_secs(4), |name| {
            assert_eq!(name, "AXFocusedWindowChanged");
            kAXErrorNotificationAlreadyRegistered
        })
    );
    assert!(subscriptions.pending.is_empty());
}
