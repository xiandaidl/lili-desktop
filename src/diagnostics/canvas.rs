use super::*;

// Slots 0..=4 are also used by Settings. Keep their metrics unchanged.
const TITLE: usize = 5;
const SECTION: usize = 6;
const CAPTION: usize = 7;
const MARGIN: i32 = 20;
const STRIP: i32 = (W - 2 * MARGIN) / 4;
fn rgb(c: u32) -> COLORREF {
    COLORREF(c.swap_bytes() >> 8)
}
fn mib(n: Option<f64>) -> String {
    n.map_or_else(|| "—".into(), |v| format!("{v:.1} MiB"))
}

pub(crate) struct Canvas {
    pub dc: HDC,
    old: HGDIOBJ,
    bmp: HBITMAP,
    scale: f32,
    fonts: [HFONT; 8],
}
impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp);
            let _ = DeleteDC(self.dc);
            for f in self.fonts {
                let _ = DeleteObject(f);
            }
        }
    }
}
impl Canvas {
    pub(crate) unsafe fn plate(&self, x: i32, y: i32, w: i32, h: i32, radius: i32, bg: u32) {
        let r = self.rect(x, y, w, h);
        let pen = SelectObject(self.dc, GetStockObject(NULL_PEN));
        let brush = SelectObject(self.dc, GetStockObject(DC_BRUSH));
        SetDCBrushColor(self.dc, rgb(bg));
        let _ = RoundRect(
            self.dc,
            r.left,
            r.top,
            r.right,
            r.bottom,
            self.px(2 * radius),
            self.px(2 * radius),
        );
        SelectObject(self.dc, brush);
        SelectObject(self.dc, pen);
    }
    pub(crate) unsafe fn round_button(
        &self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        bg: u32,
        fg: u32,
        label: &str,
    ) {
        self.plate(x, y, w, h, 5, bg);
        SelectObject(self.dc, self.fonts[1]);
        SetTextColor(self.dc, rgb(fg));
        crate::panels::draw_label(
            self.dc,
            label,
            &mut self.rect(x, y, w, h),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }
    pub unsafe fn new(w: i32, h: i32, scale: f32) -> Result<Self> {
        let screen = GetDC(HWND::default());
        if screen.is_invalid() {
            return Err(Error::from_win32());
        }
        let dc = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w, h);
        ReleaseDC(HWND::default(), screen);
        if dc.is_invalid() || bmp.is_invalid() {
            let _ = DeleteDC(dc);
            let _ = DeleteObject(bmp);
            return Err(Error::from(E_FAIL));
        }
        let old = SelectObject(dc, bmp);
        SetBkMode(dc, TRANSPARENT);
        let fonts = [
            (12, 400),
            (14, 400),
            (15, 600),
            (22, 600),
            (24, 600),
            (16, 600),
            (14, 600),
            (13, 400),
        ]
        .map(|(size, weight)| {
            CreateFontW(
                -(size as f32 * scale).round() as i32,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                w!("Microsoft YaHei UI"),
            )
        });
        let s = Self {
            dc,
            old,
            bmp,
            scale,
            fonts,
        };
        if s.old.is_invalid() || s.fonts.iter().any(|f| f.is_invalid()) {
            return Err(Error::from(E_FAIL));
        }
        Ok(s)
    }
    fn px(&self, v: i32) -> i32 {
        (v as f32 * self.scale).round() as i32
    }
    fn rect(&self, x: i32, y: i32, w: i32, h: i32) -> RECT {
        RECT {
            left: self.px(x),
            top: self.px(y),
            right: self.px(x + w),
            bottom: self.px(y + h),
        }
    }
    pub(crate) unsafe fn fill(&self, x: i32, y: i32, w: i32, h: i32, color: u32) {
        let _ = SetDCBrushColor(self.dc, rgb(color));
        FillRect(
            self.dc,
            &self.rect(x, y, w, h),
            HBRUSH(GetStockObject(DC_BRUSH).0),
        );
    }
    pub(crate) unsafe fn text(
        &self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        s: &str,
        font: usize,
        color: u32,
        right: bool,
    ) {
        SelectObject(self.dc, self.fonts[font]);
        let _ = SetTextColor(self.dc, rgb(color));
        crate::panels::draw_label(
            self.dc,
            s,
            &mut self.rect(x, y, w, h),
            DT_SINGLELINE
                | DT_VCENTER
                | DT_NOPREFIX
                | DT_END_ELLIPSIS
                | if right { DT_RIGHT } else { DT_LEFT },
        );
    }
    unsafe fn surface(&self, x: i32, y: i32, w: i32, h: i32, color: u32) {
        let r = self.rect(x, y, w, h);
        let pen = SelectObject(self.dc, GetStockObject(NULL_PEN));
        let brush = SelectObject(self.dc, GetStockObject(DC_BRUSH));
        SetDCBrushColor(self.dc, rgb(color));
        let diameter = self.px(12);
        let _ = RoundRect(
            self.dc, r.left, r.top, r.right, r.bottom, diameter, diameter,
        );
        SelectObject(self.dc, brush);
        SelectObject(self.dc, pen);
    }
    unsafe fn graph(
        &self,
        x: i32,
        i: usize,
        color: u32,
        line: u32,
        history: &VecDeque<[Option<f64>; 4]>,
    ) {
        const BASE: i32 = 156;
        const SPAN: i32 = STRIP - 32;
        let mut max = [1., 1., 1., 15.][i] as f64;
        for row in history {
            max = max.max(row[i].unwrap_or(0.));
        }
        self.fill(x, BASE, SPAN, 1, line);
        let pen = CreatePen(
            PS_SOLID,
            (1.4 * self.scale).round().max(1.) as i32,
            rgb(color),
        );
        if pen.is_invalid() {
            return;
        }
        let old = SelectObject(self.dc, pen);
        let mut on = false;
        for (j, row) in history.iter().enumerate() {
            let Some(v) = row[i] else {
                on = false;
                continue;
            };
            // Round only after scaling so the 60 samples stay evenly spaced.
            let t = (60 - history.len() + j) as f32 / 59.;
            let dx = ((x as f32 + t * SPAN as f32) * self.scale).round() as i32;
            let dy = ((BASE as f64 - v / max * 27.) * self.scale as f64).round() as i32;
            if on {
                let _ = LineTo(self.dc, dx, dy);
            } else {
                let _ = MoveToEx(self.dc, dx, dy, None);
            }
            if j + 1 == history.len() {
                let radius = self.px(2).max(1);
                let dot = SelectObject(self.dc, GetStockObject(DC_BRUSH));
                SetDCBrushColor(self.dc, rgb(color));
                let _ = Ellipse(self.dc, dx - radius, dy - radius, dx + radius, dy + radius);
                SelectObject(self.dc, dot);
            }
            on = true;
        }
        SelectObject(self.dc, old);
        let _ = DeleteObject(pen);
    }
    pub(super) unsafe fn render(
        &self,
        live: Live,
        stats: Option<&Stats>,
        rows: &[(&str, String)],
        history: &VecDeque<[Option<f64>; 4]>,
        warnings: &VecDeque<String>,
    ) {
        let p = crate::skin::palette();
        self.fill(0, 0, W, H, p.bg);
        self.fill(0, 0, W, 44, p.surface);
        self.fill(0, 44, W, 1, p.line);
        self.text(MARGIN, 0, 80, 44, "性能诊断", TITLE, p.ink, false);
        self.fill(103, 15, 1, 14, p.line);
        self.text(120, 0, 376, 44, &live.mode(), CAPTION, p.muted, false);
        self.text(
            500,
            0,
            W - MARGIN - 500,
            44,
            "每秒采样 · 最近 60 次",
            CAPTION,
            p.muted,
            true,
        );
        self.surface(MARGIN, 60, W - MARGIN * 2, 112, p.surface);
        let values = history.back().copied().unwrap_or_default();
        for (i, label) in [
            "CPU · 整机占比",
            "GPU · 最忙引擎",
            "私有工作集",
            "桌面动画帧率",
        ]
        .iter()
        .enumerate()
        {
            let x = MARGIN + i as i32 * STRIP;
            if i != 0 {
                self.fill(x, 76, 1, 80, p.line);
            }
            self.text(x + 16, 71, STRIP - 32, 23, label, CAPTION, p.muted, false);
            let value = values[i].map_or_else(
                || "—".into(),
                |n| match i {
                    0 | 1 => format!("{n:.2}%"),
                    2 => format!("{n:.1} MiB"),
                    _ => format!("{n:.1} FPS"),
                },
            );
            self.text(
                x + 16,
                94,
                STRIP - 32,
                28,
                &value,
                TITLE,
                if values[i].is_some() { p.ink } else { p.muted },
                false,
            );
            self.graph(x + 16, i, p.accent, p.line, history);
        }
        let empty = Stats::default();
        let s = stats.unwrap_or(&empty);
        let memory = [
            ("总工作集", mib(s.working)),
            ("私有提交", mib(s.commit)),
            ("共享显存", mib(s.shared)),
            ("专用显存", mib(s.dedicated)),
            ("图层缓存", mib(live.cache.map(|b| b as f64 / 1048576.))),
            (
                "随笔库占用",
                s.notes
                    .map_or("—".into(), |n| format!("{:.0} KiB", n as f64 / 1024.)),
            ),
            (
                "AGY 辅助进程",
                stats.map_or("—".into(), |s| s.helpers.to_string()),
            ),
            ("主进程 PID", std::process::id().to_string()),
        ];
        // Give the longer Chinese status strings more space than numeric values.
        for (x, width, title, list) in [
            (MARGIN, 288, "资源明细", memory.as_slice()),
            (324, W - MARGIN - 324, "模块状态", rows),
        ] {
            self.surface(x, 188, width, 316, p.surface);
            self.text(x + 16, 188, width - 32, 42, title, SECTION, p.ink, false);
            self.fill(x + 16, 230, width - 32, 1, p.line);
            for (i, (key, value)) in list.iter().enumerate() {
                let y = 235 + i as i32 * 32;
                self.text(x + 16, y, 96, 32, key, 1, p.muted, false);
                self.text(x + 120, y, width - 136, 32, value, 1, p.ink, true);
            }
        }
        self.surface(MARGIN, 520, W - MARGIN * 2, 62, p.side);
        self.text(36, 520, 80, 62, "本次异常", SECTION, p.ink, false);
        if warnings.is_empty() {
            self.text(126, 520, 574, 62, "暂未记录异常", CAPTION, p.muted, false);
        } else {
            self.fill(111, 544, 3, 14, p.orange);
        }
        for (i, warning) in warnings.iter().take(2).enumerate() {
            self.text(
                126,
                527 + 24 * i as i32,
                574,
                24,
                warning,
                CAPTION,
                p.ink,
                false,
            );
        }
        self.text(
            MARGIN,
            582,
            590,
            42,
            "仅统计本程序及其 AGY 子进程    ·    — 表示暂无读数    ·    最小化暂停采样",
            0,
            p.muted,
            false,
        );
        self.text(W - MARGIN - 88, 582, 88, 42, "Esc  关闭", 0, p.muted, true);
    }
}
