//! Wasmtime 51 `ride:ratatui/dom` resource host implementation (`HostSurface`, `HostNode`).

use std::sync::Arc;

use ride_kernel::wasm::HostState;
use wasmtime::component::{Accessor, HasSelf, Resource, StreamReader};

use crate::engine::dom::{NodeEntry, NodeId, NodeKind};

use super::extension::{SurfaceSession, bindings};
use super::extension_conv::{
    UiEventProducer, from_wit_action, from_wit_align_t, from_wit_collapsible, from_wit_input,
    from_wit_level, from_wit_list_item, from_wit_modal, from_wit_span, from_wit_style,
    from_wit_tone, from_wit_vlist, from_wit_wrap,
};
use super::proxy::{RouterCommand, check_topic_cap};

use bindings::ride::ratatui::types as wit;

pub struct HostSurface {
    pub(super) session: Arc<SurfaceSession>,
}

impl Drop for HostSurface {
    fn drop(&mut self) {
        self.session.close_from_guest();
    }
}

pub struct HostNode {
    pub(super) session: Arc<SurfaceSession>,
    pub(super) node_id: NodeId,
}

impl Drop for HostNode {
    fn drop(&mut self) {
        if let Ok(mut dom) = self.session.dom.lock() {
            dom.release_handle(self.node_id);
        }
    }
}

impl bindings::ride::ratatui::dom::Host for HostState {}

fn get_node(state: &HostState, res: &Resource<HostNode>) -> Option<(Arc<SurfaceSession>, NodeId)> {
    state
        .table()
        .get(res)
        .ok()
        .map(|n| (Arc::clone(&n.session), n.node_id))
}

fn get_surface(state: &HostState, res: &Resource<HostSurface>) -> Option<Arc<SurfaceSession>> {
    state.table().get(res).ok().map(|s| Arc::clone(&s.session))
}

fn push_node(
    state: &mut HostState,
    surf: &Resource<HostSurface>,
    kind: NodeKind,
    style: wit::Style,
) -> Resource<HostNode> {
    let session = get_surface(state, surf).expect("valid surface resource");
    let node_id = {
        let mut dom = session.dom.lock().unwrap_or_else(|e| e.into_inner());
        dom.create_node(kind, from_wit_style(style))
    };
    state
        .table_mut()
        .push(HostNode { session, node_id })
        .expect("push node resource")
}

impl bindings::ride::ratatui::dom::HostNode for HostState {
    fn set_style(&mut self, self_: Resource<HostNode>, s: wit::Style) {
        if let Some((session, id)) = get_node(self, &self_)
            && let Ok(mut dom) = session.dom.lock()
            && let Some(entry) = dom.staging.nodes.get_mut(&id)
        {
            entry.style = from_wit_style(s);
        }
    }

    fn set_text(
        &mut self,
        self_: Resource<HostNode>,
        content: String,
        wrap: wit::TextWrap,
        align: wit::TextAlign,
    ) {
        if let Some((session, id)) = get_node(self, &self_)
            && let Ok(mut dom) = session.dom.lock()
            && let Some(entry) = dom.staging.nodes.get_mut(&id)
        {
            entry.kind = NodeKind::Text {
                content,
                wrap: from_wit_wrap(wrap),
                align: from_wit_align_t(align),
            };
        }
    }

    fn set_rich_text(
        &mut self,
        self_: Resource<HostNode>,
        spans: Vec<wit::TextSpan>,
        wrap: wit::TextWrap,
        align: wit::TextAlign,
    ) {
        if let Some((session, id)) = get_node(self, &self_)
            && let Ok(mut dom) = session.dom.lock()
            && let Some(entry) = dom.staging.nodes.get_mut(&id)
        {
            entry.kind = NodeKind::RichText {
                spans: spans.into_iter().map(from_wit_span).collect(),
                wrap: from_wit_wrap(wrap),
                align: from_wit_align_t(align),
            };
        }
    }

    fn set_markdown(
        &mut self,
        self_: Resource<HostNode>,
        content: String,
        streaming: bool,
        dimmed: bool,
    ) {
        if let Some((session, id)) = get_node(self, &self_)
            && let Ok(mut dom) = session.dom.lock()
            && let Some(entry) = dom.staging.nodes.get_mut(&id)
        {
            entry.kind = NodeKind::Markdown {
                content,
                streaming,
                dimmed,
            };
        }
    }

    fn append_markdown(&mut self, self_: Resource<HostNode>, delta: String) {
        if let Some((session, id)) = get_node(self, &self_)
            && let Ok(mut dom) = session.dom.lock()
        {
            dom.append_markdown(id, &delta);
        }
    }

