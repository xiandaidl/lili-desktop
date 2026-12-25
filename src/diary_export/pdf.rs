//! A4 PDF with self-contained Type 3 fonts. Each distinct character is rendered once
//! in a private GDI bitmap at 64 pixels/em. No font file, printer or screen DC needed.
use super::{body, heading, Row};
use std::{collections::HashMap, fmt::Write};
use windows::{
    core::w,
    Win32::{Foundation::SIZE, Graphics::Gdi::*},
};

const SIDE: usize = 96;
const EM: i32 = 64;
const BLOCK: usize = 100;
const FONT_ERROR: &str = "无法在本机绘制中文字体，请检查 Windows 字体后重试";

struct Canvas {
    dc: HDC,
    font: HFONT,
    image: HBITMAP,
    pixels: *mut u32,
    baseline: i32,
}
impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.dc);
            if !self.font.is_invalid() {
                let _ = DeleteObject(self.font);
            }
            if !self.image.is_invalid() {
                let _ = DeleteObject(self.image);
            }
        }
    }
}
impl Canvas {
    fn new() -> Result<Self, String> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return Err(FONT_ERROR.into());
            }
            let mut canvas = Self {
                dc,
                font: HFONT::default(),
                image: HBITMAP::default(),
                pixels: std::ptr::null_mut(),
                baseline: 0,
            };
            canvas.font = CreateFontW(
                -EM,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET.0 as u32,
                0,
                0,
                NONANTIALIASED_QUALITY.0 as u32,
                0,
                w!("Microsoft YaHei"),
            );
            if canvas.font.is_invalid() || SelectObject(dc, canvas.font).is_invalid() {
                return Err(FONT_ERROR.into());
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: SIDE as i32,
                    biHeight: -(SIDE as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut data = std::ptr::null_mut();
            canvas.image = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut data, None, 0)
                .map_err(|_| FONT_ERROR)?;
            let mut metrics = TEXTMETRICW::default();
            if data.is_null()
                || SelectObject(dc, canvas.image).is_invalid()
                || !GetTextMetricsW(dc, &mut metrics).as_bool()
            {
                return Err(FONT_ERROR.into());
            }
            canvas.baseline = metrics.tmAscent + 4;
            canvas.pixels = data.cast();
            Ok(canvas)
        }
    }

    fn stamp(&self, c: char) -> Result<(i32, String), String> {
        let mut buf = [0; 2];
        let text = c.encode_utf16(&mut buf);
        let mut extent = SIZE::default();
        let mut mask = [0u8; SIDE * SIDE / 8];
        unsafe {
            // The selected top-down, 32-bit DIB has exactly SIDE*SIDE DWORD pixels.
            // GDI must finish writing before Rust accesses the pixel memory.
            self.pixels.write_bytes(0xff, SIDE * SIDE);
            if !GetTextExtentPoint32W(self.dc, text, &mut extent).as_bool()
                || !TextOutW(self.dc, 8, 4, text).as_bool()
                || !GdiFlush().as_bool()
            {
                return Err(FONT_ERROR.into());
            }
            for (i, p) in std::slice::from_raw_parts(self.pixels, SIDE * SIDE)
                .iter()
                .enumerate()
            {
                if p & 0x80 == 0 {
                    mask[i / 8] |= 128 >> (i % 8)
                }
            }
        }
        let width = extent.cx;
        let base = self.baseline;
        let y = base - SIDE as i32;
        let mut proc = format!("{width} 0 -8 {y} 88 {base} d1\n");
        if mask.iter().any(|&x| x != 0) {
            let _ = write!(
                proc,
                "q 96 0 0 96 -8 {y} cm\nBI /W 96 /H 96 /BPC 1 /IM true /D [1 0] /F /AHx ID\n"
            );
            for byte in mask {
                let _ = write!(proc, "{byte:02X}");
            }
            proc.push_str(">\nEI\nQ\n");
        }
        Ok((width, proc))
    }
}

#[derive(Default)]
struct Pdf(Vec<String>);
impl Pdf {
    fn object(&mut self, body: String) -> usize {
        self.0.push(body);
        self.0.len()
    }
    fn stream(&mut self, body: &str) -> usize {
        self.object(format!(
            "<< /Length {} >>\nstream\n{body}\nendstream",
            body.len()
        ))
    }
    fn finish(self) -> Vec<u8> {
        let mut out = String::from("%PDF-1.5\n");
        let count = self.0.len() + 1;
        let mut xref = format!("xref\n0 {count}\n0000000000 65535 f \n");
        for (n, obj) in self.0.into_iter().enumerate() {
            let _ = writeln!(xref, "{:010} 00000 n ", out.len());
            let _ = writeln!(out, "{} 0 obj\n{obj}\nendobj", n + 1);
        }
        let start = out.len();
        let _ = writeln!(
            out,
            "{xref}trailer\n<< /Size {count} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF"
        );
        out.into_bytes()
    }
}

