use super::*;

#[test]
fn refreshed_or_reused_browser_windows_reject_stale_url_results() {
    let now = Instant::now();
    let mut windows = cache(vec![cached_window(1, "A")]);
    windows.items[0].remote_id = Some(17);
    let target = DocumentTarget {
        key: windows[0].key,
        browser: Browser::Firefox,
        revision: windows[0].document_revision,
        remote_id: Some(17),
    };
    for title in ["A", "B", "A"] {
        merge_windows(&mut windows, vec![cached_window(1, title)]);
        assert!(!windows.items[0].finish_document(target, Ok(Some("stale".into())), now));
        assert_eq!(windows[0].remote_id, Some(17));
        assert!(windows[0].document_url.is_none());
    }
    let current = DocumentTarget {
        revision: windows[0].document_revision,
        ..target
    };
    assert!(windows.items[0].finish_document(current, Ok(Some("current".into())), now));
    let mut reopened = cached_window(1, "A");
    assert!(!reopened.finish_document(current, Ok(Some("stale".into())), now));
}

#[test]
fn repeated_enumeration_and_focus_preserve_an_inflight_url_read() {
    let now = Instant::now();
    let mut tracker = Tracker::default();
    let mut app = tracked_app();
    let pid = app.info.pid;
    app.info.browser = Some(Browser::Firefox);
    let mut window = cached_window(10, "Same page");
    window.document_retry_at = Some(now);
    app.adopt(vec![window.clone()]);
    tracker.apps.insert(pid, app);
    let target = tracker.next_browser_document(now, None).0.unwrap();
    window.document_revision = crate::model::DocumentRevision(next_revision());
    tracker
        .apps
        .get_mut(&pid)
        .unwrap()
        .adopt(vec![window.clone()]);
    assert!(!tracker.refresh_changed_window(window.key, Change::Revalidate, now, Ok(Some(window))));
    assert!(tracker.finish_browser_document(target, Ok(Some("https://example.test/".into())), now));
    assert!(tracker.next_browser_document(now, None).0.is_none());
}

#[test]
fn minimize_preserves_pending_document_but_same_title_notification_revalidates() {
    let now = Instant::now();
    let mut window = cached_window(1, "A");
    window.update_document(Ok(Some("https://example.test/".into())), now);
    let revision = window.document_revision;
    let page = window.page_id;
    let mut update = cached_window(1, "A");
    update.minimized = true;
    update.document_retry_at = Some(now);
    assert!(!replace_window(&mut window, update.clone(), Change::State).document);
    assert!(window.minimized);
    assert_eq!(window.document_revision, revision);
    assert_eq!(window.page_id, page);
    assert!(!window.document_url_pending());
    assert!(replace_window(&mut window, update, Change::Document).document);
    assert_ne!(window.document_revision, revision);
    assert!(window.document_url_pending());
    assert_eq!(window.page_id, page);
}

#[test]
fn page_identity_follows_live_windows_not_filtered_overlay_requests() {
    let now = Instant::now();
    let mut windows = cache(vec![cached_window(10, "A"), cached_window(20, "B")]);
    let url = || Ok(Some("https://example.test/page".into()));
    for window in &mut windows.items {
        window.update_document(url(), now);
    }
    let first = windows[0].page_id.unwrap();
    windows.items[1].update_document(url(), now);
    let mut refreshed = cached_window(10, "A");
    refreshed.document_retry_at = Some(now);
    merge_windows(&mut windows, vec![refreshed]);
    windows.items[0].update_document(Ok(None), now);
    windows.items[0].update_document(url(), now);
    assert_eq!(windows[0].page_id, Some(first));
    windows.items[0].update_document(Ok(Some("https://example.test/other".into())), now);
    assert_ne!(windows[0].page_id, Some(first));
    retain_live_windows(&mut windows, false, |window| Ok(window.key.id != 10));
    let mut reopened = cached_window(10, "A");
    reopened.update_document(url(), now);
    assert_ne!(reopened.page_id, Some(first));
}

