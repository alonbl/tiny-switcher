use super::{Tracker, Window};
use crate::native::DocumentTarget;
use anyhow::Result;
use std::time::{Duration, Instant};

const NEW_PAGE_PRIORITY: Duration = Duration::from_millis(250);

impl Tracker {
    pub fn queue_browser_documents(&mut self, scope: Option<i32>) {
        let now = Instant::now();
        for app in self
            .apps
            .values_mut()
            .filter(|app| app.info.browser.is_some() && scope.is_none_or(|pid| pid == app.info.pid))
        {
            for window in &mut app.windows.items {
                window.document_retry_at.get_or_insert(now);
            }
        }
    }

    pub fn next_browser_document(
        &mut self,
        now: Instant,
        scope: Option<i32>,
    ) -> (Option<DocumentTarget>, Option<Instant>) {
        let (window, due) = next_document(
            self.apps
                .values_mut()
                .filter(|app| {
                    app.info.browser.is_some() && scope.is_none_or(|pid| pid == app.info.pid)
                })
                .flat_map(|app| &mut app.windows.items),
            now,
        );
        let target = window.map(|window| (window.key, window.document_revision, window.remote_id));
        (
            target.and_then(|(key, revision, remote_id)| {
                Some(DocumentTarget {
                    key,
                    revision,
                    remote_id,
                    browser: self.apps.get(&key.pid)?.info.browser?,
                })
            }),
            due,
        )
    }

    pub fn finish_browser_document(
        &mut self,
        target: DocumentTarget,
        result: Result<Option<String>>,
        now: Instant,
    ) -> bool {
        if let Some(app) = self.apps.get_mut(&target.key.pid)
            && app.info.browser == Some(target.browser)
            && let Some(window) = app.windows.by_key_mut(target.key)
        {
            return window.finish_document(target, result, now);
        }
        false
    }
}

pub(super) fn next_document<'a>(
    windows: impl Iterator<Item = &'a mut Window>,
    now: Instant,
) -> (Option<&'a mut Window>, Option<Instant>) {
    let mut earliest = None;
    let window = windows
        .filter_map(|window| {
            let due = window.document_retry_at?;
            earliest = Some(earliest.map_or(due, |at: Instant| at.min(due)));
            (due <= now).then_some((due, window))
        })
        // Bias ordering only: a lone cached page is still eligible immediately.
        .min_by_key(|(due, window)| {
            if window.document_url.is_some() {
                *due + NEW_PAGE_PRIORITY
            } else {
                *due
            }
        })
        .map(|(_, window)| window);
    (window, earliest)
}
