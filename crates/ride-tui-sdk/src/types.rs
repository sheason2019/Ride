//! Protocol data types and lossless Ratatui color/modifier encoding for `ride:tui-view@0.1.0`.

use ratatui::style::Color;
use serde::{Deserialize, Serialize};

pub const MOD_SHIFT: u8 = 1 << 0;
pub const MOD_CTRL: u8 = 1 << 1;
pub const MOD_ALT: u8 = 1 << 2;
pub const MOD_SUPER: u8 = 1 << 3;

const COLOR_RESET: u32 = 0x0000_0000;
const COLOR_INDEXED_TAG: u32 = 0x0100_0000;
const COLOR_ANSI_TAG: u32 = 0x0200_0000;
const COLOR_RGB_TAG: u32 = 0xFF00_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Size {
    pub width: u16,
    pub height: u16,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteMode {
    #[default]
    Page,
    Modal,
    SplitPane,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemePalette {
    pub bg: u32,
    pub fg: u32,
    pub muted: u32,
    pub accent: u32,
    pub error: u32,
    pub warning: u32,
    pub success: u32,
    pub user_fg: u32,
    pub assistant_fg: u32,
    pub border: u32,
    pub surface_elevated: u32,
}

impl Default for ThemePalette {
    fn default() -> Self {
        Self {
            bg: encode_color(Color::Reset),
            fg: encode_color(Color::Rgb(254, 254, 254)),
            muted: encode_color(Color::Rgb(120, 120, 128)),
            accent: encode_color(Color::Rgb(0xf9, 0x73, 0x16)),
            error: encode_color(Color::Rgb(200, 100, 100)),
            warning: encode_color(Color::Rgb(0xf9, 0x73, 0x16)),
            success: encode_color(Color::Rgb(120, 200, 120)),
            user_fg: encode_color(Color::Rgb(0xf9, 0x73, 0x16)),
            assistant_fg: encode_color(Color::Rgb(254, 254, 254)),
            border: encode_color(Color::Rgb(70, 70, 78)),
            surface_elevated: encode_color(Color::Rgb(18, 18, 18)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyEvent {
    pub code: String,
    pub modifiers: u8,
}

impl KeyEvent {
    pub fn has_shift(&self) -> bool {
        self.modifiers & MOD_SHIFT != 0
    }

    pub fn has_ctrl(&self) -> bool {
        self.modifiers & MOD_CTRL != 0
    }

    pub fn has_alt(&self) -> bool {
        self.modifiers & MOD_ALT != 0
    }

    pub fn has_super(&self) -> bool {
        self.modifiers & MOD_SUPER != 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MouseEvent {
    pub kind: String,
    pub button: String,
    pub x: u16,
    pub y: u16,
    pub modifiers: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TuiEvent {
    Mount {
        route_path: String,
        params_json: Option<String>,
        mode: RouteMode,
        size: Size,
        theme: ThemePalette,
    },
    Activate(Option<String>),
    Deactivate,
    ThemeChanged(ThemePalette),
    Resize(Size),
    Key(KeyEvent),
    Paste(String),
    Mouse(MouseEvent),
    StreamData {
        sub_id: u64,
        payload_json: String,
    },
    TopicChanged {
        topic: String,
        payload_json: String,
    },
    Tick(u64),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CellUpdate {
    pub x: u16,
    pub y: u16,
    pub symbol: String,
    pub fg: u32,
    pub bg: u32,
    pub modifiers: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FramePatch {
    pub width: u16,
    pub height: u16,
    pub full_redraw: bool,
    pub cursor: Option<(u16, u16)>,
    pub capturing_text_input: bool,
    pub cells: Vec<CellUpdate>,
}

/// Encodes any [`Color`] into a compact `u32` tag for WIT `cell-update` transport.
pub const fn encode_color(color: Color) -> u32 {
    match color {
        Color::Reset => COLOR_RESET,
        Color::Rgb(r, g, b) => COLOR_RGB_TAG | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32),
        Color::Indexed(idx) => COLOR_INDEXED_TAG | (idx as u32),
        Color::Black => COLOR_ANSI_TAG,
        Color::Red => COLOR_ANSI_TAG | 1,
        Color::Green => COLOR_ANSI_TAG | 2,
        Color::Yellow => COLOR_ANSI_TAG | 3,
        Color::Blue => COLOR_ANSI_TAG | 4,
        Color::Magenta => COLOR_ANSI_TAG | 5,
        Color::Cyan => COLOR_ANSI_TAG | 6,
        Color::Gray => COLOR_ANSI_TAG | 7,
        Color::DarkGray => COLOR_ANSI_TAG | 8,
        Color::LightRed => COLOR_ANSI_TAG | 9,
        Color::LightGreen => COLOR_ANSI_TAG | 10,
        Color::LightYellow => COLOR_ANSI_TAG | 11,
        Color::LightBlue => COLOR_ANSI_TAG | 12,
        Color::LightMagenta => COLOR_ANSI_TAG | 13,
        Color::LightCyan => COLOR_ANSI_TAG | 14,
        Color::White => COLOR_ANSI_TAG | 15,
    }
}

/// Decodes a `u32` wire color tag produced by [`encode_color`] back into a [`Color`].
pub const fn decode_color(encoded: u32) -> Color {
    let tag = encoded & 0xFF00_0000;
    match tag {
        COLOR_RGB_TAG => Color::Rgb(
            ((encoded >> 16) & 0xFF) as u8,
            ((encoded >> 8) & 0xFF) as u8,
            (encoded & 0xFF) as u8,
        ),
        COLOR_INDEXED_TAG => Color::Indexed((encoded & 0xFF) as u8),
        COLOR_ANSI_TAG => match encoded & 0xFF {
            0 => Color::Black,
            1 => Color::Red,
            2 => Color::Green,
            3 => Color::Yellow,
            4 => Color::Blue,
            5 => Color::Magenta,
            6 => Color::Cyan,
            7 => Color::Gray,
            8 => Color::DarkGray,
            9 => Color::LightRed,
            10 => Color::LightGreen,
            11 => Color::LightYellow,
            12 => Color::LightBlue,
            13 => Color::LightMagenta,
            14 => Color::LightCyan,
            15 => Color::White,
            _ => Color::Reset,
        },
        _ => Color::Reset,
    }
}
