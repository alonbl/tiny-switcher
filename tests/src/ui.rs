use super::*;
use crate::model::{CurrentEntry, CycleDirection};
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc::{Receiver, TrySendError};

struct Fixture {
    directory: PathBuf,
    ui: Option<Ui>,
    events: Option<Receiver<Event>>,
}

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let directory = PathBuf::from(
            std::env::var_os("TINY_SWITCHER_TEST_DIRECTORY")
                .expect("Run through the CMake check target"),
        )
        .join(format!(
            "ui-fixture-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&directory).unwrap();
        Self {
            directory,
            ui: None,
            events: None,
        }
    }

    fn start(&mut self, mode: &str, startup: Duration, shutdown: Duration) -> Result<()> {
        let executable = std::env::var_os("TINY_SWITCHER_TEST_UI_FIXTURE")
            .context("Run through the CMake check target")?;
        self.spawn(
            Command::new(executable)
                .arg(mode)
                .arg(self.directory.clone()),
            startup,
            shutdown,
        )
    }

    fn spawn(
        &mut self,
        command: &mut Command,
        startup: Duration,
        shutdown: Duration,
    ) -> Result<()> {
        let (sender, events) = sync_channel(128);
        self.events = Some(events);
        self.ui = Some(Ui::spawn(command, sender, startup, shutdown)?);
        Ok(())
    }

    fn release(&self) {
        std::fs::write(self.directory.join("release"), b"release").unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.release();
        if let Some(mut ui) = self.ui.take() {
            ui.shutdown_timeout = Duration::from_secs(3);
            if let Err(error) = ui.shutdown() {
                eprintln!("UI fixture cleanup: {error:#}");
            }
        }
        std::fs::remove_dir_all(&self.directory).unwrap();
    }
}

fn enqueue(ui: &Ui, bytes: Vec<u8>) -> Result<()> {
    let mut bytes = Frame::Control(bytes);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match ui.outgoing.as_ref().unwrap().try_send(bytes) {
            Ok(()) => return Ok(()),
            Err(TrySendError::Full(returned)) => bytes = returned,
            Err(TrySendError::Disconnected(_)) => bail!("UI fixture pipe disconnected"),
        }
        ensure!(Instant::now() < deadline, "UI fixture write timed out");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn favicon_batch(generation: u64, count: u32) -> FaviconBatch {
    FaviconBatch {
        generation: SessionGeneration::fixture(generation),
        icons: (1..=count)
            .map(|id| crate::favicons::Icon {
                pid: 42,
                window_id: id,
                page_id: PageId::new(u64::from(id)),
                data: Some("AQID".into()),
                status: "Firefox page favicon".into(),
            })
            .collect(),
    }
}

#[path = "ui/favicons.rs"]
mod favicons;

#[path = "ui/lifecycle.rs"]
mod lifecycle;

#[path = "ui/protocol.rs"]
mod protocol;