#[test]
fn changed_safari_page_precedes_revalidation_of_other_cached_pages() {
    let now = Instant::now();
    let mut windows = cache(
        (1..=19)
            .map(|id| {
                let mut window = cached_window(id, "Cached page");
                window.document_url = Some("https://example.test/cached".into());
                window.document_retry_at = Some(now);
                window
            })
            .collect(),
    );
    let mut changed = cached_window(19, "New tab");
    changed.document_retry_at = Some(now + Duration::from_millis(1));
    merge_windows(&mut windows, vec![changed]);
    retry_document(
        windows.items.iter_mut(),
        now + Duration::from_millis(1),
        |window| {
            assert_eq!(window.key.id, 19);
            Ok(Some("https://example.test/new-tab".into()))
        },
    );
    assert_eq!(
        windows[18].document_url.as_deref(),
        Some("https://example.test/new-tab")
    );

    let mut restored = cached_window(19, "Cached page");
    restored.document_retry_at = Some(now + Duration::from_millis(2));
    merge_windows(&mut windows, vec![restored]);
    retry_document(
        windows.items.iter_mut(),
        now + Duration::from_millis(2),
        |window| {
            assert_eq!(window.key.id, 19);
            Ok(Some("https://example.test/cached".into()))
        },
    );
    assert!(
        windows.iter().all(|window| {
            window.document_url.as_deref() == Some("https://example.test/cached")
        })
    );
}

#[test]
fn missing_url_retries_cannot_starve_an_overdue_cached_page() {
    let now = Instant::now();
    let mut windows = [cached_window(10, "Loading"), cached_window(11, "Cached")];
    windows[1].document_url = Some("https://example.test/cached".into());
    for window in &mut windows {
        window.document_retry_at = Some(now);
    }
    retry_document(windows.iter_mut(), now, |window| {
        assert_eq!(window.key.id, 10);
        Ok(None)
    });
    let retry = windows[0].document_retry_at.unwrap();
    retry_document(windows.iter_mut(), retry, |window| {
        assert_eq!(window.key.id, 11);
        Ok(Some("https://example.test/updated".into()))
    });
    retry_document(windows.iter_mut(), retry, |window| {
        assert_eq!(window.key.id, 10);
        Ok(None)
    });
}

#[test]
fn missing_safari_urls_retry_one_at_a_time_and_stop_after_recovery() {
    let now = Instant::now();
    let mut windows = [cached_window(10, "Loading"), cached_window(11, "Timed out")];
    windows[0].update_document(Ok(None), now);
    windows[1].update_document(Err(anyhow::anyhow!("Fixture AX timeout")), now);
    retry_document(windows.iter_mut(), now + Duration::from_secs(1), |_| {
        panic!("Retry ran before its deadline")
    });
    let due = now + Duration::from_secs(2);
    retry_document(windows.iter_mut(), due, |window| {
        assert_eq!(window.key.id, 10);
        Ok(None)
    });
    retry_document(windows.iter_mut(), due, |window| {
        assert_eq!(window.key.id, 11);
        Ok(Some("https://example.test/recovered".into()))
    });
    assert!(windows[0].document_url.is_none());
    assert_eq!(
        windows[1].document_url.as_deref(),
        Some("https://example.test/recovered")
    );
    assert!(windows[1].document_retry_at.is_none());
    retry_document(windows.iter_mut(), due, |_| {
        panic!("Successful or postponed reads must not retry immediately")
    });
    retry_document(windows.iter_mut(), due + Duration::from_secs(2), |window| {
        assert_eq!(window.key.id, 10);
        Ok(Some("https://example.test/loaded".into()))
    });
    assert!(
        windows
            .iter()
            .all(|window| window.document_retry_at.is_none())
    );
}

