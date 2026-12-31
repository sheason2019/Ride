//! Domain types, anatomical safety bounds, and directive/preset sanitizers.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const DEFAULT_MINICPM_WS_URL: &str = "ws://127.0.0.1:19095/backend";
pub const DEFAULT_MINICPM_MODEL: &str = "openbmb/MiniCPM-o-5_5";

/// Humanoid bones allowed in Agent-authored parametric presets.
/// Covers pelvis/hips weight-shifts, collarbone coupling, full upper body,
/// and grounded upper/lower leg bends (arbitrary root flips/toes excluded).
pub const ALLOWED_PRESET_BONES: &[&str] = &[
    "hips",
    "spine",
    "chest",
    "upperChest",
    "neck",
    "head",
    "leftShoulder",
    "leftUpperArm",
    "leftLowerArm",
    "leftHand",
    "rightShoulder",
    "rightUpperArm",
    "rightLowerArm",
    "rightHand",
    "leftUpperLeg",
    "leftLowerLeg",
    "rightUpperLeg",
    "rightLowerLeg",
];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AvatarEmotion {
    #[default]
    Neutral,
    Enthusiastic,
    Thinking,
    Gentle,
    Surprised,
    Playful,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AvatarGaze {
    #[default]
    User,
    Downward,
    Side,
    Upward,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BodyMask {
    #[default]
    Upper,
    Head,
    Arms,
    Full,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AvatarStance {
    #[default]
    Natural,
    PlayfulTilt,
    ConfidentHip,
    ShyInward,
    AttentiveLean,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HandPose {
    #[default]
    Relaxed,
    Open,
    Peace,
    Point,
    Fist,
    Present,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FacialCue {
    #[default]
    None,
    WinkLeft,
    WinkRight,
    Smug,
    Sparkle,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SequenceStep {
    pub gesture: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emotion: Option<AvatarEmotion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stance: Option<AvatarStance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand_pose: Option<HandPose>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facial_cue: Option<FacialCue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gaze: Option<AvatarGaze>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amplitude: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_ms: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PerformanceDirective {
    #[serde(default)]
    pub emotion: AvatarEmotion,
    #[serde(default = "default_gesture")]
    pub gesture: String,
    #[serde(default)]
    pub gaze: AvatarGaze,
    #[serde(default = "default_intensity")]
    pub intensity: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amplitude: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_mask: Option<BodyMask>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stance: Option<AvatarStance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand_pose: Option<HandPose>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facial_cue: Option<FacialCue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<Vec<SequenceStep>>,
    #[serde(default)]
    pub interrupt: bool,
    #[serde(default = "default_source")]
    pub source: String,
    #[serde(default)]
    pub ts: u64,
}

fn default_gesture() -> String {
    "none".to_string()
}

fn default_intensity() -> f32 {
    0.6
}

fn default_source() -> String {
    "manual".to_string()
}

impl Default for PerformanceDirective {
    fn default() -> Self {
        Self {
            emotion: AvatarEmotion::Neutral,
            gesture: default_gesture(),
            gaze: AvatarGaze::User,
            intensity: default_intensity(),
            amplitude: None,
            tempo: None,
            fade_ms: None,
            hold_ms: None,
            body_mask: None,
            stance: None,
            hand_pose: None,
            facial_cue: None,
            sequence: None,
            interrupt: false,
            source: default_source(),
            ts: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BoneKeyframe {
    /// Normalized time in `[0.0, 1.0]`.
    pub t: f32,
    /// Delta rotation around X axis (pitch) in degrees relative to natural standing pose.
    #[serde(default)]
    pub rx: f32,
    /// Delta rotation around Y axis (yaw) in degrees relative to natural standing pose.
    #[serde(default)]
    pub ry: f32,
    /// Delta rotation around Z axis (roll) in degrees relative to natural standing pose.
    #[serde(default)]
    pub rz: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ParametricPresetSpec {
    /// Stable snake_case identifier used in `PerformanceDirective.gesture`.
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_duration_sec")]
    pub duration_sec: f32,
    #[serde(default)]
    pub loop_clip: bool,
    #[serde(default)]
    pub body_mask: BodyMask,
    #[serde(default = "default_amplitude")]
    pub default_amplitude: f32,
    #[serde(default = "default_tempo")]
    pub default_tempo: f32,
    #[serde(default = "default_fade_ms")]
    pub default_fade_ms: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_stance: Option<AvatarStance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_hand_pose: Option<HandPose>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_facial_cue: Option<FacialCue>,
    /// Map of whitelisted humanoid bone name -> ordered relative Euler keyframes.
    pub tracks: BTreeMap<String, Vec<BoneKeyframe>>,
}

fn default_duration_sec() -> f32 {
    1.2
}

fn default_amplitude() -> f32 {
    1.0
}

fn default_tempo() -> f32 {
    1.0
}

fn default_fade_ms() -> u32 {
    240
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AvatarSettings {
    #[serde(default = "default_ws_url")]
    pub ws_url: String,
    #[serde(default = "default_model")]
    pub model_name: String,
    #[serde(default = "default_avatar_model_id")]
    pub active_model_id: String,
    #[serde(default = "default_true")]
    pub audio_micro_motion: bool,
    #[serde(default = "default_true")]
    pub lip_sync: bool,
    #[serde(default = "default_true")]
    pub safety_clamp: bool,
    #[serde(default = "default_true")]
    pub auto_barge_in: bool,
}

fn default_ws_url() -> String {
    DEFAULT_MINICPM_WS_URL.to_string()
}

fn default_model() -> String {
    DEFAULT_MINICPM_MODEL.to_string()
}

fn default_avatar_model_id() -> String {
    "builtin-mannequin".to_string()
}

fn default_true() -> bool {
    true
}

impl Default for AvatarSettings {
    fn default() -> Self {
        Self {
            ws_url: default_ws_url(),
            model_name: default_model(),
            active_model_id: default_avatar_model_id(),
            audio_micro_motion: true,
            lip_sync: true,
            safety_clamp: true,
            auto_barge_in: true,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AvatarSnapshot {
    pub settings: AvatarSettings,
    pub active_directive: PerformanceDirective,
    pub custom_presets: Vec<ParametricPresetSpec>,
    pub recent_directives: Vec<PerformanceDirective>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AvatarStreamEvent {
    Snapshot {
        snapshot: AvatarSnapshot,
    },
    Directive {
        directive: PerformanceDirective,
    },
    Interrupt {
        reason: String,
        ts: u64,
    },
    PresetsChanged {
        custom_presets: Vec<ParametricPresetSpec>,
    },
    SettingsChanged {
        settings: AvatarSettings,
    },
}

fn finite_or(val: f32, fallback: f32) -> f32 {
    if val.is_finite() { val } else { fallback }
}

pub fn sanitize_slug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(48));
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if (ch == '_' || ch == '-' || ch == ' ') && !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
        if out.len() >= 48 {
            break;
        }
    }
    let trimmed = out.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "none".to_string()
    } else {
        trimmed
    }
}

/// Enforces parameter ranges so upstream models cannot drive unsafe speeds or amplitudes.
pub fn sanitize_directive(mut d: PerformanceDirective, seq_ts: u64) -> PerformanceDirective {
    d.gesture = sanitize_slug(&d.gesture);
    d.intensity = finite_or(d.intensity, 0.6).clamp(0.0, 1.0);
    d.amplitude = d.amplitude.map(|v| finite_or(v, 1.0).clamp(0.0, 1.5));
    d.tempo = d.tempo.map(|v| finite_or(v, 1.0).clamp(0.5, 2.0));
    d.fade_ms = d.fade_ms.map(|v| v.clamp(80, 1200));
    d.hold_ms = d.hold_ms.map(|v| v.clamp(0, 8000));
    d.sequence = d.sequence.map(|steps| {
        steps
            .into_iter()
            .take(6)
            .map(|mut step| {
                step.gesture = sanitize_slug(&step.gesture);
                step.duration_ms = step.duration_ms.map(|v| v.clamp(200, 6000));
                step.amplitude = step.amplitude.map(|v| finite_or(v, 1.0).clamp(0.0, 1.5));
                step.tempo = step.tempo.map(|v| finite_or(v, 1.0).clamp(0.5, 2.0));
                step.fade_ms = step.fade_ms.map(|v| v.clamp(80, 1200));
                step
            })
            .collect()
    });
    if d.source.trim().is_empty() {
        d.source = default_source();
    }
    if d.ts == 0 {
        d.ts = seq_ts;
    }
    d
}

fn bone_angle_bounds(bone: &str) -> ((f32, f32), (f32, f32), (f32, f32)) {
    match bone {
        "hips" => ((-18.0, 18.0), (-28.0, 28.0), (-16.0, 16.0)),
        "spine" | "chest" | "upperChest" => ((-20.0, 20.0), (-25.0, 25.0), (-16.0, 16.0)),
        "neck" => ((-18.0, 18.0), (-28.0, 28.0), (-15.0, 15.0)),
        "head" => ((-28.0, 28.0), (-48.0, 48.0), (-24.0, 24.0)),
        "leftShoulder" => ((-15.0, 15.0), (-20.0, 20.0), (-12.0, 28.0)),
        "rightShoulder" => ((-15.0, 15.0), (-20.0, 20.0), (-28.0, 12.0)),
        "leftUpperArm" | "rightUpperArm" => ((-85.0, 95.0), (-70.0, 70.0), (-85.0, 85.0)),
        "leftLowerArm" | "rightLowerArm" => ((-20.0, 125.0), (-65.0, 65.0), (-50.0, 50.0)),
        "leftHand" | "rightHand" => ((-55.0, 55.0), (-40.0, 40.0), (-45.0, 45.0)),
        "leftUpperLeg" | "rightUpperLeg" => ((-28.0, 25.0), (-20.0, 20.0), (-18.0, 18.0)),
        "leftLowerLeg" | "rightLowerLeg" => ((-45.0, 5.0), (-10.0, 10.0), (-8.0, 8.0)),
        _ => ((-15.0, 15.0), (-15.0, 15.0), (-15.0, 15.0)),
    }
}

/// Validates and anatomically clamps an Agent-authored parameterized gesture preset.
pub fn sanitize_preset(spec: ParametricPresetSpec) -> Result<ParametricPresetSpec, String> {
    let id = sanitize_slug(&spec.id);
    if id == "none" || id == "idle" {
        return Err(format!("preset id `{id}` is reserved"));
    }
    let label = spec.label.trim().to_string();
    let label = if label.is_empty() { id.clone() } else { label };
    let mut tracks = BTreeMap::new();
    for (bone, frames) in spec.tracks {
        if !ALLOWED_PRESET_BONES.contains(&bone.as_str()) {
            continue;
        }
        let ((rx_min, rx_max), (ry_min, ry_max), (rz_min, rz_max)) = bone_angle_bounds(&bone);
        let mut clean: Vec<BoneKeyframe> = frames
            .into_iter()
            .take(16)
            .map(|kf| BoneKeyframe {
                t: finite_or(kf.t, 0.0).clamp(0.0, 1.0),
                rx: finite_or(kf.rx, 0.0).clamp(rx_min, rx_max),
                ry: finite_or(kf.ry, 0.0).clamp(ry_min, ry_max),
                rz: finite_or(kf.rz, 0.0).clamp(rz_min, rz_max),
            })
            .collect();
        clean.sort_by(|a, b| a.t.total_cmp(&b.t));
        if clean.len() >= 2 {
            tracks.insert(bone, clean);
        }
    }
    if tracks.is_empty() {
        return Err(
            "preset must include at least one allowed humanoid bone track with >= 2 keyframes"
                .to_string(),
        );
    }
    Ok(ParametricPresetSpec {
        id,
        label,
        description: spec.description.trim().to_string(),
        duration_sec: finite_or(spec.duration_sec, 1.2).clamp(0.25, 6.0),
        loop_clip: spec.loop_clip,
        body_mask: spec.body_mask,
        default_amplitude: finite_or(spec.default_amplitude, 1.0).clamp(0.1, 1.5),
        default_tempo: finite_or(spec.default_tempo, 1.0).clamp(0.5, 2.0),
        default_fade_ms: spec.default_fade_ms.clamp(80, 1200),
        default_stance: spec.default_stance,
        default_hand_pose: spec.default_hand_pose,
        default_facial_cue: spec.default_facial_cue,
        tracks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directive_sanitizer_clamps_extreme_values_and_sequence() {
        let steps = (0..8)
            .map(|idx| SequenceStep {
                gesture: format!(" Step {idx}! "),
                duration_ms: Some(if idx == 0 { 50 } else { 99_999 }),
                emotion: Some(AvatarEmotion::Playful),
                stance: Some(AvatarStance::PlayfulTilt),
                hand_pose: Some(HandPose::Peace),
                facial_cue: Some(FacialCue::WinkRight),
                gaze: Some(AvatarGaze::User),
                amplitude: Some(3.0),
                tempo: Some(0.1),
                fade_ms: Some(10),
            })
            .collect();
        let d = sanitize_directive(
            PerformanceDirective {
                emotion: AvatarEmotion::Enthusiastic,
                gesture: "  Explain Right Hand! ".into(),
                gaze: AvatarGaze::User,
                intensity: 9.5,
                amplitude: Some(4.2),
                tempo: Some(0.1),
                fade_ms: Some(10),
                hold_ms: Some(99_999),
                body_mask: Some(BodyMask::Arms),
                stance: Some(AvatarStance::ConfidentHip),
                hand_pose: Some(HandPose::Point),
                facial_cue: Some(FacialCue::Smug),
                sequence: Some(steps),
                interrupt: false,
                source: "".into(),
                ts: 0,
            },
            42,
        );
        assert_eq!(d.gesture, "explain_right_hand");
        assert_eq!(d.intensity, 1.0);
        assert_eq!(d.amplitude, Some(1.5));
        assert_eq!(d.tempo, Some(0.5));
        assert_eq!(d.fade_ms, Some(80));
        assert_eq!(d.hold_ms, Some(8000));
        assert_eq!(d.source, "manual");
        assert_eq!(d.ts, 42);
        let seq = d.sequence.expect("sequence preserved");
        assert_eq!(seq.len(), 6);
        assert_eq!(seq[0].gesture, "step_0");
        assert_eq!(seq[0].duration_ms, Some(200));
        assert_eq!(seq[1].duration_ms, Some(6000));
        assert_eq!(seq[0].amplitude, Some(1.5));
        assert_eq!(seq[0].tempo, Some(0.5));
        assert_eq!(seq[0].fade_ms, Some(80));
    }

    #[test]
    fn preset_sanitizer_allows_18_bones_drops_unknown_and_clamps() {
        let mut tracks = BTreeMap::new();
        tracks.insert(
            "leftToes".into(),
            vec![
                BoneKeyframe {
                    t: 0.0,
                    rx: 0.0,
                    ry: 0.0,
                    rz: 0.0,
                },
                BoneKeyframe {
                    t: 1.0,
                    rx: 90.0,
                    ry: 0.0,
                    rz: 0.0,
                },
            ],
        );
        tracks.insert(
            "leftUpperLeg".into(),
            vec![
                BoneKeyframe {
                    t: 0.0,
                    rx: 0.0,
                    ry: 0.0,
                    rz: 0.0,
                },
                BoneKeyframe {
                    t: 1.0,
                    rx: -90.0,
                    ry: 0.0,
                    rz: 0.0,
                },
            ],
        );
        tracks.insert(
            "head".into(),
            vec![
                BoneKeyframe {
                    t: 1.0,
                    rx: 120.0,
                    ry: -90.0,
                    rz: 45.0,
                },
                BoneKeyframe {
                    t: 0.0,
                    rx: 0.0,
                    ry: 0.0,
                    rz: 0.0,
                },
            ],
        );
        let cleaned = sanitize_preset(ParametricPresetSpec {
            id: "Custom Bow".into(),
            label: "Gentle Bow".into(),
            description: "Polite acknowledgment".into(),
            duration_sec: 0.05,
            loop_clip: false,
            body_mask: BodyMask::Full,
            default_amplitude: 3.0,
            default_tempo: 0.2,
            default_fade_ms: 5,
            default_stance: Some(AvatarStance::PlayfulTilt),
            default_hand_pose: Some(HandPose::Peace),
            default_facial_cue: Some(FacialCue::WinkLeft),
            tracks,
        })
        .expect("valid preset");
        assert_eq!(cleaned.id, "custom_bow");
        assert!(!cleaned.tracks.contains_key("leftToes"));
        assert_eq!(cleaned.tracks["leftUpperLeg"][1].rx, -28.0);
        let head = &cleaned.tracks["head"];
        assert_eq!(head[0].t, 0.0);
        assert_eq!(head[1].rx, 28.0);
        assert_eq!(head[1].ry, -48.0);
        assert_eq!(head[1].rz, 24.0);
        assert_eq!(cleaned.duration_sec, 0.25);
        assert_eq!(cleaned.default_amplitude, 1.5);
        assert_eq!(cleaned.default_tempo, 0.5);
        assert_eq!(cleaned.default_fade_ms, 80);
        assert_eq!(cleaned.default_stance, Some(AvatarStance::PlayfulTilt));
        assert_eq!(cleaned.default_hand_pose, Some(HandPose::Peace));
        assert_eq!(cleaned.default_facial_cue, Some(FacialCue::WinkLeft));
    }
}