    fn set_input(&mut self, self_: Resource<HostNode>, props: wit::InputProps) {
        if let Some((session, id)) = get_node(self, &self_)
            && let Ok(mut dom) = session.dom.lock()
        {
            let converted = from_wit_input(props);
            if let Some(entry) = dom.staging.nodes.get_mut(&id) {
                entry.kind = NodeKind::Input(converted.clone());
            }
            if let Some(ed) = dom.widgets.editors.get_mut(&id) {
                ed.set_text_preserving_cursor_if_equal(converted.value);
            }
        }
    }

    fn set_input_value(&mut self, self_: Resource<HostNode>, value: String) {
        if let Some((session, id)) = get_node(self, &self_)
            && let Ok(mut dom) = session.dom.lock()
        {
            dom.set_input_value(id, value);
        }
    }

    fn get_input_value(&mut self, self_: Resource<HostNode>) -> String {
        get_node(self, &self_)
            .and_then(|(session, id)| session.dom.lock().ok().map(|d| d.get_input_value(id)))
            .unwrap_or_default()
    }

    fn set_list(
        &mut self,
        self_: Resource<HostNode>,
        items: Vec<wit::ListItem>,
        selected: Option<u32>,
        empty_text: Option<String>,
    ) {
        if let Some((session, id)) = get_node(self, &self_)
            && let Ok(mut dom) = session.dom.lock()
            && let Some(entry) = dom.staging.nodes.get_mut(&id)
        {
            entry.kind = NodeKind::List {
                items: items.into_iter().map(from_wit_list_item).collect(),
                selected,
                empty_text,
            };
        }
    }

    fn set_virtual_list(&mut self, self_: Resource<HostNode>, props: wit::VirtualListProps) {
        if let Some((session, id)) = get_node(self, &self_)
            && let Ok(mut dom) = session.dom.lock()
            && let Some(entry) = dom.staging.nodes.get_mut(&id)
        {
            entry.kind = NodeKind::VirtualList(from_wit_vlist(props));
        }
    }

    fn set_virtual_slot(
        &mut self,
        self_: Resource<HostNode>,
        index: u32,
        child: Resource<HostNode>,
    ) {
        if let (Some((session, vid)), Some((_, cid))) =
            (get_node(self, &self_), get_node(self, &child))
            && let Ok(mut dom) = session.dom.lock()
        {
            dom.set_virtual_slot(vid, index, cid);
        }
    }

    fn remove_virtual_slot(&mut self, self_: Resource<HostNode>, index: u32) {
        if let Some((session, vid)) = get_node(self, &self_)
            && let Ok(mut dom) = session.dom.lock()
        {
            dom.remove_virtual_slot(vid, index);
        }
    }

    fn scroll_to_bottom(&mut self, self_: Resource<HostNode>) {
        if let Some((session, vid)) = get_node(self, &self_)
            && let Ok(mut dom) = session.dom.lock()
        {
            let est = match dom.staging.nodes.get(&vid) {
                Some(NodeEntry {
                    kind: NodeKind::VirtualList(p),
                    ..
                }) => p.estimated_item_height,
                _ => return,
            };
            let total = dom
                .widgets
                .vlist_states
                .get(&vid)
                .map(|st| st.total_rows(u32::MAX, est))
                .unwrap_or(0);
            let _ = total;
            if let Some(NodeEntry {
                kind: NodeKind::VirtualList(props),
                ..
            }) = dom.staging.nodes.get_mut(&vid)
            {
                props.stick_to_bottom = true;
            }
            if let Some(NodeEntry {
                kind: NodeKind::VirtualList(props),
                ..
            }) = dom.committed.nodes.get_mut(&vid)
            {
                props.stick_to_bottom = true;
            }
            dom.commit_seq = dom.commit_seq.wrapping_add(1);
        }
    }

    fn scroll_by(&mut self, self_: Resource<HostNode>, delta: i32) {
        if let Some((session, vid)) = get_node(self, &self_)
            && let Ok(mut dom) = session.dom.lock()
        {
            let props = match dom.committed.nodes.get(&vid) {
                Some(NodeEntry {
                    kind: NodeKind::VirtualList(p),
                    ..
                }) => p.clone(),
                _ => return,
            };
            crate::engine::focus::scroll_virtual_list(
                &mut dom,
                vid,
                props.total_count,
                props.estimated_item_height,
                16,
                delta,
            );
            dom.commit_seq = dom.commit_seq.wrapping_add(1);
        }
    }

