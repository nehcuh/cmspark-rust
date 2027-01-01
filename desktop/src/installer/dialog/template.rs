//! Standard Win32 dialog templates use UTF-16 strings and DWORD alignment
//! between items. Dialog units follow the user's font and display settings.
use super::*;

const BUTTON: u16 = 0x80;
const EDIT: u16 = 0x81;
const STATIC: u16 = 0x82;
const SS_ICON: u32 = 0x03;
const SS_NOPREFIX: u32 = 0x80;
const SS_REALSIZECONTROL: u32 = 0x40;
const WIDTH: u16 = 248;
const HEIGHT: u16 = 136;
const EDGE: u16 = 12;
const INNER: u16 = WIDTH - 2 * EDGE;
const BUTTON_Y: u16 = 112;
const BUTTON_H: u16 = 15;
const PRIMARY_W: u16 = 54;
const CLOSE_W: u16 = 38;
const RIGHT: u16 = WIDTH - EDGE;
const GAP: u16 = 5;
pub(super) const DIVIDER: u16 = 103;
pub(super) const PATH_FRAME: [u16; 4] = [EDGE, 67, INNER, 16];
pub(super) const ICON_SIZE: u16 = 24;

fn action(x: u16, width: u16) -> [u16; 4] {
    [x, BUTTON_Y, width, BUTTON_H]
}

// Place Open to the left of the old Install hit area. The main button
// also serves as the safe default Back on the removal step.
pub(super) fn actions(page: Page) -> [[u16; 4]; 2] {
    let right = action(RIGHT - PRIMARY_W, PRIMARY_W);
    let secondary = action(RIGHT - PRIMARY_W - GAP - CLOSE_W, CLOSE_W);
    match page {
        Page::Installed => [action(right[0] - GAP - PRIMARY_W, PRIMARY_W), right],
        Page::ConfirmRemoval => [secondary, right], // Cancel hidden, Escape still closes.
        Page::Failed | Page::Removed => [secondary, action(RIGHT - CLOSE_W, CLOSE_W)],
        _ => [right, secondary],
    }
}

pub(super) fn build() -> Vec<u32> {
    let label = WS_VISIBLE | SS_NOPREFIX;
    let [primary, close] = actions(Page::Fresh);
    let items = [
        (
            LOGO,
            STATIC,
            WS_VISIBLE | SS_ICON | SS_REALSIZECONTROL,
            [EDGE, 10, ICON_SIZE, 23],
        ),
        (HEADING, STATIC, label, [43, 9, RIGHT - 43, 14]),
        (VERSION, STATIC, label, [43, 23, RIGHT - 43, 11]),
        (DESCRIPTION, STATIC, label, [EDGE, 38, INNER, 18]),
        // Dialog activation can restore the first visible tab stop. Put
        // the actions before the read-only path to avoid selecting it on open.
        (
            PRIMARY,
            BUTTON,
            WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
            primary,
        ),
        (CLOSE, BUTTON, WS_VISIBLE | WS_TABSTOP, close),
        (REMOVE, BUTTON, WS_TABSTOP, action(6, 26)),
        // Never place a destructive confirmation under the preceding click.
        (CONFIRM_REMOVE, BUTTON, WS_TABSTOP, primary),
        (LOCATION, STATIC, label, [EDGE, 56, INNER, 10]),
        (
            PATH,
            EDIT,
            WS_VISIBLE | WS_TABSTOP | (ES_READONLY | ES_AUTOHSCROLL) as u32,
            [EDGE + 5, 71, INNER - 10, 9],
        ),
        (NOTE, STATIC, label, [EDGE, 87, INNER, 16]),
    ];
    let style = WS_POPUP
        | WS_CAPTION
        | WS_SYSMENU
        | WS_CLIPCHILDREN
        | (DS_MODALFRAME | DS_CENTER | DS_SETFONT) as u32;
    let mut v = Vec::with_capacity(220);
    fn dword(words: &mut Vec<u16>, n: u32) {
        words.extend([n as u16, (n >> 16) as u16]);
    }
    dword(&mut v, style);
    dword(&mut v, WS_EX_APPWINDOW);
    v.extend([items.len() as u16, 0, 0, WIDTH, HEIGHT, 0, 0]);
    v.extend(TITLE.encode_utf16());
    v.extend([0, 10]);
    v.extend("Microsoft YaHei UI".encode_utf16());
    v.push(0);
    for (id, class, style, rect) in items {
        if v.len() % 2 != 0 {
            v.push(0);
        }
        dword(&mut v, WS_CHILD | style);
        dword(&mut v, 0);
        v.extend(rect);
        v.extend([id as u16, 0xffff, class, 0, 0]);
    }
    // A Vec<u16> alone does not guarantee a DWORD-aligned base address.
    v.chunks(2)
        .map(|pair| u32::from(pair[0]) | (u32::from(*pair.get(1).unwrap_or(&0)) << 16))
        .collect()
}

