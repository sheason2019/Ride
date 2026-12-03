//! Which rows a document change moved, from the change events alone: a row is
//! named by the place of the record whose view it is, and a row that changed
//! at all is one the screen reads again.
//!
//! The tracker is fed by the document's own subscription, so a screen asks
//! what moved since its last frame and nothing walks the whole conversation to
//! find out.

use super::read::is_visible_row;
use super::*;
use loro::event::{Diff, DiffEvent, ListDiffItem};
use loro::{ContainerID, Index};
use std::collections::BTreeMap;

/// What a document change touched, as the places it named: the records that
/// changed, the row each record belongs to, and where the listing structure
/// moved. `unmappable` says the change was one no row can be named for — a
/// move, an unknown delta — so the whole conversation is what moved.
#[derive(Debug, Default)]
pub struct RowTouched {
    pub(crate) records: std::collections::BTreeSet<usize>,
    pub(crate) structure_from: Option<usize>,
    pub(crate) unmappable: bool,
    /// The row each changed record belongs to, as the document stood when the
    /// change was noted: a record inside a run of tool results belongs to the
    /// row that called it.
    pub(crate) owners: BTreeMap<usize, usize>,
}

impl RowTouched {
    pub fn note(&mut self, prompts: &ContainerID, event: &DiffEvent<'_>) {
        for changed in &event.events {
            if changed.path.first().is_none_or(|(root, _)| root != prompts) {
                continue;
            }
            if changed.is_unknown {
                self.unmappable = true;
            }
            match changed.path.get(1) {
                Some((_, Index::Seq(at))) => {
                    self.records.insert(*at);
                }
                None => self.note_listing(&changed.diff),
                Some(_) => self.unmappable = true,
            }
        }
    }

    fn note_listing(&mut self, diff: &Diff<'_>) {
        let Diff::List(items) = diff else {
            self.unmappable = true;
            return;
        };
        let mut at = 0;
        for item in items {
            match item {
                ListDiffItem::Retain { retain } => at += retain,
                ListDiffItem::Insert { insert, is_move } => {
                    if *is_move {
                        self.unmappable = true;
                    }
                    self.joined_or_left(at);
                    at += insert.len();
                }
                ListDiffItem::Delete { .. } => self.joined_or_left(at),
            }
        }
    }

    fn joined_or_left(&mut self, at: usize) {
        self.structure_from = Some(self.structure_from.map_or(at, |from| from.min(at)));
    }
}

impl Conversation {
    /// The row a record at `at` is drawn in: its own row when it is one, the
    /// row above it when it is a tool result absorbed by that row.
    pub(crate) fn owner_row(&self, at: usize) -> Option<usize> {
        (0..=at).rev().find(|place| {
            self.record_map_at(*place)
                .is_some_and(|map| is_visible_row(&map))
        })
    }

    /// Watches the document's rows, feeding `touched` with every change: the
    /// record places that moved, and the row each belongs to.
    pub fn watch_rows(&self, touched: Arc<Mutex<RowTouched>>) -> loro::Subscription {
        let prompts = self.doc.get_list(PROMPTS).id();
        let held = self.clone();
        self.doc.subscribe_root(Arc::new(move |event| {
            let mut touched = touched.lock().unwrap_or_else(|err| err.into_inner());
            touched.note(&prompts, &event);
            if touched.unmappable {
                return;
            }
            for changed in &event.events {
                if changed
                    .path
                    .first()
                    .is_none_or(|(root, _)| root != &prompts)
                {
                    continue;
                }
                if let Some((_, Index::Seq(at))) = changed.path.get(1)
                    && let Some(row) = held.owner_row(*at)
                {
                    touched.owners.insert(*at, row);
                }
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_provider::types::{ContentBlock, Role};
    use crate::types::{Prompt, Record, State};
    use chrono::Utc;
    use loro::event::ContainerDiff;

    fn said(role: Role, text: &str) -> Record {
        Record {
            id: uuid::Uuid::now_v7(),
            parent_id: None,
            created_at: Utc::now(),
            prompt: Prompt::Provider(crate::ride::std_provider::types::Prompt::new(
                role,
                vec![ContentBlock::Text(text.into())],
            )),
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: State::Done,
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    #[test]
    fn a_row_move_names_the_row_a_record_belongs_to() {
        let conversation = Conversation::from_doc(loro::LoroDoc::new());
        conversation
            .append(&said(Role::User, "one"))
            .expect("append");
        conversation
            .append(&said(Role::Assistant, "two"))
            .expect("append");
        let touched: Arc<Mutex<RowTouched>> = Arc::default();
        let _watch = conversation.watch_rows(Arc::clone(&touched));
        let listing = conversation.row_count();

        // A state write moves no row.
        conversation
            .set_state(&crate::types::Status::Answering)
            .expect("state");
        let taken = std::mem::take(&mut *touched.lock().unwrap());
        assert_eq!(
            crate::doc::row_move(taken, listing, conversation.row_count()),
            crate::types::RowMove::Rows {
                listing: None,
                changed: Vec::new(),
            }
        );

        // Appending a record names the previous last row and the new one.
        conversation
            .append(&said(Role::User, "three"))
            .expect("append");
        let taken = std::mem::take(&mut *touched.lock().unwrap());
        assert_eq!(
            crate::doc::row_move(taken, listing, conversation.row_count()),
            crate::types::RowMove::Rows {
                listing: Some(3),
                changed: vec![1, 2],
            }
        );
    }

    #[test]
    fn an_unmappable_diff_says_the_whole_conversation_moved() {
        let conversation = Conversation::from_doc(loro::LoroDoc::new());
        conversation
            .append(&said(Role::User, "one"))
            .expect("append");
        let prompts_id = conversation.doc.get_list(PROMPTS).id();
        let path = vec![(prompts_id.clone(), Index::Key(PROMPTS.into()))];
        let moved = DiffEvent {
            triggered_by: loro::EventTriggerKind::Local,
            origin: "test",
            current_target: None,
            events: vec![ContainerDiff {
                target: &prompts_id,
                path: &path,
                is_unknown: false,
                diff: Diff::List(vec![ListDiffItem::Insert {
                    insert: Vec::new(),
                    is_move: true,
                }]),
            }],
        };
        let mut touched = RowTouched::default();
        touched.note(&prompts_id, &moved);
        assert_eq!(
            crate::doc::row_move(touched, 1, 1),
            crate::types::RowMove::Whole
        );
    }

    #[test]
    fn a_move_that_names_too_many_rows_is_said_whole() {
        let too_many = RowTouched {
            records: (0..=crate::types::MAX_NAMED_ROWS).collect(),
            owners: (0..=crate::types::MAX_NAMED_ROWS)
                .map(|at| (at, at))
                .collect(),
            ..Default::default()
        };
        assert_eq!(
            crate::doc::row_move(too_many, 1, 1),
            crate::types::RowMove::Whole
        );
    }
}
