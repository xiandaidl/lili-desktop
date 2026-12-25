mod ambience;
mod bezel;
mod hub_title;
mod knit;
mod lamp;
mod lighting;
mod lines;
mod screen;
mod tablet_art;
mod typing;
use super::*;
pub(super) use ambience::Sky;
pub(crate) use lines::prepare_lines;
use mascot::State;
use windows::Win32::Graphics::DirectWrite::*;

pub(super) const TITLE: PCWSTR = w!("狸狸通讯社 v05 · 业务示例    0 轮播    1 休息    2 打字    3 招手    J 日记    T 待办    N 随笔    I 灵动岛    F9 天气    B 模拟电池");

pub(super) fn hit(x: f32, y: f32) -> Option<usize> {
    if !(0. ..W as f32).contains(&x) || !(0. ..H as f32).contains(&y) {
        return None;
    }
    if (1133. ..=1470.).contains(&x) && (72. ..=210.).contains(&y) || screen::hit(x, y) {
        Some(draw::TASKS)
    } else if notebook_hit(x, y) {
        Some(draw::NOTES)
    } else if x <= 995.
        && y >= 646. + (x - 128.) * 0.18
        && y >= 646. + (100. - x) * 1.8
        && x <= 994. - (y - 824.) * 0.2
    {
        Some(draw::MAILBOX)
    } else {
        None
    }
}

fn notebook_hit(x: f32, y: f32) -> bool {
    // Trace the binding, title sticker and both covers in the same artwork
    // space as the tablet. The projected shadow below the spine is bare desk.
    #[rustfmt::skip]
    const OUTLINE: &[(f32, f32)] = &[
        (1030., 844.), (1041., 824.), (1056., 819.), (1058., 805.),
        (1194., 772.), (1191., 747.), (1198., 721.), (1218., 703.),
        (1247., 696.), (1272., 702.), (1298., 727.), (1417., 731.),
        (1430., 738.), (1443., 726.), (1460., 734.), (1476., 760.),
        (1470., 770.), (1445., 780.), (1443., 800.), (1432., 814.),
        (1412., 821.), (1386., 820.), (1475., 885.), (1494., 903.),
        (1494., 918.), (1486., 929.), (1485., 935.), (1498., 953.),
        (1495., 965.), (1480., 974.), (1156., 1023.), (1136., 1018.),
        (1033., 871.), (1029., 858.),
    ];
    if !(1029. ..=1498.).contains(&x) || y < 696. {
        return false;
    }
    let mut inside = false;
    let mut previous = OUTLINE[OUTLINE.len() - 1];
    for &(u, v) in OUTLINE {
        let (a, b) = previous;
        if (v > y) != (b > y) && x < u + (a - u) * (y - v) / (b - v) {
            inside = !inside;
        }
        previous = (u, v);
    }
    inside
}

#[derive(Default, Clone, Copy, PartialEq)]
pub(super) struct Pose {
    state: State,
    line: Option<lines::Line>,
    blink: bool,
    paws: [u8; 2],
}
impl Pose {
    pub(super) fn only_paws_changed(self, previous: Self) -> bool {
        self.state == State::Work
            && self.paws != previous.paws
            && Self {
                paws: previous.paws,
                ..self
            } == previous
    }
    pub(super) fn freeze(&mut self) {
        self.paws = [0; 2];
        self.blink = false;
    }
    // Mounting paints a complete frame *before* the normal animation loop
    // reconciles the old view with the new schedule. Never retain a mid-blink
    // or a key strike from the previous target while the timer is stopped.
    fn desktop_frame(mut self, schedule: Schedule, paws_only: bool) -> Option<Self> {
        if !matches!(schedule, Schedule::Live(_)) {
            if paws_only {
                return None;
            }
            self.freeze();
        }
        Some(self)
    }
    fn index(self) -> usize {
        match self.state {
            State::Idle => 0,
            State::Work => 1,
            State::Wait => 2,
        }
    }
}
#[derive(Default)]
pub(super) struct Dialogue {
    pose: Pose,
    next: f32,
    lines: lines::Lines,
    watch: Option<lines::Watch>,
}
impl Dialogue {
    pub(super) fn watch(&mut self, root: &Path, now: Instant) {
        self.watch = Some(lines::Watch::new(root, now));
        self.refresh(now);
    }
    pub(super) fn refresh(&mut self, now: Instant) -> bool {
        let Some(lines) = self.watch.as_mut().and_then(|w| w.poll(now)) else {
            return false;
        };
        let index = self.pose.index();
        let changed = self.lines.0[index] != lines.0[index];
        self.lines = lines;
        if changed {
            self.next = 0.;
        }
        changed
    }
    pub(super) fn update(&mut self, state: State, t: f32) -> Pose {
        if self.next == 0. || state != self.pose.state || t >= self.next {
            // Each RandomState carries independent process-local random keys.
            use std::hash::{BuildHasher, RandomState};
            let seed = RandomState::new().hash_one(t.to_bits()) as usize;
            let entering = self.next == 0. || self.pose.state != state;
            self.pose.state = state;
            let group = &self.lines.0[self.pose.index()];
            let index = if group.len() == 1 || (entering && state == State::Work) {
                0
            } else if !entering {
                let last = group
                    .iter()
                    .position(|&line| Some(line) == self.pose.line)
                    .unwrap_or(0);
                (last + 1 + seed % (group.len() - 1)) % group.len()
            } else {
                seed % group.len()
            };
            self.pose.line = Some(group[index]);
            self.next = t + 18. + ((seed >> 8) % 15) as f32;
        }
        self.pose.paws = if state == State::Work {
            typing::beat(t)
        } else {
            [0; 2]
        };
        self.pose.blink = state == State::Idle && (t % 7.3) >= 7.12;
        self.pose
    }
}

