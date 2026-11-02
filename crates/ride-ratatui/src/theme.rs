use ratatui::style::Color;

pub const BG: Color = Color::Reset;

pub const BORDER_FG: Color = Color::Rgb(70, 70, 78);

/// Composer rules sit between the border grey and the text white.
pub const COMPOSER_FG: Color = Color::Rgb(150, 150, 158);

pub const TEXT_FG: Color = Color::Rgb(254, 254, 254);

pub const MUTED_FG: Color = Color::Rgb(120, 120, 128);

pub const THINKING_FG: Color = Color::Rgb(128, 128, 128);

pub const ERROR_FG: Color = Color::Rgb(200, 100, 100);

pub const RIDE_ORANGE: Color = Color::Rgb(0xf9, 0x73, 0x16);

pub const RIDE_ORANGE_DIM: Color = Color::Rgb(0xfb, 0x92, 0x3c);

pub const LINK_FG: Color = Color::Rgb(88, 156, 214);

pub const CODE_FG: Color = Color::Rgb(120, 200, 120);

pub const CODE_BLOCK_FG: Color = Color::Rgb(205, 205, 215);

pub const CODE_BLOCK_BG: Color = Color::Rgb(18, 18, 18);

pub const USER_FG: Color = Color::Rgb(220, 220, 225);
pub const USER_BG: Color = Color::Rgb(52, 53, 65);

pub const TOOL_RUNNING_BG: Color = Color::Rgb(40, 40, 50);
pub const TOOL_OK_BG: Color = Color::Rgb(43, 62, 43);
pub const TOOL_ERR_BG: Color = Color::Rgb(64, 38, 38);

pub const TOOL_HEAD_FG: Color = TEXT_FG;

pub const TOOL_FG: Color = MUTED_FG;

pub const TOOL_STDERR_FG: Color = Color::Rgb(220, 140, 110);

pub const TOOL_WARN_FG: Color = RIDE_ORANGE;

pub const SLASH_ACCENT: Color = RIDE_ORANGE;

pub const SLASH_MUTED: Color = THINKING_FG;

pub const SLASH_HL_BG: Color = RIDE_ORANGE;

pub const SLASH_HL_PRIMARY_FG: Color = Color::Rgb(0, 0, 0);

#[derive(Clone, Copy)]
pub struct MarkdownTheme {
    pub text_fg: Color,
    pub heading_fg: Color,
    pub inline_code_fg: Color,
    pub inline_code_bg: Color,
    pub code_block_fg: Color,
    pub code_block_bg: Color,
    pub link_fg: Color,
    pub quote_fg: Color,
    pub border: Color,
}

pub const MD_NORMAL: MarkdownTheme = MarkdownTheme {
    text_fg: TEXT_FG,
    heading_fg: RIDE_ORANGE,
    inline_code_fg: CODE_FG,
    inline_code_bg: Color::Reset,
    code_block_fg: CODE_BLOCK_FG,
    code_block_bg: CODE_BLOCK_BG,
    link_fg: LINK_FG,
    quote_fg: THINKING_FG,
    border: BORDER_FG,
};

pub const MD_THINKING: MarkdownTheme = MarkdownTheme {
    text_fg: Color::Rgb(145, 145, 155),
    heading_fg: Color::Rgb(165, 115, 65),
    inline_code_fg: Color::Rgb(88, 145, 88),
    inline_code_bg: Color::Reset,
    code_block_fg: Color::Rgb(165, 165, 178),
    code_block_bg: Color::Rgb(12, 12, 12),
    link_fg: Color::Rgb(68, 115, 158),
    quote_fg: Color::Rgb(100, 100, 108),
    border: Color::Rgb(60, 60, 66),
};
