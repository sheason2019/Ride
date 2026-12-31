//! Central sandbox storage (`/module/config.json`, `/module/presets.json`),
//! active directive state, and fan-out broadcast to `avatar/stream` listeners.

use std::collections::VecDeque;
use std::fs;
use std::path::Path;
use std::sync::{LazyLock, Mutex};

use tokio::sync::mpsc;

use crate::model::{
    AvatarSettings, AvatarSnapshot, AvatarStreamEvent, ParametricPresetSpec, PerformanceDirective,
    sanitize_directive, sanitize_preset,
};

const CONFIG_PATH: &str = "/module/config.json";
const PRESETS_PATH: &str = "/module/presets.json";
const MAX_HISTORY: usize = 40;

struct StoreState {
    loaded: bool,
    seq: u64,
    settings: AvatarSettings,
    active_directive: PerformanceDirective,
    custom_presets: Vec<ParametricPresetSpec>,
    recent_directives: VecDeque<PerformanceDirective>,
    listeners: Vec<mpsc::UnboundedSender<AvatarStreamEvent>>,
}

impl StoreState {
    fn new() -> Self {
        Self {
            loaded: false,
            seq: 1,
            settings: AvatarSettings::default(),
            active_directive: PerformanceDirective::default(),
            custom_presets: Vec::new(),
            recent_directives: VecDeque::new(),
            listeners: Vec::new(),
        }
    }

    fn ensure_loaded(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        if let Ok(raw) = fs::read_to_string(CONFIG_PATH)
            && let Ok(parsed) = serde_json::from_str::<AvatarSettings>(&raw)
        {
            self.settings = parsed;
        }
        if let Ok(raw) = fs::read_to_string(PRESETS_PATH)
            && let Ok(parsed) = serde_json::from_str::<Vec<ParametricPresetSpec>>(&raw)
        {
            self.custom_presets = parsed
                .into_iter()
                .filter_map(|spec| sanitize_preset(spec).ok())
                .collect();
        }
    }

    fn next_ts(&mut self) -> u64 {
        self.seq = self.seq.saturating_add(1);
        self.seq
    }

    fn snapshot(&self) -> AvatarSnapshot {
        AvatarSnapshot {
            settings: self.settings.clone(),
            active_directive: self.active_directive.clone(),
            custom_presets: self.custom_presets.clone(),
            recent_directives: self.recent_directives.iter().cloned().collect(),
        }
    }

    fn broadcast(&mut self, event: AvatarStreamEvent) {
        self.listeners.retain(|tx| tx.send(event.clone()).is_ok());
    }
}

static STORE: LazyLock<Mutex<StoreState>> = LazyLock::new(|| Mutex::new(StoreState::new()));

fn persist_json<T: serde::Serialize>(path: &str, value: &T) {
    let p = Path::new(path);
    if let Some(parent) = p.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(value) {
        let _ = fs::write(p, bytes);
    }
}

pub fn init_store() {
    let mut state = STORE.lock().unwrap_or_else(|e| e.into_inner());
    state.ensure_loaded();
}

pub fn snapshot() -> AvatarSnapshot {
    let mut state = STORE.lock().unwrap_or_else(|e| e.into_inner());
    state.ensure_loaded();
    state.snapshot()
}

pub fn subscribe() -> (AvatarSnapshot, mpsc::UnboundedReceiver<AvatarStreamEvent>) {
    let mut state = STORE.lock().unwrap_or_else(|e| e.into_inner());
    state.ensure_loaded();
    let snap = state.snapshot();
    let (tx, rx) = mpsc::unbounded_channel();
    state.listeners.push(tx);
    (snap, rx)
}

pub fn dispatch_directive(raw: PerformanceDirective) -> PerformanceDirective {
    let mut state = STORE.lock().unwrap_or_else(|e| e.into_inner());
    state.ensure_loaded();
    let ts = state.next_ts();
    let clean = sanitize_directive(raw, ts);
    state.active_directive = clean.clone();
    state.recent_directives.push_front(clean.clone());
    while state.recent_directives.len() > MAX_HISTORY {
        state.recent_directives.pop_back();
    }
    state.broadcast(AvatarStreamEvent::Directive {
        directive: clean.clone(),
    });
    clean
}

pub fn dispatch_interrupt(reason: String) -> u64 {
    let mut state = STORE.lock().unwrap_or_else(|e| e.into_inner());
    state.ensure_loaded();
    let ts = state.next_ts();
    let listen = sanitize_directive(
        PerformanceDirective {
            emotion: state.active_directive.emotion,
            gesture: "listen".to_string(),
            gaze: crate::model::AvatarGaze::User,
            intensity: 0.45,
            amplitude: Some(0.65),
            tempo: Some(1.1),
            fade_ms: Some(120),
            hold_ms: None,
            body_mask: Some(crate::model::BodyMask::Upper),
            stance: None,
            hand_pose: None,
            facial_cue: None,
            sequence: None,
            interrupt: true,
            source: "barge_in".to_string(),
            ts,
        },
        ts,
    );
    state.active_directive = listen;
    state.broadcast(AvatarStreamEvent::Interrupt { reason, ts });
    ts
}

pub fn save_settings(settings: AvatarSettings) -> AvatarSettings {
    let mut state = STORE.lock().unwrap_or_else(|e| e.into_inner());
    state.ensure_loaded();
    state.settings = settings.clone();
    persist_json(CONFIG_PATH, &state.settings);
    state.broadcast(AvatarStreamEvent::SettingsChanged {
        settings: settings.clone(),
    });
    settings
}

pub fn upsert_preset(raw: ParametricPresetSpec) -> Result<ParametricPresetSpec, String> {
    let clean = sanitize_preset(raw)?;
    let mut state = STORE.lock().unwrap_or_else(|e| e.into_inner());
    state.ensure_loaded();
    if let Some(slot) = state
        .custom_presets
        .iter_mut()
        .find(|item| item.id == clean.id)
    {
        *slot = clean.clone();
    } else {
        state.custom_presets.push(clean.clone());
    }
    persist_json(PRESETS_PATH, &state.custom_presets);
    let list = state.custom_presets.clone();
    state.broadcast(AvatarStreamEvent::PresetsChanged {
        custom_presets: list,
    });
    Ok(clean)
}

pub fn delete_preset(id: &str) -> bool {
    let mut state = STORE.lock().unwrap_or_else(|e| e.into_inner());
    state.ensure_loaded();
    let before = state.custom_presets.len();
    state.custom_presets.retain(|item| item.id != id);
    let removed = state.custom_presets.len() != before;
    if removed {
        persist_json(PRESETS_PATH, &state.custom_presets);
        let list = state.custom_presets.clone();
        state.broadcast(AvatarStreamEvent::PresetsChanged {
            custom_presets: list,
        });
    }
    removed
}
