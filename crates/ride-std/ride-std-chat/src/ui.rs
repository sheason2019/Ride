//! Thin local helpers over generated `ride:ratatui@0.1.2` WIT bindings for `ride-std-chat`.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::task::{Poll, Waker};

use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use wit_bindgen::StreamReader;
use wit_bindgen::rt::async_support::spawn_local;

use crate::model::{PEER_STREAM, TOPIC_ACTIVE_AGENT};
use crate::ride::kernel::bus::{self, RequestNode, RequestOptions};
use crate::ride::ratatui::dom::{Node, Surface};
use crate::ride::ratatui::types::{
    Align, BorderStyle, BoxBorder, Dimension, FlexDirection, Justify, Overflow, Spacing, Style,
    SurfaceTone, TextAlign, TextSpan, TextWrap, Tone,
};

pub const STATE_READ_CHANNEL: &str = crate::contract::channels::KERNEL_STATE_READ;
pub const STATE_WRITE_ACTIVE_AGENT_CHANNEL: &str =
    crate::contract::channels::KERNEL_STATE_WRITE_ACTIVE_AGENT;
pub const STATE_CHANGED_CHANNEL: &str = crate::contract::channels::KERNEL_STATE_CHANGED;

pub fn style(direction: FlexDirection) -> Style {
    Style {
        direction,
        flex_grow: 0.0,
        width: Dimension::Auto,
        height: Dimension::Auto,
        max_width: None,
        gap: 0,
        padding: Spacing {
            top: 0,
            right: 0,
            bottom: 0,
            left: 0,
        },
        align_items: Align::Stretch,
        justify_content: Justify::Start,
        border: None,
        fg: Tone::Default,
        bg: SurfaceTone::Transparent,
        bold: false,
        overflow: Overflow::Visible,
        id: None,
    }
}

pub fn col() -> Style {
    style(FlexDirection::Column)
}

pub fn row() -> Style {
    style(FlexDirection::Row)
}

pub fn pad(h: u16, v: u16) -> Spacing {
    Spacing {
        top: v,
        right: h,
        bottom: v,
        left: h,
    }
}

pub fn rounded_border(tone: Tone) -> BoxBorder {
    BoxBorder {
        style: BorderStyle::Rounded,
        tone,
        title: None,
        shadow: false,
    }
}

pub fn text(surface: &Surface, content: &str, fg: Tone) -> Node {
    let mut s = col();
    s.fg = fg;
    surface.create_text(content, TextWrap::Wrap, TextAlign::Left, &s)
}

pub fn text_trunc(surface: &Surface, content: &str, fg: Tone) -> Node {
    let mut s = col();
    s.fg = fg;
    surface.create_text(content, TextWrap::Truncate, TextAlign::Left, &s)
}

pub fn span(text: &str, fg: Tone, bold: bool) -> TextSpan {
    TextSpan {
        text: text.to_string(),
        fg,
        bg: SurfaceTone::Transparent,
        bold,
        italic: false,
        dim: false,
        underline: false,
    }
}

pub fn span_bold(text: &str, fg: Tone) -> TextSpan {
    span(text, fg, true)
}

pub fn modal_list_frame(
    surface: &Surface,
    title_text: &str,
    list_id: &str,
    empty_text: &str,
) -> (Node, Node, Node, Node) {
    let bg = SurfaceTone::Elevated;
    let mut root_s = col();
    root_s.bg = bg;
    root_s.flex_grow = 1.0;
    let root = surface.create_box(&root_s);

    let mut hdr_s = row();
    hdr_s.bg = bg;
    hdr_s.justify_content = Justify::SpaceBetween;
    hdr_s.padding = pad(1, 0);
    let header = surface.create_box(&hdr_s);

    let mut tl_s = col();
    tl_s.fg = Tone::Accent;
    tl_s.bold = true;
    let title_left = surface.create_text(title_text, TextWrap::Truncate, TextAlign::Left, &tl_s);

    let title_right = text(surface, "", Tone::Muted);
    header.append_child(&title_left);
    header.append_child(&title_right);

    let mut list_s = col();
    list_s.bg = bg;
    list_s.flex_grow = 1.0;
    list_s.padding = pad(1, 0);
    list_s.id = Some(list_id.into());
    let list = surface.create_list(&[], None, Some(empty_text), &list_s);

    root.append_child(&header);
    root.append_child(&list);
    (root, title_left, title_right, list)
}

pub async fn rpc_json<Req: Serialize, Resp: DeserializeOwned>(req: &Req) -> Result<Resp, String> {
    let payload = serde_json::to_vec(req).map_err(|e| e.to_string())?;
    let channel = crate::http_server::peer_rpc_channel(&payload)?;
    let out = bus::request(
        channel.to_string(),
        payload,
        RequestOptions {
            node: RequestNode::Local,
            allow_draining: false,
            target: None,
            timeout_ms: None,
            trace_id: None,
        },
    )
    .await?;
    serde_json::from_slice(&out).map_err(|e| e.to_string())
}

