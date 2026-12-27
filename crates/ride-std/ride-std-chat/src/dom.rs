//! Persistent live WIT `ride:ratatui@0.1.2` DOM handles for `/chat`.

use crate::composer::ComposerNodes;
use crate::help_card::{self, HelpCard};
use crate::inbox;
use crate::model::{MessageDraft, chrome_slot_text};
use crate::ride::ratatui::dom::{Node, Surface};
use crate::ride::ratatui::types::{ModalProps, Overflow, SurfaceTone};
use crate::state::ChatView;
use crate::status_bar::{StatusBarInput, StatusBarNodes};
use crate::ui;

pub struct ChatDom {
    pub root: Node,
    pub main_slot: Node,
    pub history_box: Option<Node>,
    last_help: Option<HelpCard>,
    pub inbox_slot: Node,
    last_inbox: Option<Vec<MessageDraft>>,
    pub composer: ComposerNodes,
    pub status: StatusBarNodes,
    pub sub_slot: Node,
    help_modal: Option<Node>,
}

impl ChatDom {
    pub fn mount(surface: &Surface, view: &ChatView) -> Self {
        let mut root_s = ui::col();
        root_s.flex_grow = 1.0;
        root_s.bg = SurfaceTone::Canvas;
        let root = surface.create_box(&root_s);

        let mut main_s = ui::col();
        main_s.flex_grow = 1.0;
        main_s.bg = SurfaceTone::Canvas;
        main_s.overflow = Overflow::Hidden;
        let main_slot = surface.create_box(&main_s);

        let inbox_slot = surface.create_box(&ui::col());
        let composer = ComposerNodes::mount(surface, &view.composer);
        let status = StatusBarNodes::mount(surface);
        let sub_slot = surface.create_box(&ui::col());

        root.append_child(&main_slot);
        root.append_child(&inbox_slot);
        root.append_child(&composer.root);
        root.append_child(&status.root);
        root.append_child(&sub_slot);
        surface.set_root(&root);

        Self {
            root,
            main_slot,
            history_box: None,
            last_help: None,
            inbox_slot,
            last_inbox: None,
            composer,
            status,
            sub_slot,
            help_modal: None,
        }
    }

    pub fn ensure_history_box(&mut self, surface: &Surface) -> &Node {
        if self.history_box.is_none() {
            self.main_slot.clear_children();
            self.last_help = None;
            let mut s = ui::col();
            s.flex_grow = 1.0;
            s.bg = SurfaceTone::Canvas;
            s.overflow = Overflow::Hidden;
            s.id = Some("history".into());
            let list = surface.create_box(&s);
            self.main_slot.append_child(&list);
            self.history_box = Some(list);
        }
        self.history_box.as_ref().expect("history box just created")
    }

    pub fn sync_chrome(&mut self, surface: &Surface, view: &ChatView) {
        if view.history.row_count > 0 {
            self.ensure_history_box(surface);
        } else {
            let switched = self.history_box.take().is_some();
            let card = view.help_card_data();
            if switched || self.last_help.as_ref() != Some(&card) {
                self.main_slot.clear_children();
                self.main_slot
                    .append_child(&help_card::build(surface, &card));
                self.last_help = Some(card);
            }
        }

        if self.last_inbox.as_ref() != Some(&view.live_state.inbox) {
            inbox::sync_slot(surface, &self.inbox_slot, &view.live_state.inbox);
            self.last_inbox = Some(view.live_state.inbox.clone());
        }

        self.composer.sync(
            surface,
            &view.composer,
            &view.commands,
            view.composer_top_meta(),
        );
        self.sync_status(view);
        view.bottom_panel.sync_slot(surface, &self.sub_slot);
        self.sync_help_modal(surface, view);
    }

    pub fn sync_status(&self, view: &ChatView) {
        let primary = chrome_slot_text(&view.chrome_slots, "status_primary");
        let secondary = chrome_slot_text(&view.chrome_slots, "status_secondary");
        self.status.update(&StatusBarInput {
            primary_meta: primary.as_deref(),
            secondary_meta: secondary.as_deref(),
            active_agent: view.active_agent(),
            pending_model: view.effective_model(),
            model_status: view.model_status(),
            last_error: view.last_error.as_deref(),
            following_tail: view.history.following_tail(),
        });
    }

    fn sync_help_modal(&mut self, surface: &Surface, view: &ChatView) {
        let want = view.show_help && view.history.row_count > 0;
        match (want, self.help_modal.is_some()) {
            (true, false) => {
                let mut ms = ui::col();
                ms.bg = SurfaceTone::Modal;
                let modal = surface.create_modal(
                    &ModalProps {
                        title: "Ride 快捷键与指令帮助".into(),
                        subtitle: Some("Esc 关闭".into()),
                        width_pct: 80,
                        height_pct: 80,
                        dismissible: true,
                    },
                    &ms,
                );
                modal.append_child(&help_card::build(surface, &view.help_card_data()));
                self.root.append_child(&modal);
                self.help_modal = Some(modal);
            }
            (false, true) => {
                if let Some(modal) = self.help_modal.take() {
                    self.root.remove_child(&modal);
                }
            }
            _ => {}
        }
    }
}
