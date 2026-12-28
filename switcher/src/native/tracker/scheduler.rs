use super::{Change, Tracker, WindowKey, observers};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Check {
    Live,
    SubscribeNew,
    Subscriptions,
    Minimized,
    Fullscreen,
}

pub(super) enum Work {
    Sweep(WindowKey, Check),
    Metadata(WindowKey, Change, ReadLane),
    Adopt(WindowKey),
    Application(i32),
    Resume(ReadLane),
}

#[derive(Clone, Copy)]
pub(super) enum ReadLane {
    Notification,
    Retry,
    Discovery,
}

pub(super) enum Source {
    Metadata(WindowKey, Change),
    Discovery(WindowKey),
}

impl Source {
    pub(super) fn pid(&self) -> i32 {
        match self {
            Self::Metadata(key, _) | Self::Discovery(key) => key.pid,
        }
    }
}

impl Tracker {
    pub(super) fn next_work(&mut self, now: Instant) -> Option<Work> {
        // Advance before dispatch: one slow operation can consume the whole slice.
        const LANES: usize = 5;
        for _ in 0..LANES {
            let lane = self.next_lane;
            self.next_lane = (lane + 1) % LANES;
            let work = match lane {
                0 => self
                    .reconciliation
                    .pop_front()
                    .map(|(key, stage)| Work::Sweep(key, stage)),
                1 => self.next_read(ReadLane::Notification, now),
                2 => self.next_read(ReadLane::Retry, now),
                3 => self.next_read(ReadLane::Discovery, now),
                _ => self.applications.pop_front().map(Work::Application),
            };
            if work.is_some() {
                return work;
            }
        }
        None
    }

    fn next_read(&self, lane: ReadLane, now: Instant) -> Option<Work> {
        if self.reads[lane as usize].is_some() {
            return Some(Work::Resume(lane));
        }
        let (key, change) = match lane {
            ReadLane::Notification => observers::next_changed()?,
            ReadLane::Retry => self.due_metadata(now)?,
            ReadLane::Discovery => return self.next_adoption(now).map(Work::Adopt),
        };
        if self
            .reads
            .iter()
            .flatten()
            .any(|(source, _)| matches!(source, Source::Metadata(active, _) if *active == key))
        {
            if matches!(lane, ReadLane::Notification) {
                observers::queue_changed(key, change);
            }
            return None;
        }
        Some(Work::Metadata(key, change, lane))
    }

    fn due_metadata(&self, now: Instant) -> Option<(WindowKey, Change)> {
        self.metadata_retries
            .iter()
            .filter(|(_, (due, _))| *due <= now)
            .min_by_key(|(_, (due, _))| *due)
            .map(|(key, (_, change))| (*key, *change))
    }

    pub fn is_reconciling(&self) -> bool {
        self.reconciliation
            .iter()
            .any(|(_, check)| *check != Check::SubscribeNew)
            || self.applications.iter().any(|pid| {
                self.apps[pid]
                    .task
                    .as_ref()
                    .is_some_and(|task| task.part_of_sweep())
            })
    }
}
