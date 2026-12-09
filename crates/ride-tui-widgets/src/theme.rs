use ratatui::style::Color;
use ride_tui_sdk::types::{ThemePalette, decode_color};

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

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct MarkdownTheme {
    pub bg: Color,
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
    bg: BG,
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
    bg: BG,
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

/// Adaptive Stained Glass widget theme constructible from `ThemePalette`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WidgetTheme {
    pub bg: Color,
    pub fg: Color,
    pub fg_secondary: Color,
    pub muted: Color,
    pub accent: Color,
    pub error: Color,
    pub warning: Color,
    pub success: Color,
    pub user_fg: Color,
    pub assistant_fg: Color,
    pub border: Color,
    pub surface_elevated: Color,
    pub card_header_bg: Color,
    pub row_focus_bg: Color,
    pub input_bg: Color,
    pub chip_bg: Color,
    pub cta_bg: Color,
    pub cta_fg: Color,
    pub code_bg: Color,
    pub code_fg: Color,
    pub link_fg: Color,
    pub tool_running_bg: Color,
    pub tool_ok_bg: Color,
    pub tool_err_bg: Color,
    pub is_light: bool,
}

impl WidgetTheme {
    pub const DARK_DEFAULT: Self = Self {
        bg: Color::Reset,
        fg: Color::Rgb(232, 236, 244),
        fg_secondary: Color::Rgb(176, 184, 198),
        muted: Color::Rgb(144, 153, 170),
        accent: Color::Rgb(218, 165, 96),
        error: Color::Rgb(224, 114, 114),
        warning: Color::Rgb(224, 176, 86),
        success: Color::Rgb(106, 196, 144),
        user_fg: Color::Rgb(218, 165, 96),
        assistant_fg: Color::Rgb(232, 236, 244),
        border: Color::Rgb(42, 48, 62),
        surface_elevated: Color::Rgb(22, 25, 32),
        card_header_bg: Color::Rgb(26, 31, 43),
        row_focus_bg: Color::Rgb(59, 53, 49),
        input_bg: Color::Rgb(18, 20, 26),
        chip_bg: Color::Rgb(34, 40, 55),
        cta_bg: Color::Rgb(196, 138, 68),
        cta_fg: Color::Rgb(18, 20, 26),
        code_bg: Color::Rgb(18, 20, 26),
        code_fg: Color::Rgb(205, 212, 224),
        link_fg: LINK_FG,
        tool_running_bg: TOOL_RUNNING_BG,
        tool_ok_bg: TOOL_OK_BG,
        tool_err_bg: TOOL_ERR_BG,
        is_light: false,
    };

    pub const LIGHT_DEFAULT: Self = Self {
        bg: Color::Reset,
        fg: Color::Rgb(24, 27, 34),
        fg_secondary: Color::Rgb(74, 82, 96),
        muted: Color::Rgb(102, 110, 126),
        accent: Color::Rgb(176, 86, 20),
        error: Color::Rgb(204, 44, 44),
        warning: Color::Rgb(196, 112, 14),
        success: Color::Rgb(22, 148, 72),
        user_fg: Color::Rgb(176, 86, 20),
        assistant_fg: Color::Rgb(24, 27, 34),
        border: Color::Rgb(216, 224, 236),
        surface_elevated: Color::Rgb(251, 252, 254),
        card_header_bg: Color::Rgb(236, 240, 247),
        row_focus_bg: Color::Rgb(246, 235, 220),
        input_bg: Color::Rgb(234, 239, 247),
        chip_bg: Color::Rgb(226, 233, 244),
        cta_bg: Color::Rgb(176, 86, 20),
        cta_fg: Color::Rgb(255, 255, 255),
        code_bg: Color::Rgb(234, 239, 247),
        code_fg: Color::Rgb(36, 41, 47),
        link_fg: Color::Rgb(34, 102, 184),
        tool_running_bg: Color::Rgb(232, 237, 246),
        tool_ok_bg: Color::Rgb(224, 240, 228),
        tool_err_bg: Color::Rgb(246, 226, 226),
        is_light: true,
    };

