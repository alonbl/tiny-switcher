use super::*;

#[test]
fn unsupported_focus_retries_but_absent_focus_completes_the_read() {
    let now = Instant::now();
    let mut recovery = FocusRecovery::start(now);
    let read = |status| Element::attribute_present("AXFocusedWindow", status);
    assert!(
        recovery
            .attempt(now, || read(kAXErrorAttributeUnsupported))
            .unwrap()
            .is_err()
    );
    assert!(
        !recovery
            .attempt(now + Duration::from_secs(2), || read(kAXErrorNoValue))
            .unwrap()
            .unwrap()
    );
    assert!(
        recovery
            .attempt(now + Duration::from_secs(4), || Ok(()))
            .is_none()
    );
}

#[test]
fn focus_identity_distinguishes_transient_failures_from_the_desktop() {
    for status in [
        kAXErrorCannotComplete,
        kAXErrorInvalidUIElement,
        kAXErrorAPIDisabled,
    ] {
        let error = ax_result(status, "resolve WindowServer ID").unwrap_err();
        assert!(focused_window_id(42, Err(error)).is_err());
    }
    assert!(focused_window_id(42, Err(anyhow::anyhow!("unexpected failure"))).is_err());
    assert_eq!(focused_window_id(42, Ok(0)).unwrap(), Focus::Windowless);
    assert_eq!(focused_window_id(42, Ok(12)).unwrap().window_id(), Some(12));
}

#[test]
fn focus_identity_failure_retries_the_whole_read_with_the_original_budget() {
    let start = Instant::now();
    let mut recovery = FocusRecovery::start(start);
    for n in 0..3 {
        let now = start + Duration::from_secs(n * 2);
        recovery.attempt(now, || Ok(())).unwrap().unwrap();
        let error = ax_result(kAXErrorCannotComplete, "resolve WindowServer ID").unwrap_err();
        assert!(
            recovery
                .resolve(now, 42, Err(error.context("focus")))
                .is_err()
        );
        assert!(recovery.attempt(now, || Ok(())).is_none());
    }
    assert!(
        recovery
            .attempt(start + Duration::from_secs(6), || Ok(()))
            .is_none()
    );

    let mut recovery = FocusRecovery::start(start);
    recovery.attempt(start, || Ok(())).unwrap().unwrap();
    let failure = ax_result(kAXErrorFailure, "resolve WindowServer ID").unwrap_err();
    assert!(
        recovery
            .resolve(start, std::process::id() as i32, Err(failure))
            .is_err()
    );
    assert!(
        recovery
            .attempt(start + Duration::from_secs(2), || Ok(()))
            .is_some()
    );
}

#[test]
fn focus_recovery_retries_transient_failures_but_stops_after_success_or_exhaustion() {
    let now = Instant::now();
    let delay = Duration::from_secs(2);
    let mut recovery = FocusRecovery::start(now);
    let fail = || -> Result<u32> { anyhow::bail!("unresponsive") };
    assert!(recovery.attempt(now, fail).unwrap().is_err());
    assert!(recovery.attempt(now, || Ok(10)).is_none());
    assert_eq!(
        recovery.attempt(now + delay, || Ok(20)).unwrap().unwrap(),
        20
    );
    assert!(recovery.attempt(now + delay * 2, fail).is_none());
    let mut recovery = FocusRecovery::start(now);
    for n in 0..3 {
        assert!(recovery.attempt(now + delay * n, fail).unwrap().is_err());
    }
    assert!(recovery.attempt(now + delay * 3, fail).is_none());
}

impl Subscriptions {
    pub(crate) fn retry(
        &mut self,
        pid: i32,
        now: Instant,
        mut subscribe: impl FnMut(&str) -> AXError,
    ) -> bool {
        let mut recovered = false;
        loop {
            let (more, change) = self.step(pid, now, &mut subscribe);
            recovered |= matches!(change, Recovery::Focus | Recovery::Window(_));
            if !more {
                return recovered;
            }
        }
    }
}

#[test]
fn subscriptions_can_yield_after_each_attempt_and_resume_at_the_next_name() {
    let now = Instant::now();
    let mut subscriptions = Subscriptions::window(now);
    let mut names = Vec::new();
    for index in 0..4 {
        let (more, _) = subscriptions.step(42, now, |name| {
            names.push(name.to_owned());
            if index == 2 {
                kAXErrorCannotComplete
            } else {
                kAXErrorSuccess
            }
        });
        assert_eq!(more, index < 3);
        assert_eq!(names.len(), index + 1);
    }
    assert_eq!(
        subscriptions.step(42, now + Duration::from_secs(2), |name| {
            assert_eq!(name, "AXWindowMiniaturized");
            kAXErrorSuccess
        }),
        (false, Recovery::Window(Change::State))
    );
}

#[test]
fn recovered_inventory_subscriptions_request_fresh_windows_not_focus() {
    let now = Instant::now();
    let mut subscriptions = Subscriptions::new(now);
    subscriptions.retry(42, now, |name| {
        if name == "AXFocusedWindowChanged" {
            kAXErrorSuccess
        } else {
            kAXErrorCannotComplete
        }
    });
    let due = now + Duration::from_secs(2);
    for (expected, more) in [("AXMainWindowChanged", true), ("AXWindowCreated", false)] {
        assert_eq!(
            subscriptions.step(42, due, |name| {
                assert_eq!(name, expected);
                kAXErrorNotificationAlreadyRegistered
            }),
            (more, Recovery::Inventory)
        );
    }
    assert_eq!(
        subscriptions.step(42, due, |_| unreachable!()),
        (false, Recovery::None)
    );
}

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
