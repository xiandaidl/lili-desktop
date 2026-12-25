use super::*;

#[derive(Clone, Copy)]
pub(crate) struct Palette {
    pub bg: u32,
    pub surface: u32,
    pub side: u32,
    pub ink: u32,
    pub muted: u32,
    pub line: u32,
    pub accent: u32,
    pub selected: u32,
    pub orange: u32,
    pub on_accent: u32,
    pub hover: u32,
    pub pressed: u32,
}

const DAY: Palette = Palette {
    bg: 0xf7f6f3,
    surface: 0xffffff,
    side: 0xeef1f2,
    ink: 0x263343,
    muted: 0x5a6979,
    line: 0xe0e4e6,
    accent: 0x126e73,
    selected: 0xe2f0ef,
    orange: 0xd97828,
    on_accent: 0xffffff,
    hover: 0xd2eae8,
    pressed: 0xbadfdc,
};
const NIGHT: Palette = Palette {
    bg: 0x292936,
    surface: 0x323240,
    side: 0x252632,
    ink: 0xf1eff0,
    muted: 0xb3b3c2,
    line: 0x454553,
    accent: 0x80d2cd,
    selected: 0x28454b,
    orange: 0xf3ad69,
    on_accent: 0x152e34,
    hover: 0x345259,
    pressed: 0x41636a,
};

fn after_dusk(hour: u16) -> bool {
    !(5..17).contains(&hour)
}
pub(crate) fn night() -> bool {
    #[cfg(test)]
    if let Ok(s) = std::env::var("SHANHE_SKIN_PROOF") {
        match s.as_str() {
            "night" => return true,
            "day" => return false,
            _ => {}
        }
    }
    after_dusk(unsafe { GetLocalTime() }.wHour)
}
pub(crate) fn palette() -> Palette {
    if night() {
        NIGHT
    } else {
        DAY
    }
}

// Windows 11 honours caption colours. Older builds keep their native title bars.
#[link(name = "dwmapi")]
extern "system" {
    fn DwmSetWindowAttribute(hwnd: HWND, attr: u32, value: *const u32, bytes: u32) -> i32;
}
pub(crate) unsafe fn caption(hwnd: HWND) {
    let p = palette();
    for (attr, value) in [
        (20, night() as u32),
        (35, p.bg.swap_bytes() >> 8),
        (36, p.ink.swap_bytes() >> 8),
    ] {
        DwmSetWindowAttribute(hwnd, attr, &value, 4);
    }
}

#[cfg(test)]
#[test]
fn hours_and_readability() {
    assert_eq!(
        [4, 5, 8, 16, 17, 19, 23].map(after_dusk),
        [true, false, false, false, true, true, true]
    );
    fn l(c: u32) -> f64 {
        let channel = |shift: u32| {
            let f = ((c >> shift) & 255) as f64 / 255.;
            if f <= 0.04045 {
                f / 12.92
            } else {
                ((f + 0.055) / 1.055).powf(2.4)
            }
        };
        channel(16) * 0.2126 + channel(8) * 0.7152 + channel(0) * 0.0722
    }
    for p in [DAY, NIGHT] {
        for (fg, bg) in [
            (p.ink, p.bg),
            (p.muted, p.bg),
            (p.muted, p.surface),
            (p.accent, p.selected),
            (p.on_accent, p.accent),
            (p.ink, p.side),
        ] {
            assert!((l(fg).max(l(bg)) + 0.05) / (l(fg).min(l(bg)) + 0.05) >= 4.5);
        }
    }
}

pub(crate) unsafe fn scroll_theme(h: HWND) {
    let style = if night() {
        w!("DarkMode_Explorer")
    } else {
        PCWSTR::null()
    };
    let _ = windows::Win32::UI::Controls::SetWindowTheme(h, style, PCWSTR::null());
}
