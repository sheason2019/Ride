//! Ride Agent extension hooks (`instruction`, `tool-catalog`, `tool-execute`)
//! allowing any Ride Agent to direct the 3D Avatar or author parameterized gesture presets.

use std::collections::BTreeMap;

use schemars::{JsonSchema, schema_for};
use serde::Deserialize;
use serde_json::json;

use crate::contract::{
    InstructionRequest, InstructionResponse, InstructionSection, ToolCatalogRequest,
    ToolCatalogResponse, ToolDisplayMeta, ToolDisplayStyle, ToolExecuteRequest,
    ToolExecuteResponse, ToolSpec,
};
use crate::model::{
    AvatarEmotion, AvatarGaze, AvatarStance, BodyMask, FacialCue, HandPose, ParametricPresetSpec,
    PerformanceDirective, SequenceStep,
};
use crate::store;

const DIRECTOR_INSTRUCTION: &str = "When the user interacts with the 3D Avatar extension, act as a semantic performance director via `avatar_perform` (emotion, gesture, stance, handPose, facialCue, gaze, intensity, amplitude, tempo, bodyMask, and optional multi-step `sequence` combos up to 6 beats). You may also design new reusable parameterized 18-bone humanoid presets (with optional defaultStance/defaultHandPose/defaultFacialCue) using `avatar_upsert_preset`. Strictly never output raw full-body skeletal quaternions.";

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct PerformToolArgs {
    #[serde(default)]
    emotion: AvatarEmotion,
    #[serde(default = "default_gesture")]
    gesture: String,
    #[serde(default)]
    gaze: AvatarGaze,
    #[serde(default = "default_intensity")]
    intensity: f32,
    #[serde(default)]
    amplitude: Option<f32>,
    #[serde(default)]
    tempo: Option<f32>,
    #[serde(default)]
    fade_ms: Option<u32>,
    #[serde(default)]
    hold_ms: Option<u32>,
    #[serde(default)]
    body_mask: Option<BodyMask>,
    #[serde(default)]
    stance: Option<AvatarStance>,
    #[serde(default)]
    hand_pose: Option<HandPose>,
    #[serde(default)]
    facial_cue: Option<FacialCue>,
    #[serde(default)]
    sequence: Option<Vec<SequenceStep>>,
    #[serde(default)]
    interrupt: bool,
}

fn default_gesture() -> String {
    "none".to_string()
}

fn default_intensity() -> f32 {
    0.65
}

#[derive(Debug, Deserialize, JsonSchema)]
struct EmptyArgs {}

fn schema_of<T: JsonSchema>() -> String {
    serde_json::to_string(&schema_for!(T)).unwrap_or_else(|_| "{}".into())
}

fn make_spec<T: JsonSchema>(
    name: &str,
    description: &str,
    icon: &str,
    label_en: &str,
    label_zh: &str,
    summary_key: Option<&str>,
) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        description: description.into(),
        input_schema_json: schema_of::<T>(),
        display: Some(ToolDisplayMeta {
            icon: Some(icon.into()),
            label: Some(label_en.into()),
            label_i18n: Some(BTreeMap::from([("zh".into(), label_zh.into())])),
            running_label: Some(label_en.into()),
            running_label_i18n: Some(BTreeMap::from([("zh".into(), label_zh.into())])),
            style: ToolDisplayStyle::Prose,
            tail_preview: false,
            summary_key: summary_key.map(str::to_string),
            location_key: None,
        }),
    }
}

pub fn handle_instruction(payload: &[u8]) -> Result<Vec<u8>, String> {
    let req: InstructionRequest =
        serde_json::from_slice(payload).unwrap_or(InstructionRequest { group: None });
    if req.group.is_some() {
        return serde_json::to_vec(&InstructionResponse { sections: vec![] })
            .map_err(|e| e.to_string());
    }
    let resp = InstructionResponse {
        sections: vec![InstructionSection {
            id: "ride-std-ext-avatar.director".into(),
            priority: 65,
            content: DIRECTOR_INSTRUCTION.into(),
        }],
    };
    serde_json::to_vec(&resp).map_err(|e| e.to_string())
}

