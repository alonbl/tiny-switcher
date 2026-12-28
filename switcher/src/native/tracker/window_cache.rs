use super::{Change, Window, WindowKey};
use anyhow::Result;
use core_foundation_sys::base::CFEqual;
use std::collections::HashMap;

#[derive(Default)]
pub struct WindowCache {
    pub(super) items: Vec<Window>,
    positions: HashMap<WindowKey, usize>,
}

impl std::ops::Deref for WindowCache {
    type Target = [Window];

    fn deref(&self) -> &[Window] {
        &self.items
    }
}

impl<'a> IntoIterator for &'a WindowCache {
    type Item = &'a Window;
    type IntoIter = std::slice::Iter<'a, Window>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.iter()
    }
}

impl WindowCache {
    pub(super) fn adopt_window(&mut self, update: Window) -> Delta {
        if let Some(existing) = self.by_key_mut(update.key) {
            return replace_window(existing, update, Change::Revalidate);
        }
        self.positions.insert(update.key, self.items.len());
        self.items.push(update);
        Delta {
            visible: true,
            document: true,
        }
    }

    pub fn by_key(&self, key: WindowKey) -> Option<&Window> {
        self.items.get(*self.positions.get(&key)?)
    }

    pub(super) fn by_key_mut(&mut self, key: WindowKey) -> Option<&mut Window> {
        self.items.get_mut(*self.positions.get(&key)?)
    }

    pub(super) fn remove(&mut self, key: WindowKey) {
        if let Some(index) = self.positions.remove(&key) {
            self.items.swap_remove(index);
            if let Some(moved) = self.items.get(index) {
                self.positions.insert(moved.key, index);
            }
        }
    }
}

pub(super) struct Delta {
    pub(super) visible: bool,
    pub(super) document: bool,
}

pub(super) fn replace_window(existing: &mut Window, mut update: Window, change: Change) -> Delta {
    if !update.title_available && existing.title_available {
        update.title.clone_from(&existing.title);
        update.title_available = true;
    }
    update.remote_id = update.remote_id.or(existing.remote_id);
    let same_handle =
        unsafe { CFEqual(existing.element.raw().cast(), update.element.raw().cast()) } != 0;
    if same_handle {
        update.subscriptions = existing.subscriptions.take();
    }
    let invalidate = change == Change::Document
        || !same_handle
        || update.title != existing.title
        || (change == Change::Revalidate && existing.document_retry_at.is_none());
    if !invalidate {
        update.document_revision = existing.document_revision;
        update.document_url = existing.document_url.take();
        update.page_id = existing.page_id;
        update.document_retry_at = existing.document_retry_at;
    } else if update.document_retry_at.is_some() && update.title == existing.title {
        update.document_url.clone_from(&existing.document_url);
        update.page_id = existing.page_id;
        if existing.document_retry_at.is_some() {
            update.document_retry_at = existing.document_retry_at;
        }
    }
    let visible = update.title != existing.title
        || update.minimized != existing.minimized
        || update.fullscreen != existing.fullscreen;
    *existing = update;
    Delta {
        visible,
        document: invalidate,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum RefreshOutcome {
    Missing,
    Live,
    Closed,
    Retired,
    Failed,
}

pub(super) fn retain_live_window(
    cached: &mut WindowCache,
    key: WindowKey,
    recovering: bool,
    check: impl FnOnce(&mut Window) -> Result<bool>,
) -> RefreshOutcome {
    let Some(window) = cached.by_key_mut(key) else {
        return RefreshOutcome::Missing;
    };
    match check(window) {
        Ok(true) => RefreshOutcome::Live,
        Ok(false) => {
            cached.remove(key);
            if recovering {
                eprintln!(
                    "tiny-switcher: invalidated AX handle for {key:?}; closure unconfirmed after workspace change"
                );
                RefreshOutcome::Retired
            } else {
                RefreshOutcome::Closed
            }
        }
        Err(error) => {
            eprintln!("tiny-switcher: cannot confirm closure of {key:?}: {error:#}");
            RefreshOutcome::Failed
        }
    }
}