    fn set_collapsible(&mut self, self_: Resource<HostNode>, props: wit::CollapsibleProps) {
        if let Some((session, id)) = get_node(self, &self_)
            && let Ok(mut dom) = session.dom.lock()
            && let Some(entry) = dom.staging.nodes.get_mut(&id)
        {
            entry.kind = NodeKind::Collapsible(from_wit_collapsible(props));
        }
    }

    fn set_modal(&mut self, self_: Resource<HostNode>, props: wit::ModalProps) {
        if let Some((session, id)) = get_node(self, &self_)
            && let Ok(mut dom) = session.dom.lock()
            && let Some(entry) = dom.staging.nodes.get_mut(&id)
        {
            entry.kind = NodeKind::Modal(from_wit_modal(props));
        }
    }

    fn set_spinner(&mut self, self_: Resource<HostNode>, label: Option<String>, tone: wit::Tone) {
        if let Some((session, id)) = get_node(self, &self_)
            && let Ok(mut dom) = session.dom.lock()
            && let Some(entry) = dom.staging.nodes.get_mut(&id)
        {
            entry.kind = NodeKind::Spinner {
                label,
                tone: from_wit_tone(tone),
            };
        }
    }

    fn set_divider(&mut self, self_: Resource<HostNode>, label: Option<String>, vertical: bool) {
        if let Some((session, id)) = get_node(self, &self_)
            && let Ok(mut dom) = session.dom.lock()
            && let Some(entry) = dom.staging.nodes.get_mut(&id)
        {
            entry.kind = NodeKind::Divider { label, vertical };
        }
    }

    fn append_child(&mut self, self_: Resource<HostNode>, child: Resource<HostNode>) {
        if let (Some((session, pid)), Some((_, cid))) =
            (get_node(self, &self_), get_node(self, &child))
            && let Ok(mut dom) = session.dom.lock()
        {
            dom.append_child(pid, cid);
        }
    }

    fn insert_before(
        &mut self,
        self_: Resource<HostNode>,
        child: Resource<HostNode>,
        reference: Resource<HostNode>,
    ) {
        if let (Some((session, pid)), Some((_, cid)), Some((_, rid))) = (
            get_node(self, &self_),
            get_node(self, &child),
            get_node(self, &reference),
        ) && let Ok(mut dom) = session.dom.lock()
        {
            dom.insert_before(pid, cid, rid);
        }
    }

    fn remove_child(&mut self, self_: Resource<HostNode>, child: Resource<HostNode>) {
        if let (Some((session, pid)), Some((_, cid))) =
            (get_node(self, &self_), get_node(self, &child))
            && let Ok(mut dom) = session.dom.lock()
        {
            dom.remove_child(pid, cid);
        }
    }

    fn clear_children(&mut self, self_: Resource<HostNode>) {
        if let Some((session, pid)) = get_node(self, &self_)
            && let Ok(mut dom) = session.dom.lock()
        {
            dom.clear_children(pid);
        }
    }

    fn drop(&mut self, rep: Resource<HostNode>) -> wasmtime::Result<()> {
        let _ = self.table_mut().delete(rep);
        Ok(())
    }
}

impl bindings::ride::ratatui::dom::HostSurface for HostState {
    fn create_box(&mut self, self_: Resource<HostSurface>, s: wit::Style) -> Resource<HostNode> {
        push_node(self, &self_, NodeKind::Box, s)
    }

    fn create_text(
        &mut self,
        self_: Resource<HostSurface>,
        content: String,
        wrap: wit::TextWrap,
        align: wit::TextAlign,
        s: wit::Style,
    ) -> Resource<HostNode> {
        push_node(
            self,
            &self_,
            NodeKind::Text {
                content,
                wrap: from_wit_wrap(wrap),
                align: from_wit_align_t(align),
            },
            s,
        )
    }

    fn create_rich_text(
        &mut self,
        self_: Resource<HostSurface>,
        spans: Vec<wit::TextSpan>,
        wrap: wit::TextWrap,
        align: wit::TextAlign,
        s: wit::Style,
    ) -> Resource<HostNode> {
        push_node(
            self,
            &self_,
            NodeKind::RichText {
                spans: spans.into_iter().map(from_wit_span).collect(),
                wrap: from_wit_wrap(wrap),
                align: from_wit_align_t(align),
            },
            s,
        )
    }

