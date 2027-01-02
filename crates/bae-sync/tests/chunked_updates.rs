//! Segmented transfers under backpressure, across reconnects and on exit.
mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use bae_model::loro::{ExportMode, LoroDoc, LoroValue};
use bae_sync::{
    ClientId, Connection, ConnectionConfig, DirConfig, DirTransport, DocKey, DocSet, MemDocs,
    Message, SessionConfig, SyncError, SyncSession, Target, Transport,
};

const LIMIT: usize = 2304;
const WRITER: u64 = 7;

fn big() -> DocKey {
    DocKey::parse("a_big").unwrap()
}

fn source() -> MemDocs {
    // One value per packet, enough operations to trigger the connection's background exporter.
    let doc = LoroDoc::new();
    doc.set_peer_id(WRITER).unwrap();
    let mut rng = common::Rng::new(72);
    for i in 0..80 {
        let mut bytes = vec![0; 1600];
        for word in bytes.as_chunks_mut::<8>().0 {
            *word = rng.next().to_le_bytes();
        }
        doc.get_map("m")
            .insert(&format!("k{i}"), LoroValue::Binary(bytes.into()))
            .unwrap();
    }
    doc.commit();
    let mut docs = MemDocs::new();
    docs.load(big(), &doc.export(ExportMode::Snapshot).unwrap())
        .unwrap();
    docs
}

fn assert_synced(a: &MemDocs, b: &MemDocs, key: &DocKey) {
    assert_eq!(a.version(key), b.version(key));
    assert_eq!(
        a.get(key).unwrap().get_deep_value(),
        b.get(key).unwrap().get_deep_value()
    );
}

// Only the receiver's Hello and the sender's updates matter on this one-way link.
struct SlowLink {
    hello: Option<Message>,
    pending: Vec<Message>,
    backlog: usize,
}

impl SlowLink {
    fn connect(receiver: &MemDocs) -> Self {
        let versions = receiver
            .doc_keys()
            .into_iter()
            .map(|k| {
                let version = receiver.version(&k).unwrap();
                (k, version)
            })
            .collect();
        Self {
            hello: Some(Message::hello(ClientId::new("reader").unwrap(), versions)),
            pending: Vec::new(),
            backlog: 0,
        }
    }

    fn deliver(&mut self, receiver: &mut MemDocs) {
        for msg in self.pending.drain(..) {
            let Message::Updates { doc, data, version } = msg else {
                unreachable!()
            };
            if doc == big() {
                // The very first packet after reconnect must start exactly at the
                // reader's counter, even if the previous link lost a queued packet.
                let before = receiver.version(&doc).unwrap_or_default();
                let meta = LoroDoc::decode_import_blob_meta(&data, true).unwrap();
                assert_eq!(
                    meta.partial_start_vv.get(&WRITER).copied().unwrap_or(0),
                    before.get(&WRITER).copied().unwrap_or(0)
                );
            }
            receiver.import(&doc, &data).unwrap();
            assert_eq!(receiver.version(&doc), Some(version));
        }
        self.backlog = 0;
    }
}

impl Transport for SlowLink {
    fn send(&mut self, msg: Message) -> Result<(), SyncError> {
        let size = msg.encoded_len();
        assert!(size <= LIMIT, "oversized frame: {size}");
        if matches!(msg, Message::Updates { .. }) {
            self.backlog += size;
            self.pending.push(msg);
        }
        Ok(())
    }

    fn recv(&mut self) -> Result<Option<Message>, SyncError> {
        Ok(self.hello.take())
    }

    fn backlog(&self) -> usize {
        self.backlog
    }

    fn max_message_size(&self) -> Option<usize> {
        Some(LIMIT)
    }
}

fn sender() -> SyncSession {
    let mut config = SessionConfig::new(ClientId::new("sender").unwrap());
    config.max_backlog = Some(LIMIT);
    SyncSession::new(config)
}

fn pump(session: &mut SyncSession, docs: &mut MemDocs, link: &mut dyn Transport) {
    let out = session.pump(docs, link).unwrap();
    assert!(out.errors.is_empty(), "{:?}", out.errors);
}

