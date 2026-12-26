use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

pub const BG: Color = Color::Rgb(0x08, 0x08, 0x0b);
pub const BG_RGB: [u8; 3] = [0x08, 0x08, 0x0b];
pub const TEXT_RGB: [u8; 3] = [0xf1, 0xf1, 0xf3];

/// The RGB of a `Color::Rgb`; `default` for terminal-defined colours (`Reset`, indexed).
pub fn rgb_or(color: Color, default: [u8; 3]) -> [u8; 3] {
    match color {
        Color::Rgb(r, g, b) => [r, g, b],
        _ => default,
    }
}

/// The RGB of a palette colour (every palette constant is `Color::Rgb`).
pub fn rgb(color: Color) -> [u8; 3] {
    rgb_or(color, BG_RGB)
}
pub const TEXT: Color = Color::Rgb(0xf1, 0xf1, 0xf3);
pub const MUTED: Color = Color::Rgb(0x9b, 0x9c, 0xa2);
pub const NAME: Color = Color::Rgb(0xf2, 0xf3, 0xf5);
pub const USED: Color = Color::Rgb(0xee, 0xee, 0xf0);
pub const BLURPLE: Color = Color::Rgb(0x58, 0x65, 0xf2);
pub const APP_BG: Color = Color::Rgb(0x54, 0x6c, 0xeb);
pub const WHITE: Color = Color::Rgb(0xff, 0xff, 0xff);
pub const MENTION_BG: Color = Color::Rgb(0x18, 0x19, 0x2c);
pub const MENTION_FG: Color = Color::Rgb(0xb6, 0xc4, 0xf5);
pub const LINK: Color = Color::Rgb(0x00, 0xa8, 0xfc);
pub const CODE_BG: Color = Color::Rgb(0x1e, 0x1f, 0x22);
pub const DIVIDER: Color = Color::Rgb(0x2b, 0x2d, 0x31);
pub const FAINT: Color = Color::Rgb(0x6d, 0x6f, 0x78);
pub const HEADER_BORDER: Color = Color::Rgb(0x1f, 0x20, 0x23);
pub const INPUT_BG: Color = Color::Rgb(0x1e, 0x1f, 0x22);
pub const HOOK: Color = Color::Rgb(0x6c, 0x6d, 0x74);
pub const COMMAND_BG: Color = Color::Rgb(0x10, 0x14, 0x29);
pub const COMMAND_FG: Color = Color::Rgb(0x7d, 0xae, 0xee);
pub const HIGHLIGHT_BG: Color = Color::Rgb(0x11, 0x0e, 0x0e);
pub const HIGHLIGHT_BAR: Color = Color::Rgb(0xe7, 0xaf, 0x6a);
pub const PILL_BG: Color = Color::Rgb(0x19, 0x19, 0x1d);
pub const PILL_BORDER: Color = Color::Rgb(0x4c, 0x4d, 0x52);
pub const QUOTE: Color = Color::Rgb(0x4e, 0x50, 0x58);
pub const BUTTON_PRIMARY: Color = Color::Rgb(0x58, 0x65, 0xf2);
pub const BUTTON_SECONDARY: Color = Color::Rgb(0x4e, 0x50, 0x58);
pub const BUTTON_SUCCESS: Color = Color::Rgb(0x24, 0x80, 0x46);

const AVATARS: [Color; 6] = [
    Color::Rgb(0x58, 0x65, 0xf2),
    Color::Rgb(0x75, 0x7e, 0x8a),
    Color::Rgb(0x3b, 0xa5, 0x5c),
    Color::Rgb(0xfa, 0xa6, 0x1a),
    Color::Rgb(0xed, 0x42, 0x45),
    Color::Rgb(0xeb, 0x45, 0x9e),
];

pub fn fg(color: Color) -> Style {
    Style::default().fg(color)
}

pub fn bold(color: Color) -> Style {
    fg(color).add_modifier(Modifier::BOLD)
}

pub fn chip(foreground: Color, background: Color) -> Style {
    fg(foreground).bg(background)
}

pub fn muted() -> Style {
    fg(MUTED)
}

pub fn span(text: impl Into<String>, style: Style) -> Span<'static> {
    Span::styled(text.into(), style)
}

pub fn avatar(name: &str) -> Color {
    let sum = name.bytes().map(usize::from).sum::<usize>();
    AVATARS[sum % AVATARS.len()]
}
