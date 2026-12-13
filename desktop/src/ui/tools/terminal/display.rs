//! Only the screen grid becomes styled text. No links, markup, images,
//! clipboard requests, title changes, or terminal responses are interpreted.
use gpui_kit::{FontWeight, HighlightStyle, Hsla, StyledText, rgb};
use std::ops::Range;
use vt100::{Color, Screen};

fn color(color: Color) -> Option<Hsla> {
    let value = match color {
        Color::Default => return None,
        Color::Rgb(r, g, b) => u32::from_be_bytes([0, r, g, b]),
        Color::Idx(i @ 0..=15) => [
            0x191e29, 0xff8389, 0x7fd9ac, 0xe6c17a, 0x7daeff, 0xc59af4, 0x6fdacc, 0xe2e7f0,
            0x828eaa, 0xffa2a0, 0x97eec2, 0xffd78e, 0x98c5ff, 0xd5b2ff, 0x99efe1, 0xf1f4fa,
        ][i as usize],
        Color::Idx(i @ 16..=231) => {
            let digit = |d: u8| if d == 0 { 0 } else { 55 + 40 * d };
            let i = i - 16;
            u32::from_be_bytes([0, digit(i / 36), digit(i / 6 % 6), digit(i % 6)])
        }
        Color::Idx(i) => u32::from(8 + (i - 232) * 10) * 0x010101,
    };
    Some(rgb(value).into())
}

type Highlights = Vec<(Range<usize>, HighlightStyle)>;
fn grid(screen: &Screen) -> (String, Highlights) {
    let (rows, cols) = screen.size();
    let mut text = String::new();
    let mut styles = Highlights::new();
    for row in 0..rows {
        if row != 0 {
            text.push('\n')
        }
        for col in 0..cols {
            let Some(cell) = screen.cell(row, col) else {
                continue;
            };
            if cell.is_wide_continuation() {
                continue;
            }
            let start = text.len();
            if cell.has_contents() {
                text.push_str(cell.contents())
            } else {
                text.push(' ')
            }
            let (mut fg, mut bg) = (color(cell.fgcolor()), color(cell.bgcolor()));
            if !screen.hide_cursor() && screen.cursor_position() == (row, col) {
                fg = Some(rgb(0x151925).into());
                bg = Some(rgb(0x8de3cb).into());
            } else if cell.inverse() {
                (fg, bg) = (
                    bg.or(Some(rgb(0x151925).into())),
                    fg.or(Some(rgb(0xddeee9).into())),
                );
            }
            let style = HighlightStyle {
                color: fg,
                background_color: bg,
                font_weight: cell.bold().then_some(FontWeight::BOLD),
                ..Default::default()
            };
            if style == HighlightStyle::default() {
                continue;
            }
            if let Some((end, last)) = styles.last_mut()
                && end.end == start
                && *last == style
            {
                end.end = text.len();
            } else {
                styles.push((start..text.len(), style));
            }
        }
    }
    (text, styles)
}
pub(super) fn render(screen: &Screen) -> StyledText {
    let (text, ranges) = grid(screen);
    StyledText::new(text).with_highlights(ranges)
}

#[test]
fn vt_colors_and_cursor_cover_exact_utf8_ranges() {
    let mut term = vt100::Parser::new(2, 12, 0);
    term.process("\x1b[31;1m测验\x1b[0mA\x1b[D".as_bytes());
    let (text, styles) = grid(term.screen());
    assert_eq!(styles.len(), 2);
    assert_eq!(&text[styles[0].0.clone()], "测验");
    assert_eq!(styles[0].1.color, color(Color::Idx(1)));
    assert_eq!(&text[styles[1].0.clone()], "A");
    assert!(styles[1].1.background_color.is_some());
}
