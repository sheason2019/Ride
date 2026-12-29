//! Semantic styling, Flexbox layout properties, and text alignment primitives
//! for the declarative TUI DOM engine (`ride:ratatui@0.1.2`).

/// Semantic foreground tone resolved against the active [`super::SurfaceTheme`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Tone {
    #[default]
    Default,
    Muted,
    Secondary,
    Accent,
    Success,
    Warning,
    Error,
    User,
    Assistant,
    Inverse,
}

/// Semantic background surface token resolved against the active [`super::SurfaceTheme`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum SurfaceTone {
    #[default]
    Transparent,
    Canvas,
    Elevated,
    Header,
    RowFocus,
    Input,
    Chip,
    Cta,
    Code,
    Modal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum FlexDirection {
    Row,
    #[default]
    Column,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Align {
    Start,
    Center,
    End,
    #[default]
    Stretch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Justify {
    #[default]
    Start,
    Center,
    End,
    SpaceBetween,
    SpaceAround,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Dimension {
    #[default]
    Auto,
    Cells(u16),
    Percent(f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Spacing {
    pub top: u16,
    pub right: u16,
    pub bottom: u16,
    pub left: u16,
}

impl Spacing {
    pub const ZERO: Self = Self {
        top: 0,
        right: 0,
        bottom: 0,
        left: 0,
    };

    pub const fn all(v: u16) -> Self {
        Self {
            top: v,
            right: v,
            bottom: v,
            left: v,
        }
    }

    pub const fn hv(h: u16, v: u16) -> Self {
        Self {
            top: v,
            right: h,
            bottom: v,
            left: h,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum BorderStyle {
    #[default]
    None,
    Plain,
    Rounded,
    Double,
    Thick,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Overflow {
    #[default]
    Visible,
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum TextWrap {
    #[default]
    Wrap,
    NoWrap,
    Truncate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TextSpan {
    pub text: String,
    pub fg: Tone,
    pub bg: SurfaceTone,
    pub bold: bool,
    pub italic: bool,
    pub dim: bool,
    pub underline: bool,
    pub hover_only: bool,
}

impl TextSpan {
    pub fn raw(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }

    pub fn styled(text: impl Into<String>, fg: Tone) -> Self {
        Self {
            text: text.into(),
            fg,
            ..Self::default()
        }
    }

    pub fn with_bg(mut self, bg: SurfaceTone) -> Self {
        self.bg = bg;
        self
    }

    pub fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    pub fn italic(mut self) -> Self {
        self.italic = true;
        self
    }

    pub fn dim(mut self) -> Self {
        self.dim = true;
        self
    }

    pub fn underline(mut self) -> Self {
        self.underline = true;
        self
    }

    pub fn hover_only(mut self) -> Self {
        self.hover_only = true;
        self
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Style {
    pub direction: FlexDirection,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub width: Dimension,
    pub height: Dimension,
    pub min_width: Option<u16>,
    pub min_height: Option<u16>,
    pub max_width: Option<u16>,
    pub max_height: Option<u16>,
    pub gap: u16,
    pub padding: Spacing,
    pub margin: Spacing,
    pub align_items: Align,
    pub justify_content: Justify,
    pub border: BorderStyle,
    pub border_tone: Tone,
    pub border_title: Option<String>,
    pub shadow: bool,
    pub fg: Tone,
    pub bg: SurfaceTone,
    pub bold: bool,
    pub italic: bool,
    pub dim: bool,
    pub underline: bool,
    pub overflow: Overflow,
    pub focusable: bool,
    /// Lift background surface on hover instead of foreground-first same-hue modulation.
    /// Reserve for solid inverse CTAs (`SurfaceTone::Cta`) and collection / `ListTile` rows.
    pub hover_surface: bool,
    pub id: Option<String>,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            direction: FlexDirection::Column,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            width: Dimension::Auto,
            height: Dimension::Auto,
            min_width: None,
            min_height: None,
            max_width: None,
            max_height: None,
            gap: 0,
            padding: Spacing::ZERO,
            margin: Spacing::ZERO,
            align_items: Align::Stretch,
            justify_content: Justify::Start,
            border: BorderStyle::None,
            border_tone: Tone::Muted,
            border_title: None,
            shadow: false,
            fg: Tone::Default,
            bg: SurfaceTone::Transparent,
            bold: false,
            italic: false,
            dim: false,
            underline: false,
            overflow: Overflow::Visible,
            focusable: false,
            hover_surface: false,
            id: None,
        }
    }
}

impl Style {
    pub fn row() -> Self {
        Self {
            direction: FlexDirection::Row,
            ..Self::default()
        }
    }

    pub fn col() -> Self {
        Self::default()
    }

    pub fn dir(mut self, dir: FlexDirection) -> Self {
        self.direction = dir;
        self
    }

    pub fn grow(mut self, g: f32) -> Self {
        self.flex_grow = g;
        self
    }

    pub fn shrink(mut self, s: f32) -> Self {
        self.flex_shrink = s;
        self
    }

    pub fn w(mut self, cells: u16) -> Self {
        self.width = Dimension::Cells(cells);
        self
    }

    pub fn w_pct(mut self, pct: f32) -> Self {
        self.width = Dimension::Percent(pct);
        self
    }

    pub fn h(mut self, cells: u16) -> Self {
        self.height = Dimension::Cells(cells);
        self
    }

    pub fn h_pct(mut self, pct: f32) -> Self {
        self.height = Dimension::Percent(pct);
        self
    }

    pub fn max_w(mut self, cells: u16) -> Self {
        self.max_width = Some(cells);
        self
    }

    pub fn max_h(mut self, cells: u16) -> Self {
        self.max_height = Some(cells);
        self
    }

    pub fn min_w(mut self, cells: u16) -> Self {
        self.min_width = Some(cells);
        self
    }

    pub fn min_h(mut self, cells: u16) -> Self {
        self.min_height = Some(cells);
        self
    }

    pub fn gap(mut self, g: u16) -> Self {
        self.gap = g;
        self
    }

    pub fn pad(mut self, p: u16) -> Self {
        self.padding = Spacing::all(p);
        self
    }

    pub fn pad_hv(mut self, h: u16, v: u16) -> Self {
        self.padding = Spacing::hv(h, v);
        self
    }

    pub fn pad_edges(mut self, padding: Spacing) -> Self {
        self.padding = padding;
        self
    }

    pub fn margin(mut self, margin: Spacing) -> Self {
        self.margin = margin;
        self
    }

    pub fn align(mut self, align: Align) -> Self {
        self.align_items = align;
        self
    }

    pub fn justify(mut self, justify: Justify) -> Self {
        self.justify_content = justify;
        self
    }

    pub fn border(mut self, border: BorderStyle) -> Self {
        self.border = border;
        self
    }

    pub fn border_tone(mut self, tone: Tone) -> Self {
        self.border_tone = tone;
        self
    }

    pub fn border_title(mut self, title: impl Into<String>) -> Self {
        self.border_title = Some(title.into());
        self
    }

    pub fn shadow(mut self, shadow: bool) -> Self {
        self.shadow = shadow;
        self
    }

    pub fn fg(mut self, tone: Tone) -> Self {
        self.fg = tone;
        self
    }

    pub fn bg(mut self, surface: SurfaceTone) -> Self {
        self.bg = surface;
        self
    }

    pub fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    pub fn italic(mut self) -> Self {
        self.italic = true;
        self
    }

    pub fn dim(mut self) -> Self {
        self.dim = true;
        self
    }

    pub fn underline(mut self) -> Self {
        self.underline = true;
        self
    }

    pub fn overflow(mut self, overflow: Overflow) -> Self {
        self.overflow = overflow;
        self
    }

    pub fn focusable(mut self, yes: bool) -> Self {
        self.focusable = yes;
        self
    }

    pub fn hover_surface(mut self) -> Self {
        self.hover_surface = true;
        self
    }

    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn border_inset(&self) -> u16 {
        u16::from(self.border != BorderStyle::None)
    }

    pub fn inset_x(&self) -> u16 {
        self.padding.left + self.padding.right + self.border_inset() * 2
    }

    pub fn inset_y(&self) -> u16 {
        self.padding.top + self.padding.bottom + self.border_inset() * 2
    }
}