struct Patch {
    rect: D2D_RECT_F,
    data: Vec<u8>,
}
// Device loss and window/desktop switches need the source pixels again.
// Keep the same lossless row encoding as the study, never decode per frame.
struct CachedPatch {
    rect: D2D_RECT_F,
    packed: Box<[u8]>,
}
impl From<Patch> for CachedPatch {
    fn from(p: Patch) -> Self {
        let stride = (p.rect.right - p.rect.left) as usize * 4;
        let mut packed = Vec::with_capacity(p.data.len() / 4 * 3 + 2 * (p.data.len() / stride));
        for row in p.data.chunks_exact(stride) {
            pack_row(row, &mut packed);
        }
        #[cfg(test)]
        {
            let mut restored = vec![0; p.data.len()];
            unpack(&packed, &mut restored);
            assert!(restored == p.data, "office patch changed during packing");
        }
        Self {
            rect: p.rect,
            packed: packed.into_boxed_slice(),
        }
    }
}

pub(super) struct Art {
    patches: Vec<CachedPatch>,
    dot: (f32, f32),
}
impl Art {
    pub(super) unsafe fn read(wic: &IWICImagingFactory) -> Result<Self> {
        let (original, widgets, blink) = if crate::PRODUCTION {
            let folder = std::env::current_exe()?.with_file_name("office-v05");
            (folder.clone(), folder.clone(), folder.join("blink.png"))
        } else {
            let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("美术资源/桌面方案");
            let old = base.join("B-小狸编辑部-v04");
            (
                old.join("制作底稿"),
                base.join("B-小狸编辑部-v05/原色校正"),
                old.join("动作素材/blink.png"),
            )
        };
        let knit_dir = if crate::PRODUCTION {
            original.join("knit")
        } else {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("美术资源/桌面方案/B-小狸编辑部-v06/针织衫")
        };
        let config: Value =
            serde_json::from_slice(&std::fs::read(widgets.join("coordinates.json"))?)
                .map_err(|_| Error::new(E_FAIL, "编辑部图层配置无效"))?;
        let dot: (f32, f32) =
            serde_json::from_value(config["approval"]["pendingDot"]["center"].clone())
                .map_err(|_| Error::new(E_FAIL, "审批台红点坐标缺失"))?;
        let mut patches: Vec<Patch> = Vec::new();
        let mut paws = Vec::new();
        let mut pixels = vec![0; (W * H * 4) as usize];
        let mut garment = vec![0; pixels.len()];
        for (path, region) in [
            (original.join("idle.png"), Some((0, 0, W, H))),
            (original.join("typing.png"), Some((525, 231, 972, 733))),
            (original.join("wave.png"), Some((445, 393, 692, 712))),
            (widgets.join("approval-base.png"), None),
            (widgets.join("tasks-title.png"), None),
            (blink, Some((630, 385, 870, 482))),
        ] {
            light::decode(wic, &path, W, H, &mut pixels)?;
            // Composite once, before the typing rig samples sleeves and wrists.
            if let Some(pose) = [State::Idle, State::Work, State::Wait].get(patches.len()) {
                let file = knit_dir.join(path.file_name().unwrap());
                light::decode(wic, &file, W, H, &mut garment)?;
                knit::apply(*pose, &mut pixels, &garment);
                if *pose == State::Wait {
                    knit::join_wave(&mut pixels);
                }
            }
            if patches.len() == 1 {
                paws = typing::bake(&pixels, &patches[0].data);
            }
            // Transparent widgets retain their canvas origin, but upload only occupied pixels.
            let (l, t, r, b) = region.unwrap_or_else(|| {
                let mut bounds = (W, H, 0, 0);
                for (i, p) in pixels.chunks_exact(4).enumerate() {
                    if p[3] == 0 {
                        continue;
                    }
                    let (x, y) = (i as u32 % W, i as u32 / W);
                    bounds = (
                        bounds.0.min(x),
                        bounds.1.min(y),
                        bounds.2.max(x + 1),
                        bounds.3.max(y + 1),
                    );
                }
                bounds
            });
            if l >= r || t >= b {
                return Err(Error::new(E_FAIL, "编辑部组件为空"));
            }
            let mut data = Vec::with_capacity(((r - l) * (b - t) * 4) as usize);
            for y in t..b {
                data.extend_from_slice(
                    &pixels[((y * W + l) * 4) as usize..((y * W + r) * 4) as usize],
                );
            }
            // WIC decode returns straight BGRA. D2D source-over expects premultiplied alpha.
            for pixel in data.chunks_exact_mut(4) {
                let a = pixel[3] as u16;
                if a != 255 {
                    for c in &mut pixel[..3] {
                        *c = ((*c as u16 * a + 127) / 255) as u8;
                    }
                }
            }
            patches.push(Patch {
                rect: rect(l as f32, t as f32, r as f32, b as f32),
                data,
            });
        }
        // The rig needs uncompressed idle pixels until all poses are baked.
        drop(garment);
        drop(pixels);
        patches.extend(paws);
        // Append after the fixed-index paw layers. Only daytime needs this patch.
        patches.push(lamp::daylight(&patches[0].data));
        let patches = patches.into_iter().map(CachedPatch::from).collect();
        Ok(Self { patches, dot })
    }
    pub(super) fn bytes(&self) -> usize {
        self.patches.iter().map(|p| p.packed.len()).sum()
    }
}
fn rect(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left,
        top,
        right,
        bottom,
    }
}
pub(super) struct Canvas {
    lighting: lighting::Layer,
    hub_tip: hub_title::Tip,
    layers: Vec<(ID2D1Bitmap, D2D_RECT_F)>,
    speech_fonts: [IDWriteTextFormat; 3],
    screen: screen::Screen,
    dot: (f32, f32),
    pub(super) tasks: Option<(usize, Vec<String>)>,
}
// The mounted canvas shows a single dot, never the number of pending cards.
// A successful sync alone is not a reason to redraw a full desktop.
pub(super) fn changed(
    old_cards: Option<usize>,
    new_cards: Option<usize>,
    old_tasks: Option<&(usize, Vec<String>)>,
    new_tasks: Option<&(usize, Vec<String>)>,
) -> bool {
    (old_cards.unwrap_or(0) > 0) != (new_cards.unwrap_or(0) > 0) || old_tasks != new_tasks
}
impl Canvas {
    pub(super) unsafe fn bind(rt: &ID2D1RenderTarget, art: &Art) -> Result<Self> {
        let mut layers = Vec::with_capacity(art.patches.len());
        let mut upload = Vec::new();
        for p in &art.patches {
            let r = p.rect;
            let size = D2D_SIZE_U {
                width: (r.right - r.left) as u32,
                height: (r.bottom - r.top) as u32,
            };
            // CreateBitmap copies the pixels synchronously. Reuse the largest
            // staging buffer for the remaining layers, then release it.
            let len = (size.width * size.height * 4) as usize;
            if upload.len() < len {
                upload.resize(len, 0);
            }
            unpack(&p.packed, &mut upload[..len]);
            let bmp = rt.CreateBitmap(
                size,
                Some(upload.as_ptr().cast()),
                size.width * 4,
                &D2D1_BITMAP_PROPERTIES {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.,
                    dpiY: 96.,
                },
            )?;
            layers.push((bmp, r));
        }
        drop(upload);
        let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let mut collection = None;
        let mut found = BOOL(0);
        let mut index = 0;
        if dw.GetSystemFontCollection(&mut collection, false).is_ok() {
            if let Some(fonts) = collection {
                let _ = fonts.FindFamilyName(w!("Noto Sans SC"), &mut index, &mut found);
            }
        }
        let family = if found.as_bool() {
            w!("Noto Sans SC")
        } else {
            w!("Microsoft YaHei UI")
        };
        let speech_font = |size| -> Result<IDWriteTextFormat> {
            let font = dw.CreateTextFormat(
                family,
                None,
                DWRITE_FONT_WEIGHT_BLACK,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("zh-CN"),
            )?;
            font.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            font.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            font.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            Ok(font)
        };
        // Keep upright glyphs at native proportions. Eight full-width glyphs
        // use 304 of the original 322 units, leaving room on both sides.
        let speech_fonts = [speech_font(49.)?, speech_font(43.)?, speech_font(38.)?];
        Ok(Self {
            lighting: lighting::Layer::default(),
            hub_tip: hub_title::Tip::bind(rt)?,
            layers,
            speech_fonts,
            screen: screen::Screen::bind()?,
            tasks: None,
            dot: art.dot,
        })
    }
    pub(super) unsafe fn paint(
        &self,
        stage: &Stage,
        rt: &ID2D1RenderTarget,
        mut v: View,
        paws_only: bool,
    ) -> Result<()> {
        if v.scene.desktop {
            let Some(pose) = v
                .pose
                .desktop_frame(v.scene.conditions.schedule(), paws_only)
            else {
                return Ok(());
            };
            v.pose = pose;
        }
        let overlay = if v.island && !paws_only {
            Some(stage.cache.image(&stage.face, rt, v.scene.island)?)
        } else {
            None
        };
        let pending = if crate::PRODUCTION {
            v.scene.island.pending_cards.is_some_and(|n| n > 0)
        } else {
            !paws_only
                && v.scene.island.mode != modules::Sample::Offline
                && stage.cache.envelope(v.scene.island.mode)
        };
        self.compose(rt, &stage.brush, &v, paws_only, pending, overlay)
    }

