//! Persistent live WIT `ride:ratatui@0.3.0` DOM handles for `/chat`.

use crate::composer::ComposerNodes;
use crate::help_card::{self, HelpCard};
use crate::inbox;
use crate::model::InboxItem;
use crate::ride::ratatui::dom::{Node, Surface};
use crate::ride::ratatui::types::{ModalProps, SurfaceTone, VirtualListProps};
use crate::status_bar::{StatusBarInput, StatusBarNodes};
use crate::ui;
use crate::view::ChatView;

pub struct ChatDom {
    pub root: Node,
    pub main_slot: Node,
    pub history_list: Option<Node>,
    last_vlist: Option<(u32, bool)>,
    last_help: Option<HelpCard>,
    pub inbox_slot: Node,
    last_inbox: Option<Vec<InboxItem>>,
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
            history_list: None,
            last_vlist: None,
            last_help: None,
            inbox_slot,
            last_inbox: None,
            composer,
            status,
            sub_slot,
            help_modal: None,
        }
    }

    pub fn ensure_history_list(&mut self, surface: &Surface, total: u32, stick: bool) -> &Node {
        if let Some(ref list) = self.history_list {
            if self.last_vlist != Some((total, stick)) {
                list.set_virtual_list(VirtualListProps {
                    total_count: total,
                    estimated_item_height: 4,
                    stick_to_bottom: stick,
                    overscan: 3,
                });
                self.last_vlist = Some((total, stick));
            }
        } else {
            self.main_slot.clear_children();
            self.last_help = None;
            let mut s = ui::col();
            s.flex_grow = 1.0;
            s.bg = SurfaceTone::Canvas;
            s.id = Some("history".into());
            let list = surface.create_virtual_list(
                VirtualListProps {
                    total_count: total,
                    estimated_item_height: 4,
                    stick_to_bottom: stick,
                    overscan: 3,
                },
                &s,
            );
            self.main_slot.append_child(&list);
            self.history_list = Some(list);
            self.last_vlist = Some((total, stick));
        }
        self.history_list
            .as_ref()
            .expect("history list just created")
    }

    pub fn sync_chrome(&mut self, surface: &Surface, view: &ChatView) {
        if view.history.row_count > 0 {
            self.ensure_history_list(
                surface,
                view.history.row_count as u32,
                view.history.following_tail,
            );
        } else {
            let switched = self.history_list.take().is_some();
            if switched {
                self.last_vlist = None;
            }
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
        view.sub_agents.sync_slot(surface, &self.sub_slot);
        self.sync_help_modal(surface, view);
    }

    pub fn sync_status(&self, view: &ChatView) {
        self.status.update(&StatusBarInput {
            workspace: &view.workspace_meta,
            active_agent: view.active_agent(),
            pending_model: view.pending_model.as_deref(),
            last_error: view.last_error.as_deref(),
            busy_sub_agents: view.sub_agents.busy_count(),
            following_tail: view.history.following_tail,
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