#[test]
fn background_browser_url_reads_retain_known_pages_but_not_changed_tabs() {
    let now = Instant::now();
    let mut windows = vec![cached_window(10, "Same page")];
    windows[0].update_document(Ok(Some("https://example.test/old".into())), now);
    windows[0].update_document(Ok(None), now);
    assert_eq!(
        windows[0].document_url.as_deref(),
        Some("https://example.test/old")
    );
    assert!(windows[0].document_url_pending());
    retry_document(windows.iter_mut(), now + Duration::from_secs(1), |_| {
        panic!("Unavailable background page retried too soon")
    });
    retry_document(windows.iter_mut(), now + Duration::from_secs(2), |_| {
        Err(anyhow::anyhow!("Fixture unavailable background tree"))
    });
    assert_eq!(
        windows[0].document_url.as_deref(),
        Some("https://example.test/old")
    );
    assert!(windows[0].document_url_pending());
    retry_document(windows.iter_mut(), now + Duration::from_secs(4), |_| {
        Ok(Some("https://example.test/new".into()))
    });
    assert_eq!(
        windows[0].document_url.as_deref(),
        Some("https://example.test/new")
    );
    assert!(!windows[0].document_url_pending());

    let mut changed = cached_window(10, "Different tab");
    let mut windows = cache(windows);
    changed.document_retry_at = Some(now + Duration::from_secs(5));
    merge_windows(&mut windows, vec![changed]);
    retry_document(
        windows.items.iter_mut(),
        now + Duration::from_secs(5),
        |_| Ok(None),
    );
    assert!(windows[0].document_url.is_none());
    assert!(windows[0].document_url_pending());
}

#[test]
fn window_refresh_preserves_cached_urls_until_lazy_refresh_and_clears_changed_titles() {
    let now = Instant::now();
    let mut cached = cache(vec![cached_window(10, "Same page")]);
    cached.items[0].update_document(Ok(Some("https://example.test/old".into())), now);
    let mut update = cached_window(10, "Same page");
    update.document_retry_at = Some(now);
    merge_windows(&mut cached, vec![update]);
    assert_eq!(
        cached[0].document_url.as_deref(),
        Some("https://example.test/old")
    );
    assert_eq!(cached[0].document_retry_at, Some(now));

    retry_document(cached.items.iter_mut(), now, |_| {
        Err(anyhow::anyhow!("Fixture timeout"))
    });
    let deadline = cached[0].document_retry_at;
    let mut update = cached_window(10, "Same page");
    update.document_retry_at = Some(now + Duration::from_millis(100));
    merge_windows(&mut cached, vec![update]);
    assert_eq!(cached[0].document_retry_at, deadline);

    cached.items[0].update_document(Ok(Some("https://example.test/old".into())), now);
    let mut update = cached_window(10, "New page");
    update.document_retry_at = Some(now);
    merge_windows(&mut cached, vec![update]);
    assert!(cached[0].document_url.is_none());
    retry_document(cached.items.iter_mut(), now, |_| {
        Ok(Some("https://example.test/new".into()))
    });
    assert_eq!(
        cached[0].document_url.as_deref(),
        Some("https://example.test/new")
    );
}

#[test]
fn safari_url_comes_from_the_page_view_not_the_window_or_page_contents() {
    let mut visited = Vec::new();
    let url = find_page_url(0, |node, _| {
        visited.push(node);
        Ok(match node {
            0 => PageNode::Children(vec![1, 2]),
            1 => PageNode::Children(Vec::new()),
            2 => PageNode::Children(vec![3]),
            3 => PageNode::Page(Some("https://example.test/active".into())),
            _ => panic!("Search entered page contents"),
        })
    })
    .unwrap();
    assert_eq!(url.as_deref(), Some("https://example.test/active"));
    assert_eq!(visited, [0, 1, 2, 3]);
    assert_eq!(
        find_page_url(0, |_, _| Ok(PageNode::<i32>::Page(None))).unwrap(),
        None
    );
}

#[test]
fn safari_page_search_rejects_ambiguous_and_unbounded_trees() {
    assert!(
        find_page_url(0, |node, _| Ok(match node {
            0 => PageNode::Children(vec![1, 2]),
            _ => PageNode::Page(Some("https://example.test/".into())),
        }))
        .unwrap_err()
        .to_string()
        .contains("multiple page views")
    );
    assert!(
        find_page_url(0, |_, _| Ok(PageNode::Children(vec![0; 128])))
            .unwrap_err()
            .to_string()
            .contains("node limit")
    );
    assert!(
        find_page_url(0, |node, _| Ok(PageNode::Children(vec![node + 1])))
            .unwrap_err()
            .to_string()
            .contains("depth limit")
    );
}
