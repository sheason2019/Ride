use std::sync::{Arc, Mutex};

use loro::Index;
use loro::event::{ContainerDiff, Diff};
use loro::{ContainerID, LoroDoc};

/// The top-level containers this watcher knows how to describe.
const RECORDS: &str = "records";
const ORDER: &str = "order";

/// What one imported update changed, as the rows a screen draws.
///
/// The document says this itself: importing fires the root subscription, and
/// every diff names the way down to what changed — `records`, then the
/// record's own id, then whatever inside it. That second step is the record,
/// so the rows that moved are read off the event and nothing is guessed.
///
/// This replaces a guess the daemon used to make: it told a screen the last
/// row of the listing had moved, every frame, whatever had happened. A screen
/// that reads one row per frame, told the wrong one, reads that one twice and
/// never learns about the row that changed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Changed {
    /// The records whose body or fields changed, by id, in the order the
    /// document named them.
    pub records: Vec<String>,
    /// Whether the sequence itself changed, leaving a place that may now hold
    /// another row: a record arrived, or a rewind took some away.
    pub order: bool,
}

impl Changed {
    /// Whether nothing moved at all.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty() && !self.order
    }
}

/// Watches a document and remembers what the changes since the last read were.
///
/// Installed once, when the copy is made. An update arrives by import, and an
/// import fires the same subscription a local write does, so one path
/// describes both.
#[derive(Debug, Clone)]
pub struct Watcher {
    held: Arc<Mutex<Changed>>,
    /// The subscription itself. Dropping it stops the watching, so the handle
    /// has to live as long as the watcher: `let _ = doc.subscribe_root(..)`
    /// subscribes and immediately unsubscribes, and a watcher that did that
    /// would see nothing and say so quietly.
    subscription: Arc<loro::Subscription>,
}

impl Watcher {
    /// Watches `doc`: from here on every change is folded into what `take`
    /// hands back.
    pub fn new(doc: &LoroDoc) -> Self {
        let held: Arc<Mutex<Changed>> = Arc::default();
        let into = Arc::clone(&held);
        let subscription = doc.subscribe_root(Arc::new(move |event| {
            let mut held = into.lock().unwrap();
            for diff in &event.events {
                fold(&mut held, diff);
            }
        }));
        Self {
            held,
            subscription: Arc::new(subscription),
        }
    }

    /// What the changes since the last call came to, and the slate cleared.
    ///
    /// Takes rather than reads: an update is applied by one caller, and what
    /// it changed belongs to that caller alone.
    pub fn take(&self) -> Changed {
        let mut held = self.held.lock().unwrap();
        std::mem::take(&mut *held)
    }
}

/// Adds one diff to what has been seen.
fn fold(held: &mut Changed, diff: &ContainerDiff<'_>) {
    let Some((top, _)) = diff.path.first() else {
        return;
    };
    match root_name(top) {
        Some(RECORDS) => {
            // The way down: `records`, then the record it wrote in. A record's
            // own fields and its blocks are both under it.
            if let Some((_, index)) = diff.path.get(1)
                && let Some(id) = named(index)
                && !held.records.iter().any(|held| held == &id)
            {
                held.records.push(id);
            }
        }
        Some(ORDER) => {
            // A list diff on the sequence is a row added or taken away. A map
            // diff there is the row's own `id` field being written as the
            // entry is made — the row arriving, which the listing answers.
            if matches!(diff.diff, Diff::List(_)) {
                held.order = true;
            }
        }
        _ => {}
    }
}

/// The name of a top-level container, when the path step names one.
fn root_name(id: &ContainerID) -> Option<&str> {
    match id {
        ContainerID::Root { name, .. } => Some(name.as_str()),
        ContainerID::Normal { .. } => None,
    }
}

/// The key a path step was written at, when it is a key rather than a place.
fn named(index: &Index) -> Option<String> {
    match index {
        Index::Key(key) => Some(key.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loro::{LoroList, LoroMap, LoroText};

    /// A document of two records in a sequence, as the conversation keeps
    /// them, watched.
    fn watched() -> (LoroDoc, Watcher) {
        let doc = LoroDoc::new();
        let records = doc.get_map(RECORDS);
        let order = doc.get_list(ORDER);
        for id in ["rec-a", "rec-b"] {
            let map = records.ensure_mergeable_map(id).unwrap();
            let text = map.ensure_mergeable_text("body").unwrap();
            text.insert(0, "said").unwrap();
            let entry = order.push_container(LoroMap::new()).unwrap();
            entry.insert("id", id).unwrap();
        }
        doc.commit();
        let watcher = Watcher::new(&doc);
        // The setup is not a change a screen is told about.
        watcher.take();
        (doc, watcher)
    }

    #[test]
    fn a_token_names_the_record_it_was_written_into() {
        let (doc, watcher) = watched();
        let map = doc.get_map(RECORDS).ensure_mergeable_map("rec-b").unwrap();
        let text = map.ensure_mergeable_text("body").unwrap();
        text.insert(4, " more").unwrap();
        doc.commit();

        let changed = watcher.take();
        assert_eq!(changed.records, ["rec-b"]);
        assert!(!changed.order, "a body does not move the listing");
    }

    #[test]
    fn a_field_of_a_record_names_that_record() {
        let (doc, watcher) = watched();
        let map = doc.get_map(RECORDS).ensure_mergeable_map("rec-a").unwrap();
        map.insert("role", "user").unwrap();
        doc.commit();

        assert_eq!(watcher.take().records, ["rec-a"]);
    }

    #[test]
    fn a_row_arriving_moves_the_listing() {
        let (doc, watcher) = watched();
        let order = doc.get_list(ORDER);
        let entry = order.push_container(LoroMap::new()).unwrap();
        entry.insert("id", "rec-c").unwrap();
        doc.commit();

        let changed = watcher.take();
        assert!(changed.order, "a place now holds another row");
    }

    #[test]
    fn nothing_written_is_nothing_moved() {
        let (_doc, watcher) = watched();
        assert!(watcher.take().is_empty());
    }

    #[test]
    fn an_imported_update_is_described_the_same_as_a_local_write() {
        // What a client holds, and what the daemon writes next.
        let (daemon, daemon_watch) = watched();
        let copy = LoroDoc::new();
        copy.import(&daemon.export(loro::ExportMode::Snapshot).unwrap())
            .unwrap();
        let copy_watch = Watcher::new(&copy);
        copy_watch.take();
        daemon_watch.take();

        let before = daemon.state_vv();
        let map = daemon
            .get_map(RECORDS)
            .ensure_mergeable_map("rec-a")
            .unwrap();
        let text = map.ensure_mergeable_text("body").unwrap();
        text.insert(0, "and ").unwrap();
        daemon.commit();
        let update = daemon.export(loro::ExportMode::updates(&before)).unwrap();
        copy.import(&update).unwrap();

        // The same record, read off an import as off a local write.
        assert_eq!(daemon_watch.take().records, ["rec-a"]);
        assert_eq!(copy_watch.take().records, ["rec-a"]);
    }

    #[test]
    fn two_records_in_one_update_are_both_named() {
        let (doc, watcher) = watched();
        let records = doc.get_map(RECORDS);
        for id in ["rec-a", "rec-b"] {
            let map = records.ensure_mergeable_map(id).unwrap();
            map.insert("role", "user").unwrap();
        }
        doc.commit();

        let mut named = watcher.take().records;
        named.sort();
        assert_eq!(named, ["rec-a", "rec-b"]);
    }
}
