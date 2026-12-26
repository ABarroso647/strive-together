use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

pub const BG: Color = Color::Rgb(0x31, 0x33, 0x38);
pub const BG_RGB: [u8; 3] = [0x31, 0x33, 0x38];
pub const TEXT_RGB: [u8; 3] = [0xdb, 0xde, 0xe1];

pub fn rgb(color: Color) -> [u8; 3] {
    match color {
        Color::Rgb(r, g, b) => [r, g, b],
        _ => [0x58, 0x65, 0xf2],
    }
}
pub const TEXT: Color = Color::Rgb(0xdb, 0xde, 0xe1);
pub const MUTED: Color = Color::Rgb(0x94, 0x9b, 0xa4);
pub const NAME: Color = Color::Rgb(0xf2, 0xf3, 0xf5);
pub const BLURPLE: Color = Color::Rgb(0x58, 0x65, 0xf2);
pub const WHITE: Color = Color::Rgb(0xff, 0xff, 0xff);
pub const MENTION_BG: Color = Color::Rgb(0x3d, 0x42, 0x70);
pub const MENTION_FG: Color = Color::Rgb(0xc9, 0xcd, 0xfb);
pub const LINK: Color = Color::Rgb(0x00, 0xa8, 0xfc);
pub const CODE_BG: Color = Color::Rgb(0x2b, 0x2d, 0x31);
pub const DIVIDER: Color = Color::Rgb(0x3f, 0x41, 0x47);
pub const FAINT: Color = Color::Rgb(0x6d, 0x6f, 0x78);
pub const HEADER_BORDER: Color = Color::Rgb(0x1f, 0x20, 0x23);
pub const INPUT_BG: Color = Color::Rgb(0x38, 0x3a, 0x40);
pub const CHIP_BG: Color = Color::Rgb(0x2b, 0x2d, 0x31);
pub const CHIP_MINE_BG: Color = Color::Rgb(0x37, 0x3a, 0x5c);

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
