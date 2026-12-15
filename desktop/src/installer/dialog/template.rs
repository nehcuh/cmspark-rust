//! Standard Win32 dialog templates use UTF-16 strings and DWORD alignment
//! between items. Dialog units follow the user's font and display settings.
use super::*;

const BUTTON: u16 = 0x80;
const EDIT: u16 = 0x81;
const STATIC: u16 = 0x82;
const SS_ICON: u32 = 0x03;
const SS_NOPREFIX: u32 = 0x80;
const SS_ETCHEDHORZ: u32 = 0x10;

pub(super) fn build() -> Vec<u32> {
    let label = WS_VISIBLE | SS_NOPREFIX;
    let items = [
        (LOGO, STATIC, WS_VISIBLE | SS_ICON, [18, 18, 27, 28]),
        (HEADING, STATIC, label, [55, 12, 280, 21]),
        (VERSION, STATIC, label, [55, 35, 280, 14]),
        (RULE, STATIC, WS_VISIBLE | SS_ETCHEDHORZ, [16, 54, 320, 1]),
        (DESCRIPTION, STATIC, label, [17, 65, 318, 39]),
        (LOCATION, STATIC, label, [17, 107, 318, 13]),
        (
            PATH,
            EDIT,
            WS_VISIBLE | WS_BORDER | (ES_READONLY | ES_AUTOHSCROLL) as u32,
            [17, 122, 318, 17],
        ),
        (NOTE, STATIC, label, [17, 148, 318, 32]),
        (
            PRIMARY,
            BUTTON,
            WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
            [178, 186, 86, 23],
        ),
        (CLOSE, BUTTON, WS_TABSTOP, [270, 186, 65, 23]),
        (REMOVE, BUTTON, WS_TABSTOP, [17, 186, 66, 23]),
        // Never place a destructive confirmation under the preceding click.
        (CONFIRM_REMOVE, BUTTON, WS_TABSTOP, [97, 186, 75, 23]),
    ];
    let style =
        WS_POPUP | WS_CAPTION | WS_SYSMENU | (DS_MODALFRAME | DS_CENTER | DS_SETFONT) as u32;
    let mut v = Vec::with_capacity(220);
    fn dword(words: &mut Vec<u16>, n: u32) {
        words.extend([n as u16, (n >> 16) as u16]);
    }
    dword(&mut v, style);
    dword(&mut v, WS_EX_APPWINDOW);
    v.extend([items.len() as u16, 0, 0, 352, 225, 0, 0]);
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
    let mut ids = std::collections::HashSet::new();
    for _ in 0..words[4] {
        at = at.next_multiple_of(2);
        let item = &words[at..at + 13];
        assert!(item[4] + item[6] <= words[7] && item[5] + item[7] <= words[8]);
        assert!(ids.insert(item[8]));
        assert!(matches!(item[10], STATIC | BUTTON | EDIT));
        assert_eq!(&item[11..], &[0, 0]);
        at += 13;
    }
    assert!(words.len() - at <= 1);
    for button in [PRIMARY, CLOSE, REMOVE, CONFIRM_REMOVE] {
        assert!(ids.contains(&(button as u16)));
    }
}
