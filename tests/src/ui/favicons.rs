use super::*;

#[test]
fn inline_favicons_split_into_bounded_frames_without_losing_targets() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let data = STANDARD.encode(vec![0xab; 256 * 1024]);
    let mut batch = favicon_batch(7, 5);
    for icon in &mut batch.icons {
        icon.data = Some(data.clone());
    }
    let queue = FaviconQueue::default();
    queue.replace(Some(batch)).unwrap();
    let (_sender, messages) = sync_channel(16);
    let mut ids = Vec::new();
    while let Some(frame) = queue.next_frame(&messages).unwrap() {
        assert!(frame.len() <= MAX_MESSAGE_BYTES + 1);
        assert_eq!(frame.last(), Some(&b'\n'));
        let json: serde_json::Value = serde_json::from_slice(&frame).unwrap();
        assert_eq!(json["generation"], 7);
        for icon in json["icons"].as_array().unwrap() {
            assert_eq!(icon["data"], data);
            ids.push(icon["window_id"].as_u64().unwrap());
        }
    }
    assert_eq!(ids, [1, 2, 3, 4, 5]);
    let mut oversized = favicon_batch(7, 1);
    oversized.icons[0].status = "x".repeat(MAX_MESSAGE_BYTES);
    queue.replace(Some(oversized)).unwrap();
    assert!(write_messages(&mut Vec::new(), messages, &queue, &AtomicBool::new(false)).is_err());
}

#[test]
fn favicon_retry_protocol_requires_a_valid_generation() {
    assert!(matches!(
        Response::parse(r#"{"command":"retryfavicons","generation":7,"page_id":9}"#).unwrap(),
        Response::Event(Event::RetryFavicons(generation, page))
            if generation == SessionGeneration::fixture(7) && Some(page) == PageId::new(9)
    ));
    for invalid in [
        r#"{"command":"retryfavicons"}"#,
        r#"{"command":"retryfavicons","generation":0,"page_id":1}"#,
        r#"{"command":"retryfavicons","generation":1,"page_id":0}"#,
        r#"{"command":"retryfavicons","generation":7,"pid":1}"#,
    ] {
        assert!(Response::parse(invalid).is_err());
    }
}

#[test]
fn page_bindings_precede_icons_published_after_an_empty_control_poll() {
    let queue = FaviconQueue::default();
    let (sender, messages) = sync_channel(2);
    assert!(queue.next_frame(&messages).unwrap().is_none());
    let batch = favicon_batch(7, 1);
    let icon = &batch.icons[0];
    let pages = encode(Message::Pages {
        generation: batch.generation,
        pages: &[PageBinding {
            pid: icon.pid,
            window_id: icon.window_id,
            page_id: icon.page_id,
        }],
    })
    .unwrap();
    sender.try_send(Frame::Control(pages.clone())).unwrap();
    queue.replace(Some(batch)).unwrap();
    assert_eq!(queue.next_frame(&messages).unwrap().unwrap(), pages);
    let frame = queue.next_frame(&messages).unwrap().unwrap();
    let result: serde_json::Value = serde_json::from_slice(&frame).unwrap();
    assert_eq!(result["command"], "favicons");
    assert_eq!(result["icons"][0]["page_id"], 1);
    assert!(queue.next_frame(&messages).unwrap().is_none());
}

#[test]
fn favicon_updates_replace_unwritten_batches_and_can_be_retired() {
    let queue = FaviconQueue::default();
    let (_sender, messages) = sync_channel(1);
    queue.replace(Some(favicon_batch(1, 3))).unwrap();
    assert!(queue.next_frame(&messages).unwrap().is_some());
    queue.replace(Some(favicon_batch(2, 1))).unwrap();
    let frame = queue.next_frame(&messages).unwrap().unwrap();
    let json: serde_json::Value = serde_json::from_slice(&frame).unwrap();
    assert_eq!(json["generation"], 2);
    assert_eq!(json["icons"][0]["window_id"], 1);
    assert!(queue.next_frame(&messages).unwrap().is_none());
    queue.replace(Some(favicon_batch(2, 3))).unwrap();
    queue.replace(None).unwrap();
    assert!(queue.next_frame(&messages).unwrap().is_none());
}

#[test]
fn blocked_favicons_leave_control_capacity_and_yield_between_frames() {
    struct PausedWriter {
        output: SyncSender<Vec<u8>>,
        advance: Receiver<()>,
    }
    impl Write for PausedWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.output
                .send(bytes.to_vec())
                .map_err(std::io::Error::other)?;
            self.advance
                .recv_timeout(Duration::from_secs(3))
                .map_err(std::io::Error::other)?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let queue = Arc::new(FaviconQueue::default());
    queue.replace(Some(favicon_batch(1, 32))).unwrap();
    let (sender, messages) = sync_channel(16);
    let (output, observed) = sync_channel(1);
    let (advance, resume) = sync_channel(1);
    let worker_queue = Arc::clone(&queue);
    let worker = std::thread::spawn(move || {
        write_messages(
            &mut PausedWriter {
                output,
                advance: resume,
            },
            messages,
            &worker_queue,
            &AtomicBool::new(false),
        )
    });
    let first = observed.recv_timeout(Duration::from_secs(3)).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&first).unwrap();
    assert_eq!(json["command"], "favicons");
    for _ in 0..32 {
        queue.replace(Some(favicon_batch(1, 32))).unwrap();
    }
    let controls: Vec<_> = (0..16)
        .map(|index| {
            encode(if index == 0 {
                Message::Hide
            } else {
                Message::Notice {
                    message: "Fixture control",
                }
            })
            .unwrap()
        })
        .collect();
    for bytes in &controls {
        sender.try_send(Frame::Control(bytes.clone())).unwrap();
    }
    advance.send(()).unwrap();
    for expected in controls {
        assert_eq!(
            observed.recv_timeout(Duration::from_secs(3)).unwrap(),
            expected
        );
        // Retire the rest only after proving that control traffic overtook it.
        queue.replace(None).unwrap();
        advance.send(()).unwrap();
    }
    drop(sender);
    worker.join().unwrap().unwrap();
    assert!(observed.try_recv().is_err());
}