    fn create_markdown(
        &mut self,
        self_: Resource<HostSurface>,
        content: String,
        streaming: bool,
        dimmed: bool,
        s: wit::Style,
    ) -> Resource<HostNode> {
        push_node(
            self,
            &self_,
            NodeKind::Markdown {
                content,
                streaming,
                dimmed,
            },
            s,
        )
    }

    fn create_input(
        &mut self,
        self_: Resource<HostSurface>,
        props: wit::InputProps,
        s: wit::Style,
    ) -> Resource<HostNode> {
        push_node(self, &self_, NodeKind::Input(from_wit_input(props)), s)
    }

    fn create_list(
        &mut self,
        self_: Resource<HostSurface>,
        items: Vec<wit::ListItem>,
        selected: Option<u32>,
        empty_text: Option<String>,
        s: wit::Style,
    ) -> Resource<HostNode> {
        push_node(
            self,
            &self_,
            NodeKind::List {
                items: items.into_iter().map(from_wit_list_item).collect(),
                selected,
                empty_text,
            },
            s,
        )
    }

    fn create_virtual_list(
        &mut self,
        self_: Resource<HostSurface>,
        props: wit::VirtualListProps,
        s: wit::Style,
    ) -> Resource<HostNode> {
        push_node(
            self,
            &self_,
            NodeKind::VirtualList(from_wit_vlist(props)),
            s,
        )
    }

    fn create_collapsible(
        &mut self,
        self_: Resource<HostSurface>,
        props: wit::CollapsibleProps,
        s: wit::Style,
    ) -> Resource<HostNode> {
        push_node(
            self,
            &self_,
            NodeKind::Collapsible(from_wit_collapsible(props)),
            s,
        )
    }

    fn create_modal(
        &mut self,
        self_: Resource<HostSurface>,
        props: wit::ModalProps,
        s: wit::Style,
    ) -> Resource<HostNode> {
        push_node(self, &self_, NodeKind::Modal(from_wit_modal(props)), s)
    }

    fn create_spinner(
        &mut self,
        self_: Resource<HostSurface>,
        label: Option<String>,
        tone: wit::Tone,
        s: wit::Style,
    ) -> Resource<HostNode> {
        push_node(
            self,
            &self_,
            NodeKind::Spinner {
                label,
                tone: from_wit_tone(tone),
            },
            s,
        )
    }

    fn create_divider(
        &mut self,
        self_: Resource<HostSurface>,
        label: Option<String>,
        vertical: bool,
        s: wit::Style,
    ) -> Resource<HostNode> {
        push_node(self, &self_, NodeKind::Divider { label, vertical }, s)
    }

    fn set_root(&mut self, self_: Resource<HostSurface>, root: Resource<HostNode>) {
        if let (Some(session), Some((_, nid))) = (get_surface(self, &self_), get_node(self, &root))
            && let Ok(mut dom) = session.dom.lock()
        {
            dom.set_root(nid);
        }
    }

    fn clear_root(&mut self, self_: Resource<HostSurface>) {
        if let Some(session) = get_surface(self, &self_)
            && let Ok(mut dom) = session.dom.lock()
        {
            dom.clear_root();
        }
    }

    fn focus(&mut self, self_: Resource<HostSurface>, target: Resource<HostNode>) {
        if let (Some(session), Some((_, nid))) =
            (get_surface(self, &self_), get_node(self, &target))
            && let Ok(mut dom) = session.dom.lock()
        {
            dom.focus(nid);
        }
    }

    fn blur(&mut self, self_: Resource<HostSurface>) {
        if let Some(session) = get_surface(self, &self_)
            && let Ok(mut dom) = session.dom.lock()
        {
            dom.blur();
        }
    }

    fn commit(&mut self, self_: Resource<HostSurface>) {
        if let Some(session) = get_surface(self, &self_)
            && let Ok(mut dom) = session.dom.lock()
        {
            dom.commit();
        }
    }

    fn ack(&mut self, self_: Resource<HostSurface>, handled: bool) {
        if let Some(session) = get_surface(self, &self_) {
            session.finish_ack(handled);
        }
    }

    fn stream_open(
        &mut self,
        self_: Resource<HostSurface>,
        target_bundle: String,
        target_module: String,
        channel: String,
        filter_json: Option<String>,
    ) -> Result<u64, String> {
        let session =
            get_surface(self, &self_).ok_or_else(|| "surface is no longer active".to_string())?;
        let services = session
            .registry
            .services()
            .ok_or_else(|| "TUI host services are not attached".to_string())?;
        let caller = ride_kernel::ModuleAddress::new(
            &self.bundle_context().bundle_name,
            &self.module_manifest().name,
        );
        let target = ride_kernel::ModuleAddress::new(target_bundle, target_module);
        let sub_id = services.stream_open(
            session.view_id,
            &caller,
            &target,
            &channel,
            filter_json.as_deref(),
        )?;
        session.registry.record_stream(session.view_id, sub_id);
        Ok(sub_id)
    }