pub fn handle_tool_catalog(payload: &[u8]) -> Result<Vec<u8>, String> {
    let req: ToolCatalogRequest =
        serde_json::from_slice(payload).unwrap_or(ToolCatalogRequest { group: None });
    if req.group.is_some() {
        return serde_json::to_vec(&ToolCatalogResponse { specs: vec![] })
            .map_err(|e| e.to_string());
    }
    let specs = vec![
        make_spec::<PerformToolArgs>(
            "avatar_perform",
            "Emit a semantic 3D Avatar performance directive (emotion, gesture, stance, handPose, facialCue, gaze, intensity, amplitude, tempo, bodyMask, fadeMs, or multi-step sequence combo) to the live VRM stage.",
            "sparkles",
            "Direct 3D Avatar",
            "驱动 3D 数字人表演",
            Some("gesture"),
        ),
        make_spec::<ParametricPresetSpec>(
            "avatar_upsert_preset",
            "Create or update a reusable parameterized 18-bone humanoid gesture preset (including hips, shoulder, upper/lower arms, hands, and grounded leg bends) with optional stance/handPose/facialCue defaults, automatically clamped to safe anatomical limits.",
            "sliders",
            "Design Avatar Motion Preset",
            "设计数字人参数化动作",
            Some("id"),
        ),
        make_spec::<EmptyArgs>(
            "avatar_state",
            "Inspect the active 3D Avatar performance directive, custom parameterized presets, and safety settings.",
            "eye",
            "Inspect 3D Avatar State",
            "查看 3D 数字人状态",
            None,
        ),
    ];
    serde_json::to_vec(&ToolCatalogResponse { specs }).map_err(|e| e.to_string())
}

fn ok_tool_reply(value: serde_json::Value) -> Result<Vec<u8>, String> {
    let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".into());
    let content_json = serde_json::to_string(&json!([{ "Text": text }])).unwrap_or_default();
    serde_json::to_vec(&ToolExecuteResponse {
        content_json,
        is_error: false,
    })
    .map_err(|e| e.to_string())
}

fn err_tool_reply(msg: &str) -> Result<Vec<u8>, String> {
    let content_json = serde_json::to_string(&json!([{ "Text": msg }])).unwrap_or_default();
    serde_json::to_vec(&ToolExecuteResponse {
        content_json,
        is_error: true,
    })
    .map_err(|e| e.to_string())
}

pub fn handle_tool_execute(payload: &[u8]) -> Result<Vec<u8>, String> {
    let req: ToolExecuteRequest =
        serde_json::from_slice(payload).map_err(|e| format!("invalid tool request: {e}"))?;
    match req.tool_name.as_str() {
        "avatar_perform" => {
            let args: PerformToolArgs = match serde_json::from_str(&req.arguments_json) {
                Ok(parsed) => parsed,
                Err(err) => return err_tool_reply(&format!("invalid avatar_perform args: {err}")),
            };
            let applied = store::dispatch_directive(PerformanceDirective {
                emotion: args.emotion,
                gesture: args.gesture,
                gaze: args.gaze,
                intensity: args.intensity,
                amplitude: args.amplitude,
                tempo: args.tempo,
                fade_ms: args.fade_ms,
                hold_ms: args.hold_ms,
                body_mask: args.body_mask,
                stance: args.stance,
                hand_pose: args.hand_pose,
                facial_cue: args.facial_cue,
                sequence: args.sequence,
                interrupt: args.interrupt,
                source: "ride-agent".to_string(),
                ts: 0,
            });
            ok_tool_reply(json!({ "ok": true, "applied": applied }))
        }
        "avatar_upsert_preset" => {
            let spec: ParametricPresetSpec = match serde_json::from_str(&req.arguments_json) {
                Ok(parsed) => parsed,
                Err(err) => {
                    return err_tool_reply(&format!("invalid avatar_upsert_preset args: {err}"));
                }
            };
            match store::upsert_preset(spec) {
                Ok(saved) => ok_tool_reply(json!({ "ok": true, "preset": saved })),
                Err(err) => err_tool_reply(&err),
            }
        }
        "avatar_state" => ok_tool_reply(json!({ "ok": true, "state": store::snapshot() })),
        other => err_tool_reply(&format!("unknown avatar tool `{other}`")),
    }
}
