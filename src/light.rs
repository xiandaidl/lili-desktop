//! v11-03. Regrade cropped layers on a change of light, never in the animation loop.
use super::*;
use serde_json::Value;
const N: usize = 32 * 32 * 32;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Light {
    pub a: usize,
    pub b: usize,
    pub mix: f32,
    pub sun: f32,
    pub lamp: f32,
    pub sky: f32,
    pub cloud: f32,
    pub mist: f32,
    pub shadow: f32,
    pub rain: bool,
}
fn phase(period: usize, minute: u16) -> (usize, usize, f32) {
    if period != 0 {
        return (period - 1, period - 1, 0.);
    }
    let marks = [
        (0, 3),
        (300, 3),
        (390, 0),
        (510, 1),
        (990, 1),
        (1080, 2),
        (1200, 3),
        (1440, 3),
    ];
    let m = minute % 1440;
    for w in marks.windows(2) {
        let [(start, a), (end, b)] = [w[0], w[1]];
        if m < end {
            if a == b || m == start {
                return (a, a, 0.);
            }
            let u = (m - start) as f32 / (end - start) as f32;
            return (a, b, u * u * (3. - 2. * u));
        }
    }
    unreachable!()
}
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

pub struct Palette {
    tables: Vec<Vec<u8>>,
    weights: Vec<u8>,
    values: [[f32; 6]; 6],
}
pub unsafe fn decode(
    wic: &IWICImagingFactory,
    file: &Path,
    width: u32,
    height: u32,
    buf: &mut [u8],
) -> Result<()> {
    let dec = wic.CreateDecoderFromFilename(
        &HSTRING::from(file.as_os_str()),
        None,
        GENERIC_READ,
        WICDecodeMetadataCacheOnLoad,
    )?;
    let frame = dec.GetFrame(0)?;
    let (mut w, mut h) = (0, 0);
    frame.GetSize(&mut w, &mut h)?;
    if (w, h) != (width, height) {
        return Err(Error::new(E_FAIL, "书斋图层尺寸不匹配"));
    }
    let cv = wic.CreateFormatConverter()?;
    cv.Initialize(
        &frame,
        &GUID_WICPixelFormat32bppBGRA,
        WICBitmapDitherTypeNone,
        None,
        0.,
        WICBitmapPaletteTypeCustom,
    )?;
    cv.CopyPixels(std::ptr::null(), width * 4, buf)
}
impl Palette {
    pub unsafe fn load(wic: &IWICImagingFactory, base: &Path, m: &Value) -> Result<Self> {
        let mut tables = Vec::new();
        let mut values = [[0.; 6]; 6];
        for (i, name) in [
            "dawn",
            "day",
            "dusk",
            "clear-night",
            "rain-night",
            "rain-day",
        ]
        .iter()
        .enumerate()
        {
            let p = &m["environment"]["lighting"]["presets"][i];
            if p["name"] != *name {
                return Err(Error::new(E_FAIL, "光影预设不匹配"));
            }
            for (j, key) in ["sun", "lamp", "sky", "cloud", "mist", "computer_shadow"]
                .iter()
                .enumerate()
            {
                values[i][j] = p[*key].as_f64().ok_or_else(|| Error::from(E_FAIL))? as f32;
            }
            let mut data = vec![0; 5 * N * 4];
            if i == 1 {
                for (n, p) in data.chunks_exact_mut(4).enumerate() {
                    let channel = |v: usize| (((v % 32) * 255 + 15) / 31) as u8;
                    p.copy_from_slice(&[channel(n / 32), channel(n / 1024), channel(n), 255]);
                }
            } else {
                decode(
                    wic,
                    &base.join(format!("调色/{name}.png")),
                    1024,
                    160,
                    &mut data,
                )?;
            }
            tables.push(data);
        }
        let mut data = vec![0; 1536 * 1024 * 4];
        decode(
            wic,
            &base.join("调色/warm-weight.png"),
            1536,
            1024,
            &mut data,
        )?;
        let weights = data.chunks_exact(4).map(|p| p[0]).collect();
        Ok(Self {
            tables,
            weights,
            values,
        })
    }
    pub fn at(&self, period: usize, minute: u16, rain: bool) -> Light {
        let (a, b, t) = phase(period, minute);
        let lamp = lerp(self.values[a][1], self.values[b][1], t);
        let (a, b, mix) = if rain { (5, 4, lamp) } else { (a, b, t) };
        let sample = |k: usize| lerp(self.values[a][k], self.values[b][k], mix);
        Light {
            a,
            b,
            mix,
            lamp,
            sun: sample(0),
            sky: sample(2),
            cloud: sample(3),
            mist: sample(4),
            shadow: sample(5),
            rain,
        }
    }
    pub fn table(&self, l: Light) -> Vec<u64> {
        if l.a == 1 && l.b == 1 {
            return vec![];
        }
        self.tables[l.a]
            .chunks_exact(4)
            .zip(self.tables[l.b].chunks_exact(4))
            .map(|(a, b)| {
                let v = |i: usize| lerp(a[i] as f32, b[i] as f32, l.mix).round() as u64;
                v(0) | (v(1) << 16) | (v(2) << 32)
            })
            .collect()
    }
    pub fn apply(
        &self,
        table: &[u64],
        name: &str,
        x: usize,
        y: usize,
        width: usize,
        data: &mut [u8],
    ) {
        let group = match name {
            "00e-moon" | "00f-stars" | "60-pool" | "61-glow" | "23-steam" => None,
            "00a-snow" | "00b-cloud" | "00c-mist" | "00d-falls" => Some(0),
            "10-tail" => Some(3),
            n if n.starts_with("25-") || n.starts_with('3') || n.starts_with('4') => Some(3),
            _ => Some(1),
        }
        .filter(|_| !table.is_empty());
        for (row, line) in data.chunks_exact_mut(width * 4).enumerate() {
            let weights = &self.weights[(row + y) * 1536 + x..][..width];
            for (p, &weight) in line.chunks_exact_mut(4).zip(weights) {
                let alpha = p[3] as u32;
                if alpha == 0 {
                    p.fill(0);
                    continue;
                }
                if let Some(g) = group {
                    let (r, fr) = AXIS[p[2] as usize];
                    let (b, fb) = AXIS[p[0] as usize];
                    let (green, fg) = AXIS[p[1] as usize];
                    let sample = |layer: usize| {
                        let i = layer * N + r + 32 * b + 1024 * green;
                        let line = |j| blend(table[j], table[j + 1], fr);
                        let plane = |j| blend(line(j), line(j + 32), fb);
                        blend(plane(i), plane(i + 1024), fg)
                    };
                    let c = if g == 0 || weight == 0 {
                        sample(g)
                    } else if weight == 255 {
                        sample(g + 1)
                    } else {
                        blend(sample(g), sample(g + 1), weight as u64)
                    };
                    p[0] = c as u8;
                    p[1] = (c >> 16) as u8;
                    p[2] = (c >> 32) as u8;
                }
                if alpha != 255 {
                    for c in &mut p[..3] {
                        *c = ((*c as u32 * alpha + 127) / 255) as u8;
                    }
                }
            }
        }
    }
}
// Three 16-bit lanes. 255*256+128 fits, so no carry can cross a channel.
fn blend(a: u64, b: u64, t: u64) -> u64 {
    ((a * (256 - t) + b * t + 0x0080_0080_0080) >> 8) & 0x00ff_00ff_00ff
}
const AXIS: [(usize, u64); 256] = {
    let mut v = [(0, 0); 256];
    let mut i = 0;
    while i < 256 {
        let n = i * 31;
        v[i] = if i == 255 {
            (30, 256)
        } else {
            (n / 255, ((n % 255 * 256 + 127) / 255) as u64)
        };
        i += 1;
    }
    v
};
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn color_interpolation_and_midnight() {
        for t in 0..=256 {
            let n = blend(0x00ff_0000_00ff, 0x0000_00ff_0000, t);
            let up = (255 * t + 128) / 256;
            let down = (255 * (256 - t) + 128) / 256;
            assert_eq!(n, down | (up << 16) | (down << 32));
        }
        assert_eq!(phase(0, 1440), phase(0, 0));
        for (i, m) in [390, 510, 1080, 1200].iter().enumerate() {
            assert_eq!(phase(0, *m), (i, i, 0.));
        }
    }
}