    fn stream_close(&mut self, self_: Resource<HostSurface>, sub_id: u64) {
        if let Some(session) = get_surface(self, &self_)
            && let Some(services) = session.registry.services()
        {
            services.stream_close(sub_id);
        }
    }

    fn topic_set(
        &mut self,
        self_: Resource<HostSurface>,
        topic: String,
        payload_json: String,
    ) -> Result<(), String> {
        let session =
            get_surface(self, &self_).ok_or_else(|| "surface is no longer active".to_string())?;
        let topics = session.registry.topics_for_instance(session.instance_id);
        check_topic_cap(&self.module_manifest().capabilities, &topics, &topic, true)?;
        let services = session
            .registry
            .services()
            .ok_or_else(|| "TUI host services are not attached".to_string())?;
        services
            .topics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set(topic.clone(), payload_json.clone());
        session.registry.push_command(
            session.view_id,
            RouterCommand::TopicUpdated {
                topic,
                payload_json,
            },
        );
        Ok(())
    }

    fn navigate(
        &mut self,
        self_: Resource<HostSurface>,
        route_path: String,
        params_json: Option<String>,
    ) -> Result<(), String> {
        let session =
            get_surface(self, &self_).ok_or_else(|| "surface is no longer active".to_string())?;
        session.registry.push_command(
            session.view_id,
            RouterCommand::Navigate {
                caller_bundle: self.bundle_context().bundle_name.clone(),
                caller_module: self.module_manifest().name.clone(),
                route_path,
                params_json,
            },
        );
        Ok(())
    }

    fn open_modal(
        &mut self,
        self_: Resource<HostSurface>,
        route_path: String,
        params_json: Option<String>,
    ) -> Result<(), String> {
        let session =
            get_surface(self, &self_).ok_or_else(|| "surface is no longer active".to_string())?;
        session.registry.push_command(
            session.view_id,
            RouterCommand::OpenModal {
                caller_bundle: self.bundle_context().bundle_name.clone(),
                caller_module: self.module_manifest().name.clone(),
                route_path,
                params_json,
            },
        );
        Ok(())
    }

    fn close_modal(&mut self, self_: Resource<HostSurface>) -> Result<(), String> {
        let session =
            get_surface(self, &self_).ok_or_else(|| "surface is no longer active".to_string())?;
        session
            .registry
            .push_command(session.view_id, RouterCommand::CloseModal);
        Ok(())
    }

    fn go_back(&mut self, self_: Resource<HostSurface>) -> Result<(), String> {
        let session =
            get_surface(self, &self_).ok_or_else(|| "surface is no longer active".to_string())?;
        session
            .registry
            .push_command(session.view_id, RouterCommand::GoBack);
        Ok(())
    }

    fn toast(&mut self, self_: Resource<HostSurface>, level: wit::LogLevel, msg: String) {
        if let Some(session) = get_surface(self, &self_) {
            session.registry.push_command(
                session.view_id,
                RouterCommand::Toast {
                    level: from_wit_level(level),
                    msg,
                },
            );
        }
    }

    fn request_host_action(
        &mut self,
        self_: Resource<HostSurface>,
        action: wit::HostAction,
    ) -> Result<(), String> {
        let session =
            get_surface(self, &self_).ok_or_else(|| "surface is no longer active".to_string())?;
        session.registry.push_command(
            session.view_id,
            RouterCommand::HostAction(from_wit_action(action)),
        );
        Ok(())
    }

    fn drop(&mut self, rep: Resource<HostSurface>) -> wasmtime::Result<()> {
        let _ = self.table_mut().delete(rep);
        Ok(())
    }
}

impl bindings::ride::ratatui::dom::HostSurfaceWithStore<HostState> for HasSelf<HostState> {
    async fn events(
        accessor: &Accessor<HostState, Self>,
        self_: Resource<HostSurface>,
    ) -> StreamReader<wit::UiEvent> {
        let rx = accessor.with(|mut access| {
            let session = get_surface(access.get(), &self_).expect("valid surface");
            session
                .event_rx
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
                .expect("surface.events() called only once")
        });
        let producer = UiEventProducer { rx, peeked: None };
        accessor
            .with(|mut access| StreamReader::new(&mut access, producer))
            .expect("create ui-event stream")
    }
}