#[test]
fn chunked_send_respects_flow_control_and_does_not_starve_small_doc() {
    let mut a = source();
    let mut b = MemDocs::new();
    let small = DocKey::parse("b_small").unwrap();
    let tiny = LoroDoc::new();
    tiny.get_map("m").insert("v", "tiny").unwrap();
    a.load(small.clone(), &tiny.export(ExportMode::Snapshot).unwrap())
        .unwrap();

    let mut session = sender();
    let mut link = SlowLink::connect(&b);
    pump(&mut session, &mut a, &mut link);
    assert_eq!(link.pending.len(), 2);
    assert!(link.pending.iter().all(|msg| msg.doc() == Some(&big())));
    let held = session.stats().held_back;
    pump(&mut session, &mut a, &mut link);
    assert_eq!(link.pending.len(), 2);
    assert!(session.stats().held_back > held);
    link.deliver(&mut b);

    pump(&mut session, &mut a, &mut link);
    assert_eq!(link.pending.first().unwrap().doc(), Some(&small));
    link.deliver(&mut b);
    assert_synced(&a, &b, &small);
    assert_ne!(a.version(&big()), b.version(&big()));
    assert_eq!(session.unsynced(&a), [big()]);

    let out = session.flush(&a, &mut link).unwrap();
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    link.deliver(&mut b);
    assert!(session.unsynced(&a).is_empty());
    assert_synced(&a, &b, &big());
}

#[test]
fn chunked_send_resumes_after_reset_without_resending_received_prefix() {
    let mut a = source();
    let mut b = MemDocs::new();
    let mut session = sender();
    let mut old = SlowLink::connect(&b);
    pump(&mut session, &mut a, &mut old);
    old.deliver(&mut b);
    assert!(b.version(&big()).is_some());
    assert_ne!(a.version(&big()), b.version(&big()));

    // These packets reached the link but never reached the reader.
    pump(&mut session, &mut a, &mut old);
    assert!(!old.pending.is_empty());
    session.reset();
    let mut resumed = SlowLink::connect(&b);
    for _ in 0..80 {
        pump(&mut session, &mut a, &mut resumed);
        resumed.deliver(&mut b);
        if session.unsynced(&a).is_empty() {
            break;
        }
    }
    assert!(session.unsynced(&a).is_empty());
    assert_synced(&a, &b, &big());
}

#[test]
fn connection_close_flushes_pending_segments_and_edits_made_during_upload() {
    for edit_before_close in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let target = Target::Folder(tmp.path().to_owned());
        let mut config = ConnectionConfig::new(ClientId::new("writer").unwrap(), Arc::new(|| {}));
        let folder = DirConfig {
            record_limit: LIMIT,
            watch: false,
            poll_interval: Duration::from_millis(10),
            ..DirConfig::default()
        };
        config.folder = folder.clone();
        let mut settings = target.session_config(config.client.clone());
        settings.min_send_interval = Duration::from_secs(3600);
        config.session = Some(settings);
        let mut connection = Connection::start(target, config);
        let mut a = source();

        let deadline = Instant::now() + Duration::from_secs(20);
        while connection.session().stats().bytes_sent == 0 {
            let out = connection.pump(&mut a);
            assert!(out.errors.is_empty(), "{:?}", out.errors);
            assert!(Instant::now() < deadline, "{:?}", connection.status());
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(connection.is_online());
        assert_eq!(connection.session().unsynced(&a), [big()]);
        if edit_before_close {
            let doc = a.get(&big()).unwrap();
            doc.get_map("m").insert("last", "before close").unwrap();
            doc.commit();
        }
        let mut closing = connection.close(&mut a);
        assert!(closing.unsynced().is_empty(), "{:?}", closing.unsynced());
        closing
            .wait(Duration::from_secs(20))
            .expect("close timed out")
            .as_ref()
            .unwrap();

        // A fresh peer must recover all the writes from the actual log on disk.
        let id = ClientId::new("reader").unwrap();
        let mut link = DirTransport::open(tmp.path(), id.clone(), folder).unwrap();
        let mut reader = SyncSession::new(SessionConfig::new(id));
        let mut b = MemDocs::new();
        for _ in 0..6 {
            pump(&mut reader, &mut b, &mut link);
            if b.version(&big()) == a.version(&big()) {
                break;
            }
        }
        assert!(link.stats().records_read >= 3);
        assert_synced(&a, &b, &big());
        link.close().unwrap();
    }
}