#[derive(Clone, Copy)]
struct Glyph {
    c: char,
    width: i32,
    proc: usize,
}
fn fonts(pdf: &mut Pdf, glyphs: &[Glyph]) -> usize {
    let mut resources = String::new();
    for (font, group) in glyphs.chunks(BLOCK).enumerate() {
        let n = group.len();
        let mut unicode=format!("/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /Diary{font} def\n/CMapType 2 def\n1 begincodespacerange\n<00> <FF>\nendcodespacerange\n{n} beginbfchar\n");
        let (mut widths, mut names, mut procs) = (String::new(), String::new(), String::new());
        for (i, g) in group.iter().enumerate() {
            let code = i + 1;
            let _ = write!(widths, "{} ", g.width);
            let _ = write!(names, "/g{code} ");
            let _ = write!(procs, "/g{code} {} 0 R ", g.proc);
            let _ = write!(unicode, "<{code:02X}> <");
            for unit in g.c.encode_utf16(&mut [0; 2]) {
                let _ = write!(unicode, "{unit:04X}");
            }
            unicode.push_str(">\n");
        }
        unicode.push_str(
            "endbfchar\nendcmap\nCMapName currentdict /CMap defineresource pop\nend\nend",
        );
        let map = pdf.stream(&unicode);
        let id=pdf.object(format!("<< /Type /Font /Subtype /Type3 /FontBBox [-8 -40 88 80] /FontMatrix [0.015625 0 0 0.015625 0 0] /CharProcs << {procs} >> /Encoding << /Type /Encoding /Differences [1 {names}] >> /FirstChar 1 /LastChar {n} /Widths [{widths}] /ToUnicode {map} 0 R /Resources << >> >>"));
        let _ = write!(resources, "/F{font} {id} 0 R ");
    }
    pdf.object(format!("<< /Font << {resources} >> >>"))
}

struct Layout {
    pdf: Pdf,
    canvas: Canvas,
    lookup: HashMap<char, usize>,
    glyphs: Vec<Glyph>,
    pages: Vec<usize>,
    page: String,
    y: i32,
}
impl Layout {
    fn close_page(&mut self) {
        self.pages.push(self.pdf.stream(&self.page));
        self.page.clear();
        self.y = 772;
    }
    fn line(&mut self, ids: &[usize], size: i32, color: &str) {
        if self.y < 60 {
            self.close_page()
        }
        let _ = write!(self.page, "BT {color} rg 56 {} Td ", self.y);
        let mut current = None;
        for &id in ids {
            let font = id / BLOCK;
            if current != Some(font) {
                if current.is_some() {
                    self.page.push_str("> Tj ")
                }
                let _ = write!(self.page, "/F{font} {size} Tf <");
                current = Some(font);
            }
            let _ = write!(self.page, "{:02X}", id % BLOCK + 1);
        }
        if current.is_some() {
            self.page.push_str("> Tj ")
        }
        self.page.push_str("ET\n");
        self.y -= size + 7;
    }

    fn paragraph(&mut self, text: &str, size: i32, color: &str) -> Result<(), String> {
        for part in text.split('\n') {
            let mut ids = Vec::new();
            for c in part.chars() {
                let id = if let Some(&i) = self.lookup.get(&c) {
                    i
                } else {
                    let i = self.glyphs.len();
                    let (width, content) = self.canvas.stamp(c)?;
                    self.glyphs.push(Glyph {
                        c,
                        width,
                        proc: self.pdf.stream(&content),
                    });
                    self.lookup.insert(c, i);
                    i
                };
                ids.push(id)
            }
            let mut rest = &ids[..];
            while !rest.is_empty() {
                let (mut end, mut width, mut brk) = (0, 0, 0);
                for &id in rest {
                    let g = self.glyphs[id];
                    width += g.width * size;
                    if width > 483 * EM && end > 0 {
                        break;
                    }
                    end += 1;
                    if g.c.is_whitespace() || !g.c.is_ascii() || matches!(g.c, '-' | '/') {
                        brk = end
                    }
                }
                if end < rest.len() && brk > 0 {
                    end = brk
                }
                self.line(&rest[..end], size, color);
                rest = &rest[end..];
            }
            if ids.is_empty() {
                self.line(&[], size, color)
            }
        }
        self.y -= 6;
        Ok(())
    }
}

pub(super) fn build(subtitle: &str, rows: &[Row]) -> Result<Vec<u8>, String> {
    let mut pdf = Pdf::default();
    pdf.object("<< /Type /Catalog /Pages 2 0 R >>".into());
    pdf.object(String::new());
    let mut layout = Layout {
        pdf,
        canvas: Canvas::new()?,
        lookup: HashMap::new(),
        glyphs: Vec::new(),
        pages: Vec::new(),
        page: String::new(),
        y: 772,
    };
    layout.paragraph("工作日记", 21, "0.09 0.21 0.32")?;
    layout.paragraph(subtitle, 11, "0.32 0.40 0.48")?;
    for row in rows {
        if layout.y < 90 {
            layout.close_page()
        }
        layout.paragraph(&heading(row), 12, "0 0.40 0.34")?;
        layout.paragraph(&body(row), 11, "0.11 0.17 0.23")?;
    }
    layout.close_page();
    let mut pdf = layout.pdf;
    let resources = fonts(&mut pdf, &layout.glyphs);
    let mut kids = String::new();
    let count = layout.pages.len();
    for stream in layout.pages {
        let id = pdf.object(format!(
            "<< /Type /Page /Parent 2 0 R /Contents {stream} 0 R >>"
        ));
        let _ = write!(kids, "{id} 0 R ");
    }
    pdf.0[1]=format!("<< /Type /Pages /Count {count} /Kids [{kids}] /MediaBox [0 0 595 842] /Resources {resources} 0 R >>");
    Ok(pdf.finish())
}