    unsafe fn compose(
        &self,
        rt: &ID2D1RenderTarget,
        brush: &ID2D1SolidColorBrush,
        view: &View,
        paws_only: bool,
        pending: bool,
        overlay: Option<(ID2D1Bitmap, D2D_RECT_F)>,
    ) -> Result<()> {
        let pose = view.pose;
        let sz = rt.GetPixelSize();
        let scale = (sz.width as f32 / W as f32).min(sz.height as f32 / H as f32);
        let draw_layer = |i: usize| {
            let (bitmap, bounds) = &self.layers[i];
            rt.DrawBitmap(
                bitmap,
                Some(bounds),
                1.,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        };
        rt.BeginDraw();

        rt.SetTransform(&Matrix3x2 {
            M11: scale,
            M22: scale,
            M31: (sz.width as f32 - W as f32 * scale) * 0.5,
            M32: (sz.height as f32 - H as f32 * scale) * 0.5,
            ..Default::default()
        });
        let draw_paws = || {
            for (hand, i) in typing::layers(pose.paws).into_iter().enumerate() {
                // Clip inside opaque texels so fractional display scaling cannot
                // accumulate edge pixels.
                let mut clip = self.layers[i].1;
                clip.left += 2.;
                clip.right -= 2.;
                clip.top += 2.;
                clip.bottom -= 3.;
                rt.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED);
                draw_layer(i);
                // A retained strike replaces the lit pixels with opaque art.
                // Restore only that patch, using the full canvas transform.
                self.lighting.paint(rt, view.sky.period, view.sky.rainy, pose.state);
                // The top of the workbench sticker overlaps the last four
                // rows of the left patch. Restore it after lighting, just as
                // in a full frame, without blending over any retained pixels.
                if paws_only && hand == 0 {
                    self.hub_tip.restore(rt, brush);
                }
                rt.PopAxisAlignedClip();
            }
        };
        if paws_only {
            draw_paws();
            return rt.EndDraw(None, None);
        }
        rt.Clear(Some(&D2D1_COLOR_F {
            a: 1.,
            ..Default::default()
        }));
        draw_layer(0);
        let power = lighting::power(view.sky.period, view.sky.rainy);
        if power == 0. {
            draw_layer(self.layers.len() - 1);
        }
        match pose.state {
            State::Idle if pose.blink => draw_layer(5),
            State::Idle => (),
            State::Work => draw_layer(1),
            State::Wait => draw_layer(2),
        }
        draw_layer(3); // the tablet receives its own lower night exposure
        // Keep the overhanging bezel out of the letterbox in a wide preview.
        rt.PushAxisAlignedClip(
            &rect(0., 0., W as f32, H as f32),
            D2D1_ANTIALIAS_MODE_ALIASED,
        );
        // Static art shares the tablet's exposure, clipping and existing
        // hit target. No access to the contents of the workbench is needed.
        let tablet = tablet_art::paint(rt, brush);
        if let Err(e) = tablet {
            rt.PopAxisAlignedClip();
            let _ = rt.EndDraw(None, None);
            return Err(e);
        }
        bezel::paint(rt, brush, || {
            self.lighting.paint(rt, view.sky.period, view.sky.rainy, pose.state);
            if power > 0. {
                lamp::paint(rt, brush, power);
            }
        });
        self.screen.paint(rt, brush, self.tasks.as_ref());
        rt.PopAxisAlignedClip();
        // Reuse exactly the same clipped sampling origin for retained strikes
        // and full frames. The two patches are opaque inside their clips.
        if pose.state == State::Work {
            draw_paws();
        }
        draw_layer(4); // original task title, fixed in canvas coordinates
        hub_title::paint(rt, &self.hub_tip)?;
        brush.SetColor(&D2D1_COLOR_F {
            r: 0.,
            g: 0.,
            b: 0.,
            a: 1.,
        });
        let words = pose
            .line
            .unwrap_or_else(|| lines::Line::first(pose.index()));
        let font = match words.text().len() {
            0..=6 => &self.speech_fonts[0],
            7 => &self.speech_fonts[1],
            _ => &self.speech_fonts[2],
        };
        rt.DrawText(
            words.text(),
            font,
            &rect(583., 136., 905., 211.),
            brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
        if pending {
            for (radius, color) in [
                (
                    13.,
                    D2D1_COLOR_F {
                        r: 1.,
                        g: 1.,
                        b: 1.,
                        a: 1.,
                    },
                ),
                (
                    10.,
                    D2D1_COLOR_F {
                        r: 0.96,
                        g: 0.10,
                        b: 0.14,
                        a: 1.,
                    },
                ),
            ] {
                brush.SetColor(&color);
                rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            x: self.dot.0,
                            y: self.dot.1,
                        },
                        radiusX: radius,
                        radiusY: radius,
                    },
                    brush,
                );
            }
        }
        if let Some((image, dst)) = overlay {
            rt.SetTransform(&Matrix3x2 {
                M11: 1.,
                M22: 1.,
                ..Default::default()
            });
            rt.DrawBitmap(
                &image,
                Some(&dst),
                1.,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
        rt.EndDraw(None, None)
    }
}

