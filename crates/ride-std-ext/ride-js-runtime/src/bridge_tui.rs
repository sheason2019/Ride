//! QuickJS bindings for `ride:ratatui/{types,dom,host}@0.1.2`.
//! Every entry point checks `handles::has_ratatui()` first so unknown-import
//! trap stubs are never triggered on Central, GUI, or Android nodes.

use rquickjs::prelude::{Async, Func};
use rquickjs::{Ctx, Result as JsResult};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::handles::{JsonReply, err_json, has_ratatui, ok_json, with_slab};
use crate::ride::ratatui::host as ratatui_host;
use crate::ride::ratatui::types::{
    Align, BorderStyle, BoxBorder, CollapsibleProps, CommandSpec, Dimension, FlexDirection,
    HostAction, InputProps, Justify, ListItem, LogLevel, ModalProps, Overflow, Presentation,
    RoutePlacement, RouteSpec, Spacing, Style, SurfaceTone, TextAlign, TextSpan, TextWrap, Tone,
    UiEvent,
};

const NO_RATATUI: &str = "ride:ratatui@0.1.2 is not available on this node";

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct JsStyle {
    direction: Option<String>,
    flex_grow: f32,
    width: Option<Value>,
    height: Option<Value>,
    max_width: Option<u16>,
    gap: u16,
    padding: Option<JsSpacing>,
    align_items: Option<String>,
    justify_content: Option<String>,
    border: Option<JsBorder>,
    fg: Option<String>,
    bg: Option<String>,
    bold: bool,
    overflow: Option<String>,
    id: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct JsSpacing {
    top: u16,
    right: u16,
    bottom: u16,
    left: u16,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct JsBorder {
    style: Option<String>,
    tone: Option<String>,
    title: Option<String>,
    shadow: bool,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct JsRouteSpec {
    path: String,
    label: String,
    placement: Option<String>,
    presentation: Option<String>,
    order: i32,
    is_default: bool,
    hide_chrome: bool,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct JsCommandSpec {
    id: String,
    label: String,
    route_path: String,
    presentation: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct JsInputProps {
    value: String,
    placeholder: String,
    multiline: bool,
    max_lines: u16,
    submit_on_enter: bool,
    password: bool,
    intercept_keys: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct JsListItem {
    id: String,
    label: String,
    subtitle: Option<String>,
    badge: Option<String>,
    badge_tone: Option<String>,
    disabled: bool,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct JsCollapsibleProps {
    header: String,
    summary: Option<String>,
    badge: Option<String>,
    badge_tone: Option<String>,
    collapsed: bool,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct JsModalProps {
    title: String,
    subtitle: Option<String>,
    width_pct: u16,
    height_pct: u16,
    dismissible: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct JsTextSpan {
    text: String,
    fg: Option<String>,
    bg: Option<String>,
    bold: bool,
    italic: bool,
    dim: bool,
    underline: bool,
}

fn parse_log_level(s: &str) -> LogLevel {
    match s {
        "debug" => LogLevel::Debug,
        "warn" => LogLevel::Warn,
        "error" => LogLevel::Error,
        _ => LogLevel::Info,
    }
}

fn parse_tone(s: Option<&str>) -> Tone {
    match s.unwrap_or("default") {
        "muted" => Tone::Muted,
        "secondary" => Tone::Secondary,
        "accent" => Tone::Accent,
        "success" => Tone::Success,
        "warning" => Tone::Warning,
        "error" => Tone::Error,
        "user" => Tone::User,
        "assistant" => Tone::Assistant,
        "inverse" => Tone::Inverse,
        _ => Tone::Default,
    }
}

fn parse_surface_tone(s: Option<&str>) -> SurfaceTone {
    match s.unwrap_or("transparent") {
        "canvas" => SurfaceTone::Canvas,
        "elevated" => SurfaceTone::Elevated,
        "header" => SurfaceTone::Header,
        "row_focus" | "row-focus" => SurfaceTone::RowFocus,
        "input" => SurfaceTone::Input,
        "chip" => SurfaceTone::Chip,
        "cta" => SurfaceTone::Cta,
        "code" => SurfaceTone::Code,
        "modal" => SurfaceTone::Modal,
        _ => SurfaceTone::Transparent,
    }
}

fn parse_dimension(v: Option<&Value>) -> Dimension {
    match v {
        Some(Value::Number(n)) => n
            .as_u64()
            .and_then(|u| u16::try_from(u).ok())
            .map_or(Dimension::Auto, Dimension::Cells),
        Some(Value::Object(m)) => {
            if let Some(c) = m.get("cells").and_then(Value::as_u64) {
                Dimension::Cells(c.min(u16::MAX as u64) as u16)
            } else if let Some(p) = m.get("percent").and_then(Value::as_f64) {
                Dimension::Percent(p as f32)
            } else {
                Dimension::Auto
            }
        }
        _ => Dimension::Auto,
    }
}

fn to_style(raw: &str) -> Style {
    let j: JsStyle = serde_json::from_str(raw).unwrap_or_default();
    let pad = j.padding.unwrap_or_default();
    Style {
        direction: match j.direction.as_deref() {
            Some("row") => FlexDirection::Row,
            _ => FlexDirection::Column,
        },
        flex_grow: j.flex_grow,
        width: parse_dimension(j.width.as_ref()),
        height: parse_dimension(j.height.as_ref()),
        max_width: j.max_width,
        gap: j.gap,
        padding: Spacing {
            top: pad.top,
            right: pad.right,
            bottom: pad.bottom,
            left: pad.left,
        },
        align_items: match j.align_items.as_deref() {
            Some("center") => Align::Center,
            Some("end") => Align::End,
            Some("stretch") => Align::Stretch,
            _ => Align::Start,
        },
        justify_content: match j.justify_content.as_deref() {
            Some("center") => Justify::Center,
            Some("end") => Justify::End,
            Some("space_between") | Some("space-between") => Justify::SpaceBetween,
            Some("space_around") | Some("space-around") => Justify::SpaceAround,
            _ => Justify::Start,
        },
        border: j.border.map(|b| BoxBorder {
            style: match b.style.as_deref() {
                Some("plain") => BorderStyle::Plain,
                Some("rounded") => BorderStyle::Rounded,
                Some("double") => BorderStyle::Double,
                Some("thick") => BorderStyle::Thick,
                _ => BorderStyle::None,
            },
            tone: parse_tone(b.tone.as_deref()),
            title: b.title,
            shadow: b.shadow,
        }),
        fg: parse_tone(j.fg.as_deref()),
        bg: parse_surface_tone(j.bg.as_deref()),
        bold: j.bold,
        overflow: match j.overflow.as_deref() {
            Some("hidden") => Overflow::Hidden,
            _ => Overflow::Visible,
        },
        id: j.id,
    }
}

fn parse_wrap(s: Option<&str>) -> TextWrap {
    match s.unwrap_or("wrap") {
        "no_wrap" | "no-wrap" => TextWrap::NoWrap,
        "truncate" => TextWrap::Truncate,
        _ => TextWrap::Wrap,
    }
}

fn parse_align(s: Option<&str>) -> TextAlign {
    match s.unwrap_or("left") {
        "center" => TextAlign::Center,
        "right" => TextAlign::Right,
        _ => TextAlign::Left,
    }
}

fn to_input_props(v: &Value) -> InputProps {
    let j: JsInputProps = serde_json::from_value(v.clone()).unwrap_or_default();
    InputProps {
        value: j.value,
        placeholder: j.placeholder,
        multiline: j.multiline,
        max_lines: j.max_lines,
        submit_on_enter: j.submit_on_enter,
        password: j.password,
        intercept_keys: j.intercept_keys,
    }
}

fn to_list_items(v: Option<&Value>) -> Vec<ListItem> {
    let Some(arr) = v.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| serde_json::from_value::<JsListItem>(item.clone()).ok())
        .map(|i| ListItem {
            id: i.id,
            label: i.label,
            subtitle: i.subtitle,
            badge: i.badge,
            badge_tone: parse_tone(i.badge_tone.as_deref()),
            disabled: i.disabled,
        })
        .collect()
}

fn to_spans(v: Option<&Value>) -> Vec<TextSpan> {
    let Some(arr) = v.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| serde_json::from_value::<JsTextSpan>(item.clone()).ok())
        .map(|s| TextSpan {
            text: s.text,
            fg: parse_tone(s.fg.as_deref()),
            bg: parse_surface_tone(s.bg.as_deref()),
            bold: s.bold,
            italic: s.italic,
            dim: s.dim,
            underline: s.underline,
        })
        .collect()
}

fn to_collapsible(v: &Value) -> CollapsibleProps {
    let j: JsCollapsibleProps = serde_json::from_value(v.clone()).unwrap_or_default();
    CollapsibleProps {
        header: j.header,
        summary: j.summary,
        badge: j.badge,
        badge_tone: parse_tone(j.badge_tone.as_deref()),
        collapsed: j.collapsed,
    }
}

fn to_modal(v: &Value) -> ModalProps {
    let j: JsModalProps = serde_json::from_value(v.clone()).unwrap_or_default();
    ModalProps {
        title: j.title,
        subtitle: j.subtitle,
        width_pct: j.width_pct,
        height_pct: j.height_pct,
        dismissible: j.dismissible,
    }
}

fn ui_event_to_json(ev: UiEvent) -> Value {
    match ev {
        UiEvent::Mount(m) => json!({
            "type": "mount",
            "routePath": m.route_path,
            "paramsJson": m.params_json,
            "mode": format!("{:?}", m.mode).to_lowercase(),
            "width": m.size.width,
            "height": m.size.height,
        }),
        UiEvent::Activate(p) => json!({ "type": "activate", "paramsJson": p }),
        UiEvent::Deactivate => json!({ "type": "deactivate" }),
        UiEvent::Resize(s) => json!({ "type": "resize", "width": s.width, "height": s.height }),
        UiEvent::Key(k) => json!({ "type": "key", "code": k.code, "modifiers": k.modifiers }),
        UiEvent::Paste(text) => json!({ "type": "paste", "text": text }),
        UiEvent::Mouse(m) => json!({
            "type": "mouse", "kind": m.kind, "button": m.button,
            "x": m.x, "y": m.y, "modifiers": m.modifiers, "target": m.target,
        }),
        UiEvent::Change((id, value)) => json!({ "type": "change", "id": id, "value": value }),
        UiEvent::Submit((id, value)) => json!({ "type": "submit", "id": id, "value": value }),
        UiEvent::Select((id, index)) => json!({ "type": "select", "id": id, "index": index }),
        UiEvent::ActivateItem((id, index)) => {
            json!({ "type": "activate_item", "id": id, "index": index })
        }
        UiEvent::Toggle((id, on)) => json!({ "type": "toggle", "id": id, "on": on }),
    }
}

pub fn install(ctx: &Ctx<'_>) -> JsResult<()> {
    let g = ctx.globals();
    g.set(
        "__ride_tui_log",
        Func::from(|level: String, msg: String| {
            crate::handles::append_runtime_log(&level, &msg);
            if has_ratatui() {
                ratatui_host::log(parse_log_level(&level), &msg);
            } else {
                eprintln!("[js:{level}] {msg}");
            }
        }),
    )?;
    g.set(
        "__ride_tui_register_command",
        Func::from(|spec_json: String| -> JsonReply {
            if !has_ratatui() {
                return err_json(NO_RATATUI);
            }
            let j: JsCommandSpec = match serde_json::from_str(&spec_json) {
                Ok(v) => v,
                Err(e) => return err_json(format!("invalid command spec: {e}")),
            };
            let spec = CommandSpec {
                id: j.id,
                label: j.label,
                route_path: j.route_path,
                presentation: if j.presentation.as_deref() == Some("modal") {
                    Presentation::Modal
                } else {
                    Presentation::Page
                },
            };
            match ratatui_host::register_command(&spec) {
                Ok(()) => ok_json(Value::Null),
                Err(e) => err_json(e),
            }
        }),
    )?;
    g.set(
        "__ride_tui_register_route",
        Func::from(Async(|spec_json: String| async move {
            if !has_ratatui() {
                return err_json(NO_RATATUI);
            }
            let j: JsRouteSpec = match serde_json::from_str(&spec_json) {
                Ok(v) => v,
                Err(e) => return err_json(format!("invalid route spec: {e}")),
            };
            let spec = RouteSpec {
                path: j.path,
                label: j.label,
                placement: if j.placement.as_deref() == Some("hidden") {
                    RoutePlacement::Hidden
                } else {
                    RoutePlacement::TopBar
                },
                presentation: if j.presentation.as_deref() == Some("modal") {
                    Presentation::Modal
                } else {
                    Presentation::Page
                },
                order: j.order,
                is_default: j.is_default,
                hide_chrome: j.hide_chrome,
            };
            match ratatui_host::register_route(spec).await {
                Ok(stream) => {
                    let id = with_slab(|s| {
                        let id = s.alloc();
                        s.tui_route_streams.insert(id, stream);
                        id
                    });
                    ok_json(json!(id))
                }
                Err(e) => err_json(e),
            }
        })),
    )?;
    g.set(
        "__ride_tui_next_surface",
        Func::from(Async(|stream_id: u64| async move {
            let Some(mut stream) = with_slab(|s| s.tui_route_streams.remove(&stream_id)) else {
                return 0u64;
            };
            let Some(surface) = stream.next().await else {
                return 0u64;
            };
            with_slab(|s| {
                s.tui_route_streams.insert(stream_id, stream);
                let sid = s.alloc();
                s.tui_surfaces.insert(sid, surface);
                sid
            })
        })),
    )?;
    g.set(
        "__ride_tui_clipboard_write",
        Func::from(|text: String| -> JsonReply {
            if !has_ratatui() {
                return err_json(NO_RATATUI);
            }
            match ratatui_host::clipboard_write(&text) {
                Ok(()) => ok_json(Value::Null),
                Err(e) => err_json(e),
            }
        }),
    )?;
    g.set(
        "__ride_tui_clipboard_read_text",
        Func::from(|| -> JsonReply {
            if !has_ratatui() {
                return err_json(NO_RATATUI);
            }
            match ratatui_host::clipboard_read_text() {
                Ok(opt) => ok_json(json!(opt)),
                Err(e) => err_json(e),
            }
        }),
    )?;
    install_surface_and_node_calls(ctx)?;
    install_surface_op_calls(ctx)?;
    install_node_calls(ctx)?;
    Ok(())
}

fn install_surface_and_node_calls(ctx: &Ctx<'_>) -> JsResult<()> {
    let g = ctx.globals();
    g.set(
        "__ride_tui_create_node",
        Func::from(
            |surface_id: u64, kind: String, props_json: String, style_json: String| -> JsonReply {
                if !has_ratatui() {
                    return err_json(NO_RATATUI);
                }
                let props: Value = serde_json::from_str(&props_json).unwrap_or(Value::Null);
                let style = to_style(&style_json);
                with_slab(|s| {
                    let Some(surf) = s.tui_surfaces.get(&surface_id) else {
                        return err_json("tui surface closed");
                    };
                    let node = match kind.as_str() {
                        "box" => surf.create_box(&style),
                        "text" => surf.create_text(
                            props
                                .get("content")
                                .and_then(Value::as_str)
                                .unwrap_or_default(),
                            parse_wrap(props.get("wrap").and_then(Value::as_str)),
                            parse_align(props.get("align").and_then(Value::as_str)),
                            &style,
                        ),
                        "rich_text" => surf.create_rich_text(
                            &to_spans(props.get("spans")),
                            parse_wrap(props.get("wrap").and_then(Value::as_str)),
                            parse_align(props.get("align").and_then(Value::as_str)),
                            &style,
                        ),
                        "markdown" => surf.create_markdown(
                            props
                                .get("content")
                                .and_then(Value::as_str)
                                .unwrap_or_default(),
                            props
                                .get("streaming")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                            props
                                .get("dimmed")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                            &style,
                        ),
                        "input" => surf.create_input(&to_input_props(&props), &style),
                        "list" => surf.create_list(
                            &to_list_items(props.get("items")),
                            props
                                .get("selected")
                                .and_then(Value::as_u64)
                                .map(|u| u as u32),
                            props.get("emptyText").and_then(Value::as_str),
                            &style,
                        ),
                        "collapsible" => surf.create_collapsible(&to_collapsible(&props), &style),
                        "modal" => surf.create_modal(&to_modal(&props), &style),
                        "spinner" => surf.create_spinner(
                            props.get("label").and_then(Value::as_str),
                            parse_tone(props.get("tone").and_then(Value::as_str)),
                            &style,
                        ),
                        "divider" => surf.create_divider(
                            props.get("label").and_then(Value::as_str),
                            props
                                .get("vertical")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                            &style,
                        ),
                        other => return err_json(format!("unknown tui node kind `{other}`")),
                    };
                    let id = s.alloc();
                    s.tui_nodes.insert(id, node);
                    ok_json(json!(id))
                })
            },
        ),
    )?;
    Ok(())
}

fn install_surface_op_calls(ctx: &Ctx<'_>) -> JsResult<()> {
    let g = ctx.globals();
    g.set(
        "__ride_tui_surface_op",
        Func::from(
            |surface_id: u64, op: String, args_json: String| -> JsonReply {
                let args: Value = serde_json::from_str(&args_json).unwrap_or(Value::Null);
                with_slab(|s| {
                    let Some(surf) = s.tui_surfaces.get(&surface_id) else {
                        return err_json("tui surface closed");
                    };
                    match op.as_str() {
                        "set_root" => {
                            let nid = args.get("nodeId").and_then(Value::as_u64).unwrap_or(0);
                            let Some(node) = s.tui_nodes.get(&nid) else {
                                return err_json("node not found");
                            };
                            surf.set_root(node);
                        }
                        "clear_root" => surf.clear_root(),
                        "focus" => {
                            let nid = args.get("nodeId").and_then(Value::as_u64).unwrap_or(0);
                            if let Some(node) = s.tui_nodes.get(&nid) {
                                surf.focus(node);
                            }
                        }
                        "blur" => surf.blur(),
                        "commit" => surf.commit(),
                        "ack" => {
                            surf.ack(args.get("handled").and_then(Value::as_bool).unwrap_or(true))
                        }
                        "navigate" => {
                            let path = args.get("routePath").and_then(Value::as_str).unwrap_or("/");
                            let params = args.get("paramsJson").and_then(Value::as_str);
                            if let Err(e) = surf.navigate(path, params) {
                                return err_json(e);
                            }
                        }
                        "open_modal" => {
                            let path = args.get("routePath").and_then(Value::as_str).unwrap_or("/");
                            let params = args.get("paramsJson").and_then(Value::as_str);
                            if let Err(e) = surf.open_modal(path, params) {
                                return err_json(e);
                            }
                        }
                        "close_modal" => {
                            if let Err(e) = surf.close_modal() {
                                return err_json(e);
                            }
                        }
                        "go_back" => {
                            if let Err(e) = surf.go_back() {
                                return err_json(e);
                            }
                        }
                        "toast" => surf.toast(
                            parse_log_level(
                                args.get("level").and_then(Value::as_str).unwrap_or("info"),
                            ),
                            args.get("msg").and_then(Value::as_str).unwrap_or_default(),
                        ),
                        "request_host_action" => {
                            let act = if args.get("action").and_then(Value::as_str) == Some("quit")
                            {
                                HostAction::Quit
                            } else {
                                HostAction::OpenManager
                            };
                            if let Err(e) = surf.request_host_action(act) {
                                return err_json(e);
                            }
                        }
                        other => return err_json(format!("unknown surface op `{other}`")),
                    }
                    ok_json(Value::Null)
                })
            },
        ),
    )?;
    g.set(
        "__ride_tui_surface_events",
        Func::from(Async(|surface_id: u64| async move {
            let Some(surf) = with_slab(|s| s.tui_surfaces.remove(&surface_id)) else {
                return err_json("tui surface closed");
            };
            let stream = surf.events().await;
            let ev_id = with_slab(|s| {
                s.tui_surfaces.insert(surface_id, surf);
                let id = s.alloc();
                s.tui_event_streams.insert(id, stream);
                id
            });
            ok_json(json!(ev_id))
        })),
    )?;
    g.set(
        "__ride_tui_next_event",
        Func::from(Async(|ev_id: u64| async move {
            let Some(mut stream) = with_slab(|s| s.tui_event_streams.remove(&ev_id)) else {
                return String::new();
            };
            let Some(ev) = stream.next().await else {
                return String::new();
            };
            with_slab(|s| s.tui_event_streams.insert(ev_id, stream));
            ui_event_to_json(ev).to_string()
        })),
    )?;
    Ok(())
}

fn install_node_calls(ctx: &Ctx<'_>) -> JsResult<()> {
    let g = ctx.globals();
    g.set(
        "__ride_tui_node_op",
        Func::from(|node_id: u64, op: String, args_json: String| -> JsonReply {
            let args: Value = serde_json::from_str(&args_json).unwrap_or(Value::Null);
            with_slab(|s| {
                let Some(node) = s.tui_nodes.get(&node_id) else {
                    return err_json("tui node closed");
                };
                match op.as_str() {
                    "set_style" => node.set_style(&to_style(&args_json)),
                    "set_text" => node.set_text(
                        args.get("content")
                            .and_then(Value::as_str)
                            .unwrap_or_default(),
                        parse_wrap(args.get("wrap").and_then(Value::as_str)),
                        parse_align(args.get("align").and_then(Value::as_str)),
                    ),
                    "set_markdown" => node.set_markdown(
                        args.get("content")
                            .and_then(Value::as_str)
                            .unwrap_or_default(),
                        args.get("streaming")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        args.get("dimmed").and_then(Value::as_bool).unwrap_or(false),
                    ),
                    "append_markdown" => node.append_markdown(
                        args.get("delta")
                            .and_then(Value::as_str)
                            .unwrap_or_default(),
                    ),
                    "set_input" => node.set_input(&to_input_props(&args)),
                    "set_input_value" => node.set_input_value(
                        args.get("value")
                            .and_then(Value::as_str)
                            .unwrap_or_default(),
                    ),
                    "get_input_value" => return ok_json(json!(node.get_input_value())),
                    "set_list" => node.set_list(
                        &to_list_items(args.get("items")),
                        args.get("selected")
                            .and_then(Value::as_u64)
                            .map(|u| u as u32),
                        args.get("emptyText").and_then(Value::as_str),
                    ),
                    "set_scroll_offset" => node.set_scroll_offset(
                        args.get("x").and_then(Value::as_i64).unwrap_or(0) as i32,
                        args.get("y").and_then(Value::as_i64).unwrap_or(0) as i32,
                    ),
                    "set_spinner" => node.set_spinner(
                        args.get("label").and_then(Value::as_str),
                        parse_tone(args.get("tone").and_then(Value::as_str)),
                    ),
                    "set_divider" => node.set_divider(
                        args.get("label").and_then(Value::as_str),
                        args.get("vertical")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    ),
                    "append_child" => {
                        let cid = args.get("childId").and_then(Value::as_u64).unwrap_or(0);
                        if let Some(child) = s.tui_nodes.get(&cid) {
                            node.append_child(child);
                        }
                    }
                    "insert_before" => {
                        let cid = args.get("childId").and_then(Value::as_u64).unwrap_or(0);
                        let rid = args.get("refId").and_then(Value::as_u64).unwrap_or(0);
                        if let (Some(child), Some(reference)) =
                            (s.tui_nodes.get(&cid), s.tui_nodes.get(&rid))
                        {
                            node.insert_before(child, reference);
                        }
                    }
                    "remove_child" => {
                        let cid = args.get("childId").and_then(Value::as_u64).unwrap_or(0);
                        if let Some(child) = s.tui_nodes.get(&cid) {
                            node.remove_child(child);
                        }
                    }
                    "clear_children" => node.clear_children(),
                    other => return err_json(format!("unknown node op `{other}`")),
                }
                ok_json(Value::Null)
            })
        }),
    )?;
    Ok(())
}