pub async fn open_peer_stream() -> Result<StreamReader<Result<Vec<u8>, String>>, String> {
    bus::request_stream(
        PEER_STREAM.to_string(),
        Vec::new(),
        RequestOptions {
            node: RequestNode::Local,
            allow_draining: false,
            target: None,
            timeout_ms: None,
            trace_id: None,
        },
    )
    .await
}

pub async fn subscribe_state_changed()
-> Result<StreamReader<crate::ride::kernel::bus::Delivery>, String> {
    bus::subscribe(STATE_CHANGED_CHANNEL.to_string()).await
}

pub async fn state_get_active_agent() -> Option<String> {
    let payload = serde_json::to_vec(&json!({ "op": "get", "key": TOPIC_ACTIVE_AGENT })).ok()?;
    let bytes = bus::request(
        STATE_READ_CHANNEL.to_string(),
        payload,
        RequestOptions {
            node: RequestNode::Local,
            allow_draining: false,
            target: None,
            timeout_ms: None,
            trace_id: None,
        },
    )
    .await
    .ok()?;
    serde_json::from_slice::<Option<String>>(&bytes)
        .ok()
        .flatten()
        .filter(|s| !s.is_empty())
}

pub async fn state_set_active_agent(id: Option<&str>) {
    let val = match id {
        Some(id) => Value::String(id.to_string()),
        None => Value::Null,
    };
    let Ok(payload) = serde_json::to_vec(&json!({ "value": val })) else {
        return;
    };
    let _ = bus::request(
        STATE_WRITE_ACTIVE_AGENT_CHANNEL.to_string(),
        payload,
        RequestOptions {
            node: RequestNode::Local,
            allow_draining: false,
            target: None,
            timeout_ms: None,
            trace_id: None,
        },
    )
    .await;
}

pub fn parse_state_changed_active_agent(payload: &[u8]) -> Option<Option<String>> {
    let val: Value = serde_json::from_slice(payload).ok()?;
    let touched = val
        .get("changed_keys")
        .and_then(Value::as_array)
        .is_some_and(|keys| keys.iter().any(|k| k.as_str() == Some(TOPIC_ACTIVE_AGENT)));
    if !touched {
        return None;
    }
    let raw = val.get("state")?.get(TOPIC_ACTIVE_AGENT)?;
    Some(raw.as_str().filter(|s| !s.is_empty()).map(str::to_string))
}

pub enum SurfaceWake {
    Event(crate::ride::ratatui::types::UiEvent),
    PeerStream(String),
    StateChanged(Vec<u8>),
    PendingModel,
    Closed,
}

#[derive(Default)]
struct MuxState {
    queue: VecDeque<SurfaceWake>,
    waker: Option<Waker>,
}

impl MuxState {
    fn push(&mut self, item: SurfaceWake) {
        self.queue.push_back(item);
        if let Some(w) = self.waker.take() {
            w.wake();
        }
    }
}

/// Cancel-safe fan-in receiver for a TUI surface's DOM events and kernel bus streams.
pub struct SurfaceMux {
    state: Rc<RefCell<MuxState>>,
}

impl SurfaceMux {
    pub async fn open(surface: &Surface, peer_stream: bool, state_changed: bool) -> Self {
        let state = Rc::new(RefCell::new(MuxState::default()));
        {
            let mut events = surface.events().await;
            let weak = Rc::downgrade(&state);
            spawn_local(async move {
                while let Some(ev) = events.next().await {
                    let Some(rc) = weak.upgrade() else { return };
                    rc.borrow_mut().push(SurfaceWake::Event(ev));
                }
                if let Some(rc) = weak.upgrade() {
                    rc.borrow_mut().push(SurfaceWake::Closed);
                }
            });
        }
        if peer_stream {
            let weak = Rc::downgrade(&state);
            spawn_local(async move {
                loop {
                    if weak.upgrade().is_none() {
                        break;
                    }
                    if let Ok(mut rx) = open_peer_stream().await {
                        while let Some(chunk) = rx.next().await {
                            let Some(rc) = weak.upgrade() else { return };
                            if let Ok(bytes) = chunk
                                && let Ok(text) = String::from_utf8(bytes)
                            {
                                rc.borrow_mut().push(SurfaceWake::PeerStream(text));
                            }
                        }
                    }
                    if weak.upgrade().is_none() {
                        break;
                    }
                    crate::wasi::clocks::monotonic_clock::wait_for(500_000_000).await;
                }
            });
        }
        if state_changed && let Ok(mut rx) = subscribe_state_changed().await {
            let weak = Rc::downgrade(&state);
            spawn_local(async move {
                while let Some(delivery) = rx.next().await {
                    let Some(rc) = weak.upgrade() else { break };
                    rc.borrow_mut()
                        .push(SurfaceWake::StateChanged(delivery.payload()));
                }
            });
        }
        Self { state }
    }

    pub async fn next(&self, pending_ver: Option<u64>) -> SurfaceWake {
        std::future::poll_fn(|cx| {
            let mut st = self.state.borrow_mut();
            if let Some(item) = st.queue.pop_front() {
                return Poll::Ready(item);
            }
            if let Some(ver) = pending_ver
                && crate::pending_model::poll_changed(ver, cx.waker())
            {
                return Poll::Ready(SurfaceWake::PendingModel);
            }
            st.waker = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }
}
