use super::*;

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