#[test]
fn template_controls_have_unique_ids_and_valid_bounds() {
    let layout = build();
    let words: Vec<u16> = layout
        .iter()
        .flat_map(|v| [*v as u16, (*v >> 16) as u16])
        .collect();
    let mut at =
        11 + TITLE.encode_utf16().count() + 2 + "Microsoft YaHei UI".encode_utf16().count() + 1;
    let mut controls = std::collections::HashMap::<i32, [u16; 4]>::new();
    let mut first_tab = None;
    for _ in 0..words[4] {
        at = at.next_multiple_of(2);
        let item = &words[at..at + 13];
        assert!(item[4] + item[6] <= words[7] && item[5] + item[7] <= words[8]);
        let style = item[0] as u32 | ((item[1] as u32) << 16);
        if style & WS_TABSTOP != 0 && style & WS_VISIBLE != 0 {
            first_tab.get_or_insert(item[8] as i32);
        }
        let bounds = item[4..8].try_into().unwrap();
        assert!(controls.insert(item[8] as i32, bounds).is_none());
        if item[10] == BUTTON {
            assert_eq!(item[5], BUTTON_Y);
            assert_eq!(item[7], BUTTON_H);
        }
        assert!(matches!(item[10], STATIC | BUTTON | EDIT));
        assert_eq!(&item[11..], &[0, 0]);
        at += 13;
    }
    assert!(words.len() - at <= 1);
    assert_eq!(first_tab, Some(PRIMARY));
    let [x, y, w, h] = controls[&PATH];
    let [left, top, width, height] = PATH_FRAME;
    assert!(left < x && x + w < left + width && top < y && y + h < top + height);
    assert!(controls[&NOTE][1] >= top + height);
    assert!(controls[&NOTE][1] + controls[&NOTE][3] <= DIVIDER);
    const { assert!(DIVIDER < BUTTON_Y && BUTTON_Y + BUTTON_H < HEIGHT) };

    let [install, cancel] = actions(Page::Fresh);
    let [open, finish] = actions(Page::Installed);
    let [back, _] = actions(Page::ConfirmRemoval);
    let remove = controls[&REMOVE];
    let confirm = controls[&CONFIRM_REMOVE];
    assert_eq!([controls[&PRIMARY], controls[&CLOSE]], [install, cancel]);
    assert_eq!(actions(Page::Existing), [install, cancel]);
    for (left, right) in [
        (remove, cancel),
        (cancel, install),
        (open, finish),
        (back, confirm),
        (open, install),
        (remove, confirm),
        (back, install),
    ] {
        assert!(left[0] + left[2] + GAP <= right[0]);
    }
    for page in [Page::Failed, Page::Removed, Page::Installed] {
        let [_, close] = actions(page);
        assert_eq!(close[0] + close[2], RIGHT);
    }
}