// Keep subpixel precision through the inverse rotation. Integer canvas
// coordinates can move a covered edge pixel outside the antialiasing margin.
fn sample_center(index: usize, width: usize, height: usize) -> (f32, f32) {
    (
        ((index % width) as f32 + 0.5) * W as f32 / width as f32,
        ((index / width) as f32 + 0.5) * H as f32 / height as f32,
    )
}

pub(super) unsafe fn verify(
    d: &ID2D1Factory,
    wic: &IWICImagingFactory,
    assets: Rc<Assets>,
) -> Result<()> {
    std::fs::create_dir_all("out/office-v05")?;
    let bitmap = wic.CreateBitmap(
        3120,
        2080,
        &GUID_WICPixelFormat32bppPBGRA,
        WICBitmapCacheOnLoad,
    )?;
    let rt = d.CreateWicBitmapRenderTarget(
        &bitmap,
        &D2D1_RENDER_TARGET_PROPERTIES {
            dpiX: 96.,
            dpiY: 96.,
            ..Default::default()
        },
    )?;
    let mut stage = Stage::bind(&rt, assets)?;
    let mut v = View {
        island: true,
        ..Default::default()
    };
    v.scene.island.weather = weather::Badge::fixture();
    let mut empty = Vec::new();
    for (state, name, count, frame) in [
        (State::Idle, "empty", 0, 0),
        (State::Idle, "idle", 3, 0),
        (State::Work, "typing", 2, 3),
        (State::Wait, "wave", 1, 2),
    ] {
        v.pose.state = state;
        v.scene.island.frame = frame;
        let items = ["核对教学计划", "确认教研活动安排", "整理实训资料"];
        stage.office.as_mut().unwrap().tasks = Some((
            count,
            items[..count].iter().map(|s| s.to_string()).collect(),
        ));
        v.scene.island.mode = if count == 0 {
            modules::Sample::Warning
        } else {
            modules::Sample::Normal
        };
        stage.paint(&rt, 0, true, v)?;
        let pixels = probe::pixels(&bitmap)?;
        if count == 0 {
            empty = pixels;
        } else {
            let changed = |x: usize, y: usize| {
                let i = 4 * ((y * 2080 / H as usize) * 3120 + x * 3120 / W as usize);
                pixels[i..i + 4] != empty[i..i + 4]
            };
            if changed(300, 300)
                || !changed(563, 781)
                || !(1230..1460)
                    .step_by(3)
                    .any(|x| (300..530).step_by(3).any(|y| changed(x, y)))
                || changed(230, 930)
            {
                return Err(Error::new(
                    E_FAIL,
                    format!("编辑部 {name} 背景、红点或待办屏检查失败"),
                ));
            }
        }
        probe::snapshot(wic, &bitmap, &format!("out/office-v05/{name}.png"))?;
    }
    verify_typing(&stage, &rt, &bitmap, v)?;
    // The unknown state must not resemble an empty list. A title edit with
    // an unchanged count must touch the task screen and no other widget.
    v.pose.state = State::Idle;
    v.scene.island.mode = modules::Sample::Warning;
    v.scene.island.frame = 0;
    stage.office.as_mut().unwrap().tasks = None;
    stage.paint(&rt, 0, true, v)?;
    let changed_only_in_screen = |a: &[u8], b: &[u8]| {
        let mut changes = 0;
        for (i, (x, y)) in a.chunks_exact(4).zip(b.chunks_exact(4)).enumerate() {
            if x != y {
                let (cx, cy) = sample_center(i, 3120, 2080);
                if cy < 70. {
                    continue;
                } // Live clock may cross a minute during the check.
                if !screen::in_content(cx, cy) {
                    return false;
                }
                changes += 1;
            }
        }
        changes > 200
    };
    if !changed_only_in_screen(&empty, &probe::pixels(&bitmap)?) {
        return Err(Error::new(E_FAIL, "未知状态与空任务显示检查失败"));
    }
    probe::snapshot(wic, &bitmap, "out/office-v05/unknown.png")?;
    for title in [
        "准备文稿",
        "整理很长的任务标题用于确认末尾自动省略且不会挤出屏幕",
    ] {
        stage.office.as_mut().unwrap().tasks = Some((1, vec![title.to_owned()]));
        stage.paint(&rt, 0, true, v)?;
        let current = probe::pixels(&bitmap)?;
        if !changed_only_in_screen(&empty, &current) {
            return Err(Error::new(E_FAIL, "同数量标题刷新或组件边界异常"));
        }
        empty = current;
    }
    Ok(())
}
// Exercise the same retained-target path used on the desktop, using demo data.
unsafe fn verify_typing(
    stage: &Stage,
    rt: &ID2D1RenderTarget,
    bitmap: &IWICBitmap,
    mut v: View,
) -> Result<()> {
    use std::io::Write;
    let canvas = stage.office.as_ref().unwrap();
    let mut dialogue = Dialogue::default();
    let mut first = Vec::new();
    let mut film = if std::env::var_os("SHANHE_TYPING_PROOF").is_some() {
        Some(std::io::BufWriter::new(std::fs::File::create(
            "out/office-v05/typing.bgra",
        )?))
    } else {
        None
    };
    for i in 0..36 {
        let old = v.pose;
        v.pose = dialogue.update(State::Work, i as f32 / 15.);
        canvas.paint(stage, rt, v, i != 0 && v.pose.only_paws_changed(old))?;
        if i == 0 {
            first = probe::pixels(bitmap)?;
        }
        if i == 2 {
            let pixels = probe::pixels(bitmap)?;
            let mut count = [0, 0];
            for (idx, (a, b)) in first
                .chunks_exact(4)
                .zip(pixels.chunks_exact(4))
                .enumerate()
            {
                if a != b {
                    match (idx % 3120, idx / 3120) {
                        (1083..=1404, 1163..=1455) => count[0] += 1,
                        (1649..=1970, 1200..=1477) => count[1] += 1,
                        _ => return Err(Error::new(E_FAIL, "打字重绘超出双爪区域")),
                    }
                }
            }
            if count.iter().any(|&n| n < 15000) {
                return Err(Error::new(E_FAIL, "打字动作幅度不足"));
            }
            canvas.paint(stage, rt, v, false)?;
            let full = probe::pixels(bitmap)?;
            if let Some(i) = full.iter().zip(&pixels).position(|(a, b)| a != b) {
                return Err(Error::new(
                    E_FAIL,
                    format!("打字局部绘制与全图不一致 {},{}", i / 4 % 3120, i / 4 / 3120),
                ));
            }
        }
        if i == 5 && probe::pixels(bitmap)? != first {
            return Err(Error::new(E_FAIL, "打字回位残影"));
        }
        if let Some(writer) = film.as_mut() {
            let mut crop = vec![0u8; 1200 * 1100 * 4];
            bitmap.CopyPixels(
                &WICRect {
                    X: 960,
                    Y: 480,
                    Width: 1200,
                    Height: 1100,
                },
                1200 * 4,
                &mut crop,
            )?;
            writer.write_all(&crop)?;
        }
    }
    if let Some(mut writer) = film {
        writer.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn work_starts_with_first_line_and_all_groups_rotate_without_repeats() {
        let mut d = Dialogue::default();
        let mut t = 0.;
        for state in [State::Work, State::Idle, State::Wait, State::Work] {
            let mut current = d.update(state, t);
            if state == State::Work {
                assert_eq!(
                    String::from_utf16(current.line.unwrap().text()).unwrap(),
                    "认真干活呢"
                );
            }
            for _ in 0..32 {
                assert!((18. ..=32.).contains(&(d.next - t)));
                assert_eq!(d.update(state, t).line, current.line);
                t = d.next;
                let next = d.update(state, t);
                assert_ne!(next.line, current.line);
                current = next;
            }
        }
    }

    const SKY_PROOFS: [(&str, u16, bool); 8] = [
        ("morning-clear", 7, false),
        ("morning-rain", 7, true),
        ("day-clear", 12, false),
        ("day-rain", 12, true),
        ("dusk-clear", 18, false),
        ("dusk-rain", 18, true),
        ("night-clear", 21, false),
        ("night-rain", 21, true),
    ];

    #[test]
    fn production_proofs_cover_each_sky_once() {
        let mut seen = [[false; 2]; 4];
        for (name, hour, rainy) in SKY_PROOFS {
            let sky = Sky::at(hour * 60, rainy);
            let period = sky.period as usize;
            let label = ["morning", "day", "dusk", "night"][period];
            let weather = if sky.rainy { "rain" } else { "clear" };
            assert_eq!(name, format!("{label}-{weather}"));
            assert!(!seen[period][sky.rainy as usize], "{name}");
            seen[period][sky.rainy as usize] = true;
        }
        assert_eq!(seen, [[true; 2]; 4]);
    }

    #[test]
    fn speech_on_retained_office_canvas() -> Result<()> {
        let proof_dir = std::env::var_os("SHANHE_OFFICE_PROOF").map(std::path::PathBuf::from);
        if crate::PRODUCTION && proof_dir.is_none() {
            return Ok(());
        }
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let result = (|| -> Result<()> {
                let wic: IWICImagingFactory =
                    CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
                let d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
                let bitmap = wic.CreateBitmap(
                    3120,
                    2080,
                    &GUID_WICPixelFormat32bppPBGRA,
                    WICBitmapCacheOnLoad,
                )?;
                let rt = d.CreateWicBitmapRenderTarget(
                    &bitmap,
                    &D2D1_RENDER_TARGET_PROPERTIES {
                        dpiX: 96.,
                        dpiY: 96.,
                        ..Default::default()
                    },
                )?;
                let canvas = Canvas::bind(&rt, &Art::read(&wic)?)?;
                let brush = rt.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)?;
                let mut view = View::default();
                let mut blank = Vec::new();
                for (name, state, text) in [
                    ("blank", State::Work, " "),
                    ("work", State::Work, "认真干活呢"),
                    ("long", State::Work, "正在整理今日资料"),
                    ("idle", State::Idle, "今天先做哪件？"),
                    ("wait", State::Wait, "等你确认一下"),
                ] {
                    view.pose.state = state;
                    view.pose.line = lines::Line::parse(text);
                    canvas.compose(&rt, &brush, &view, false, false, None)?;
                    if let Some(dir) = &proof_dir {
                        std::fs::create_dir_all(dir)?;
                        view.pose.blink = name == "idle";
                        canvas.compose(&rt, &brush, &view, false, true, None)?;
                        let label = wic.CreateBitmapFromSourceRect(&bitmap, 224, 1315, 1030, 405)?;
                        probe::snapshot(&wic, &label, &dir.join(format!("{name}-title.png")).to_string_lossy())?;
                        if name == "idle" {
                            probe::snapshot(&wic, &bitmap, &dir.join("desktop.png").to_string_lossy())?;
                        }
                    }
                    let bubble = wic.CreateBitmapFromSourceRect(&bitmap, 1100, 211, 824, 270)?;
                    let pixels = probe::pixels(&bubble)?;
                    if name == "blank" {
                        blank = pixels;
                        continue;
                    }
                    if state == State::Work {
                        let mut count = 0;
                        for (i, (a, b)) in pixels
                            .chunks_exact(4)
                            .zip(blank.chunks_exact(4))
                            .enumerate()
                        {
                            if a != b {
                                count += 1;
                                assert!(
                                    (90..780).contains(&(i % 824))
                                        && (68..215).contains(&(i / 824))
                                );
                            }
                        }
                        assert!(count > 1000);
                    }
                    if std::env::var_os("SHANHE_BUBBLE_PROOF").is_some() {
                        std::fs::create_dir_all("out/office-036")?;
                        let proof =
                            wic.CreateBitmapFromSourceRect(&bitmap, 930, 136, 1180, 1360)?;
                        probe::snapshot(&wic, &proof, &format!("out/office-036/{name}.png"))?;
                    }
                }
                if let Some(dir) = &proof_dir {
                    let mut sample = View::default();
                    sample.pose.state = State::Idle;
                    sample.pose.line = lines::Line::parse("今天先做哪件？");
                    for (name, hour, rainy) in SKY_PROOFS {
                        sample.sky = Sky::at(hour * 60, rainy);
                        canvas.compose(&rt, &brush, &sample, false, false, None)?;
                        let path = dir.join(format!("{name}.png"));
                        probe::snapshot(&wic, &bitmap, &path.to_string_lossy())?;
                        if hour == 12 {
                            // The old orange shade and its luminous underside
                            // must both give way to the cool ceiling in daylight.
                            let ceiling =
                                wic.CreateBitmapFromSourceRect(&bitmap, 938, 292, 58, 63)?;
                            let pixels = probe::pixels(&ceiling)?;
                            assert!(
                                pixels
                                    .chunks_exact(4)
                                    .all(|p| p[2] <= p[0].saturating_add(16) && p[1] < 224),
                                "{name}"
                            );
                        }
                    }
                }
                Ok(())
            })();
            CoUninitialize();
            result
        }
    }

    #[cfg(not(feature = "production"))]
    #[test]
    fn office_cache_round_trips_every_layer() -> Result<()> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let result = (|| -> Result<()> {
                let wic: IWICImagingFactory =
                    CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
                let art = Art::read(&wic)?;
                let raw: usize = art
                    .patches
                    .iter()
                    .map(|p| {
                        let r = p.rect;
                        (r.right - r.left) as usize * (r.bottom - r.top) as usize * 4
                    })
                    .sum();
                println!(
                    "office cache: {} layers, {raw} -> {} bytes",
                    art.patches.len(),
                    art.bytes()
                );
                assert!(art.bytes() < raw);
                // Rebuild twice from the same CPU cache, without an HWND,
                // data source, or desktop session.
                let d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
                for _ in 0..2 {
                    let target = wic.CreateBitmap(
                        64,
                        64,
                        &GUID_WICPixelFormat32bppPBGRA,
                        WICBitmapCacheOnLoad,
                    )?;
                    let rt = d.CreateWicBitmapRenderTarget(
                        &target,
                        &D2D1_RENDER_TARGET_PROPERTIES {
                            dpiX: 96.,
                            dpiY: 96.,
                            ..Default::default()
                        },
                    )?;
                    let canvas = Canvas::bind(&rt, &art)?;
                    assert_eq!(canvas.layers.len(), art.patches.len());
                    for (bitmap, bounds) in &canvas.layers {
                        let size = bitmap.GetPixelSize();
                        assert_eq!(size.width, (bounds.right - bounds.left) as u32);
                        assert_eq!(size.height, (bounds.bottom - bounds.top) as u32);
                    }
                }
                Ok(())
            })();
            CoUninitialize();
            result
        }
    }

    #[test]
    fn task_panel_antialiased_edge_uses_physical_pixel_centres() {
        // The first edge pixel that changed from empty to one task at 3120 × 2080.
        let i = 908 * 3120 + 2342;
        let (x, y) = sample_center(i, 3120, 2080);
        assert!(screen::in_content(x, y));
        let (outside_x, outside_y) = sample_center(i - 3, 3120, 2080);
        assert!(!screen::in_content(outside_x, outside_y));
    }

    #[test]
    fn desktop_redraw_depends_on_visible_dot_and_task_titles() {
        let tasks = (4, vec!["任务甲".to_string()]);
        let changed_title = (4, vec!["任务乙".to_string()]);
        let empty = (0, vec![]);
        for count in 1..=100 {
            assert!(!changed(
                Some(count),
                Some(count + 1),
                Some(&tasks),
                Some(&tasks)
            ));
        }
        assert!(!changed(None, Some(0), None, None));
        assert!(changed(None, Some(1), None, None));
        assert!(changed(Some(1), Some(0), None, None));
        assert!(changed(
            Some(1),
            Some(1),
            Some(&tasks),
            Some(&changed_title)
        ));
        assert!(changed(None, None, Some(&empty), None));
        assert!(changed(None, None, None, Some(&empty)));
    }

    #[test]
    fn remount_uses_static_pose_until_visible_and_powered() {
        use crate::policy::Conditions;
        let mut d = Dialogue::default();
        let strike = d.update(State::Work, 2. / 15.);
        let blink = d.update(State::Idle, 7.2);
        let wave = d.update(State::Wait, 8.);
        assert_ne!(strike.paws, [0; 2]);
        assert!(blink.blink);
        for mut c in [
            Conditions {
                battery: true,
                ..Default::default()
            },
            Conditions {
                saving: true,
                ..Default::default()
            },
            Conditions {
                simulate_battery: true,
                ..Default::default()
            },
            Conditions {
                paused: true,
                ..Default::default()
            },
        ] {
            c.high_rate = true;
            for (locked, covered) in [(true, true), (false, true), (false, false)] {
                c.locked = locked;
                c.covered = covered;
                let schedule = c.schedule();
                assert_eq!(
                    schedule,
                    if locked || covered {
                        Schedule::Hidden
                    } else {
                        Schedule::Still
                    }
                );
                assert!(strike.desktop_frame(schedule, true).is_none());
                for pose in [strike, blink, wave] {
                    let still = pose.desktop_frame(schedule, false).unwrap();
                    assert_eq!(still.state, pose.state);
                    assert_eq!(still.line, pose.line);
                    assert_eq!(still.paws, [0; 2]);
                    assert!(!still.blink);
                }
            }
        }
        assert!(strike.desktop_frame(Schedule::Live(15), true) == Some(strike));
        assert!(blink.desktop_frame(Schedule::Live(30), false) == Some(blink));
    }
    #[test]
    fn typing_follows_work_and_freezes_cleanly() {
        let mut d = Dialogue::default();
        let start = d.update(State::Work, 0.);
        let mut strike = d.update(State::Work, 2. / 15.);
        assert!(strike.only_paws_changed(start));
        assert_eq!(strike.paws, [5, 5]);
        strike.freeze();
        assert!(strike == start);
        assert_eq!(d.update(State::Wait, 0.15).paws, [0, 0]);
        assert_eq!(d.update(State::Idle, 0.15).paws, [0, 0]);
        assert!(typing::beat(0.) == typing::beat(2.4));
    }
    #[test]
    fn notebook_edges_follow_scaled_and_centered_artwork() {
        // Include the two reported false positives, the shadow, the title,
        // the binding, and the page edges beside the lower-right corner.
        for (x, y, on_book) in [
            (1050, 975, false),
            (1060, 950, false),
            (1110, 998, false),
            (1490, 850, false),
            (1410, 995, false),
            (1240, 742, true),
            (1400, 778, true),
            (1128, 805, true),
            (1042, 850, true),
            (1100, 948, true),
            (1158, 1014, true),
            (1472, 949, true),
            (1485, 910, true),
        ] {
            for (w, h) in [
                (1536, 1024),
                (1920, 1280),
                (2560, 1536),
                (3072, 2160),
                (3120, 2080),
            ] {
                let scale = (w as f32 / W as f32).min(h as f32 / H as f32);
                let px = |v: i32, span: u32, full: u32| {
                    ((span as f32 - full as f32 * scale) * 0.5 + v as f32 * scale).round() as i32
                };
                assert_eq!(
                    scene_hit(true, w, h, px(x, w, W), px(y, h, H)),
                    on_book.then_some(draw::NOTES),
                    "({x},{y}) at {w}x{h}"
                );
            }
        }
    }

    #[test]
    fn office_hits_ignore_character_and_letterbox() {
        for (x, y, expected) in [
            (360, 750, Some(draw::MAILBOX)),
            (794, 944, Some(draw::MAILBOX)),
            (1250, 130, Some(draw::TASKS)),
            (1490, 199, Some(draw::TASKS)),
            (1230, 420, Some(draw::TASKS)),
            (1070, 120, Some(draw::TASKS)),
            (1528, 560, Some(draw::TASKS)),
            (1490, 645, None),
            (1200, 684, None),
            (1320, 735, Some(draw::NOTES)),
            (1320, 900, Some(draw::NOTES)),
            (750, 410, None),
            (506, 455, None),
            (879, 675, None),
            (746, 173, None),
            (90, 300, None),
        ] {
            assert_eq!(scene_hit(true, W, H, x, y), expected);
            assert_eq!(
                scene_hit(true, W * 2 + 100, H * 2, x * 2 + 50, y * 2),
                expected
            );
        }
        assert_eq!(scene_hit(true, W + 400, H, 100, 950), None);
        assert_eq!(scene_hit(true, W, H + 400, 360, 1250), None);
    }
    #[test]
    fn speech_uses_active_time_and_changes_with_state() {
        let mut d = Dialogue::default();
        let first = d.update(State::Work, 0.);
        assert!(first == d.update(State::Work, 0.));
        assert!(first != d.update(State::Work, 33.));
        assert_eq!(d.update(State::Wait, 33.).state, State::Wait);
    }
}