    pub fn from_palette(p: &ThemePalette) -> Self {
        let (link_fg, tool_running_bg, tool_ok_bg, tool_err_bg) = if p.is_light {
            (
                Self::LIGHT_DEFAULT.link_fg,
                Self::LIGHT_DEFAULT.tool_running_bg,
                Self::LIGHT_DEFAULT.tool_ok_bg,
                Self::LIGHT_DEFAULT.tool_err_bg,
            )
        } else {
            (LINK_FG, TOOL_RUNNING_BG, TOOL_OK_BG, TOOL_ERR_BG)
        };
        Self {
            bg: decode_color(p.bg),
            fg: decode_color(p.fg),
            fg_secondary: decode_color(p.fg_secondary),
            muted: decode_color(p.muted),
            accent: decode_color(p.accent),
            error: decode_color(p.error),
            warning: decode_color(p.warning),
            success: decode_color(p.success),
            user_fg: decode_color(p.user_fg),
            assistant_fg: decode_color(p.assistant_fg),
            border: decode_color(p.border),
            surface_elevated: decode_color(p.surface_elevated),
            card_header_bg: decode_color(p.card_header_bg),
            row_focus_bg: decode_color(p.row_focus_bg),
            input_bg: decode_color(p.input_bg),
            chip_bg: decode_color(p.chip_bg),
            cta_bg: decode_color(p.cta_bg),
            cta_fg: decode_color(p.cta_fg),
            code_bg: decode_color(p.code_bg),
            code_fg: decode_color(p.code_fg),
            link_fg,
            tool_running_bg,
            tool_ok_bg,
            tool_err_bg,
            is_light: p.is_light,
        }
    }

    pub fn markdown_normal(&self) -> MarkdownTheme {
        MarkdownTheme {
            bg: self.bg,
            text_fg: self.assistant_fg,
            heading_fg: self.accent,
            inline_code_fg: self.code_fg,
            inline_code_bg: self.code_bg,
            code_block_fg: self.code_fg,
            code_block_bg: self.code_bg,
            link_fg: self.link_fg,
            quote_fg: self.muted,
            border: self.border,
        }
    }

    pub fn markdown_thinking(&self) -> MarkdownTheme {
        MarkdownTheme {
            bg: self.bg,
            text_fg: self.muted,
            heading_fg: self.fg_secondary,
            inline_code_fg: self.fg_secondary,
            inline_code_bg: self.code_bg,
            code_block_fg: self.muted,
            code_block_bg: self.code_bg,
            link_fg: self.link_fg,
            quote_fg: self.muted,
            border: self.border,
        }
    }
}

impl Default for WidgetTheme {
    fn default() -> Self {
        Self::DARK_DEFAULT
    }
}

impl From<ThemePalette> for WidgetTheme {
    fn from(p: ThemePalette) -> Self {
        Self::from_palette(&p)
    }
}

impl From<&ThemePalette> for WidgetTheme {
    fn from(p: &ThemePalette) -> Self {
        Self::from_palette(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ride_tui_sdk::types::encode_color;

    #[test]
    fn widget_theme_constructs_from_light_and_dark_palettes() {
        let dark = WidgetTheme::from_palette(&ThemePalette::default());
        assert!(!dark.is_light);
        assert_eq!(dark.bg, Color::Reset);
        assert_eq!(dark.accent, Color::Rgb(218, 165, 96));
        assert_eq!(dark.markdown_normal().bg, Color::Reset);
        assert_eq!(dark.markdown_thinking().code_block_bg, dark.code_bg);

        let light_palette = ThemePalette {
            bg: encode_color(Color::Rgb(242, 244, 248)),
            fg: encode_color(Color::Rgb(24, 27, 34)),
            fg_secondary: encode_color(Color::Rgb(74, 82, 96)),
            code_bg: encode_color(Color::Rgb(234, 239, 247)),
            code_fg: encode_color(Color::Rgb(36, 41, 47)),
            is_light: true,
            ..ThemePalette::default()
        };
        let light = WidgetTheme::from_palette(&light_palette);
        assert!(light.is_light);
        assert_eq!(light.bg, Color::Rgb(242, 244, 248));
        let md = light.markdown_normal();
        assert_eq!(md.bg, Color::Rgb(242, 244, 248));
        assert_eq!(md.inline_code_bg, Color::Rgb(234, 239, 247));
        assert_eq!(md.inline_code_fg, Color::Rgb(36, 41, 47));
    }
}
