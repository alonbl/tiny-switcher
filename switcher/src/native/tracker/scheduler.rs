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

#[derive(Clone, Copy, PartialEq, Eq)]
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

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Lane {
    #[default]
    Sweep,
    Read(ReadLane),
    Application,
}

impl Lane {
    fn next(self) -> Self {
        match self {
            Self::Sweep => Self::Read(ReadLane::Notification),
            Self::Read(ReadLane::Notification) => Self::Read(ReadLane::Retry),
            Self::Read(ReadLane::Retry) => Self::Read(ReadLane::Discovery),
            Self::Read(ReadLane::Discovery) => Self::Application,
            Self::Application => Self::Sweep,
        }
    }
}

impl Tracker {
    pub(super) fn next_work(&mut self, now: Instant) -> Option<Work> {
        let start = self.next_lane;
        loop {
            let lane = self.next_lane;
            // Advance before dispatch: one slow operation can consume the whole slice.
            self.next_lane = lane.next();
            let work = match lane {
                Lane::Sweep => self
                    .reconciliation
                    .pop_front()
                    .map(|(key, stage)| Work::Sweep(key, stage)),
                Lane::Read(read) => self.next_read(read, now),
                Lane::Application => self.applications.pop_front().map(Work::Application),
            };
            if work.is_some() || self.next_lane == start {
                return work;
            }
        }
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
