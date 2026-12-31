//! Widget content: GDI+ vector drawing into a premultiplied layer, in logical px.
use super::*;
use lists::Click;
use shell::Net;
const PARGB: i32 = 0x000E_200B;
const WHITE: u32 = 0xffffffff;
const SOFT: u32 = 0xb8ffffff;
const FAINT: u32 = 0x30ffffff;
const RED: u32 = 0xffff453a;
const ORANGE: u32 = 0xffff9f0a;
const YELLOW: u32 = 0xffffd60a;
const GREEN: u32 = 0xff30d158;
const BLUE: u32 = 0xff64d2ff;
pub const REGULAR: &str = "Segoe UI";
pub const BOLD: &str = "Segoe UI Semibold";
const LIGHT: &str = "Segoe UI Light";
const ICONS: &str = "Segoe MDL2 Assets";
#[derive(Clone, Copy, PartialEq)]
enum Align {
    Left,
    Center,
    Right,
}
use Align::*;

pub struct Paint {
    pub light: bool, // on light glass: white becomes dark ink
    g: *mut GpGraphics,
    bmp: *mut GpBitmap,
}
impl Drop for Paint {
    fn drop(&mut self) {
        unsafe {
            GdipDeleteGraphics(self.g);
            GdipDisposeImage(self.bmp.cast());
        }
    }
}
pub fn save_png(path: &str, px: &mut [u32], w: i32, h: i32) {
    let png = windows_sys::core::GUID::from_u128(0x557cf406_1a04_11d3_9a73_0000f81ef32e);
    unsafe {
        let mut bmp = null_mut();
        GdipCreateBitmapFromScan0(w, h, w * 4, PARGB, px.as_mut_ptr().cast(), &mut bmp);
        GdipSaveImageToFile(bmp.cast(), wide(path).as_ptr(), &png, null());
        GdipDisposeImage(bmp.cast());
    }
}
impl Paint {
    /// px must outlive the painter; every caller drops it before touching the layer.
    pub fn new(px: &mut [u32], w: i32, h: i32, s: f32, margin: f32) -> Self {
        unsafe {
            let (mut g, mut bmp) = (null_mut(), null_mut());
            GdipCreateBitmapFromScan0(w, h, w * 4, PARGB, px.as_mut_ptr().cast(), &mut bmp);
            GdipGetImageGraphicsContext(bmp.cast(), &mut g);
            GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
            GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
            GdipSetTextRenderingHint(g, TextRenderingHintAntiAlias);
            GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
            GdipScaleWorldTransform(g, s, s, MatrixOrderPrepend);
            GdipTranslateWorldTransform(g, margin, margin, MatrixOrderPrepend);
            Self { g, bmp, light: false }
        }
    }
    fn ink(&self, c: u32) -> u32 {
        if self.light && c & 0xffffff == 0xffffff { c & 0xff000000 | 0x141418 } else { c }
    }
    fn brush(&self, c: u32, f: impl Fn(*mut GpBrush)) {
        unsafe {
            let mut b = null_mut();
            GdipCreateSolidFill(self.ink(c), &mut b);
            f(b.cast());
            GdipDeleteBrush(b.cast());
        }
    }
    fn pen(&self, c: u32, width: f32, f: impl Fn(*mut GpPen)) {
        unsafe {
            let mut p = null_mut();
            GdipCreatePen1(self.ink(c), width, UnitWorld, &mut p);
            GdipSetPenStartCap(p, LineCapRound);
            GdipSetPenEndCap(p, LineCapRound);
            f(p);
            GdipDeletePen(p);
        }
    }
    fn dot(&self, x: f32, y: f32, r: f32, c: u32) {
        self.brush(c, |b| unsafe {
            GdipFillEllipse(self.g, b, x - r, y - r, r * 2., r * 2.);
        });
    }
    fn arc(&self, x: f32, y: f32, r: f32, width: f32, sweep: f32, c: u32) {
        self.pen(c, width, |p| unsafe {
            GdipDrawArc(self.g, p, x - r, y - r, r * 2., r * 2., -90., sweep);
        });
    }
    fn line(&self, a: (f32, f32), b: (f32, f32), width: f32, c: u32) {
        self.pen(c, width, |p| unsafe {
            GdipDrawLine(self.g, p, a.0, a.1, b.0, b.1);
        });
    }
    fn round(&self, x: f32, y: f32, w: f32, h: f32, r: f32, b: *mut GpBrush) {
        self.shape(x, y, w, h, r, |p| unsafe {
            GdipFillPath(self.g, b, p);
        });
    }
    #[allow(clippy::too_many_arguments)]
    fn outline(&self, x: f32, y: f32, w: f32, h: f32, r: f32, width: f32, c: u32) {
        self.pen(c, width, |pen| {
            self.shape(x, y, w, h, r, |p| unsafe {
                GdipDrawPath(self.g, pen, p);
            })
        });
    }
    fn shape(&self, x: f32, y: f32, w: f32, h: f32, r: f32, f: impl Fn(*mut GpPath)) {
        unsafe {
            let (mut p, d) = (null_mut(), r * 2.);
            GdipCreatePath(FillModeAlternate, &mut p);
            GdipAddPathArc(p, x, y, d, d, 180., 90.);
            GdipAddPathArc(p, x + w - d, y, d, d, 270., 90.);
            GdipAddPathArc(p, x + w - d, y + h - d, d, d, 0., 90.);
            GdipAddPathArc(p, x, y + h - d, d, d, 90., 90.);
            GdipClosePathFigure(p);
            f(p);
            GdipDeletePath(p);
        }
    }
    /// Text box: y is the vertical centre of the line, long text gets an ellipsis.
    #[allow(clippy::too_many_arguments)]
    fn text(&self, x: f32, y: f32, w: f32, s: &str, size: f32, face: &str, align: Align, c: u32) {
        unsafe {
            let (mut fam, mut font, mut fmt) = (null_mut(), null_mut(), null_mut());
            if GdipCreateFontFamilyFromName(wide(face).as_ptr(), null_mut(), &mut fam) != 0 {
                GdipGetGenericFontFamilySansSerif(&mut fam);
            }
            GdipCreateFont(fam, size, 0, UnitPixel, &mut font);
            let mut base = null_mut();
            GdipStringFormatGetGenericTypographic(&mut base);
            GdipCloneStringFormat(base, &mut fmt);
            GdipSetStringFormatFlags(fmt, StringFormatFlagsNoWrap);
            GdipSetStringFormatTrimming(fmt, StringTrimmingEllipsisCharacter);
            let near = match align {
                Left => StringAlignmentNear,
                Center => StringAlignmentCenter,
                Right => StringAlignmentFar,
            };
            GdipSetStringFormatAlign(fmt, near);
            GdipSetStringFormatLineAlign(fmt, StringAlignmentCenter);
            let t = wide(s);
            let area = RectF { X: x, Y: y - size, Width: w, Height: size * 2. };
            self.brush(c, |b| {
                GdipDrawString(self.g, t.as_ptr(), t.len() as i32 - 1, font, &area, fmt, b);
            });
            GdipDeleteStringFormat(fmt);
            GdipDeleteFont(font);
            GdipDeleteFontFamily(fam);
        }
    }
    /// Encoded image, cropped to a centred square with rounded corners.
    fn picture(&self, bytes: &[u8], x: f32, y: f32, size: f32, r: f32) -> bool {
        unsafe {
            let stream = SHCreateMemStream(bytes.as_ptr(), bytes.len() as u32);
            if stream.is_null() {
                return false;
            }
            let (mut img, mut tex) = (null_mut(), null_mut());
            let mut ok = false;
            if GdipCreateBitmapFromStream(stream.cast(), &mut img) == 0 {
                let (mut iw, mut ih) = (0, 0);
                GdipGetImageWidth(img.cast(), &mut iw);
                GdipGetImageHeight(img.cast(), &mut ih);
                let side = iw.min(ih) as f32;
                if side > 0. && GdipCreateTexture(img.cast(), WrapModeTileFlipXY, &mut tex) == 0 {
                    let k = size / side;
                    let (ox, oy) = ((iw as f32 - side) / 2., (ih as f32 - side) / 2.);
                    GdipTranslateTextureTransform(tex, x - ox * k, y - oy * k, MatrixOrderPrepend);
                    GdipScaleTextureTransform(tex, k, k, MatrixOrderPrepend);
                    self.round(x, y, size, size, r, tex.cast());
                    GdipDeleteBrush(tex.cast());
                    ok = true;
                }
                GdipDisposeImage(img.cast());
            }
            // IUnknown::Release is the third vtable slot.
            let vtable = *(stream as *mut *const unsafe extern "system" fn(*mut core::ffi::c_void) -> u32);
            (*vtable.add(2))(stream.cast());
            ok
        }
    }

    // ---------- dock ----------
    fn tile(&self, px: &[u32], x: f32, y: f32, size: f32) {
        const N: i32 = shell::TILE;
        unsafe {
            let mut bmp = null_mut();
            GdipCreateBitmapFromScan0(N, N, N * 4, PARGB, px.as_ptr().cast(), &mut bmp);
            GdipDrawImageRect(self.g, bmp.cast(), x, y, size, size);
            GdipDisposeImage(bmp.cast());
        }
    }
    pub fn dock(&self, look: &bar::Look) {
        const MID: f32 = 32.;
        for (spot, x, w) in look.dock().0 {
            let heat = look.warmth(spot);
            // Grows from the middle and lifts off the glass a little.
            let size = w * (1. + 0.13 * heat);
            let (x, y) = (x - (size - w) / 2., MID - size / 2. - 1.5 * heat);
            let (cx, cy, k) = (x + size / 2., y + size / 2., size / 44.);
            let glass = || self.brush(0x2effffff + ((heat * 40.) as u32) * 0x1000000, |b| self.round(x, y, size, size, size * 0.29, b));
            match spot {
                bar::Spot::Start => {
                    glass();
                    for (dx, dy) in [(-1., -1.), (1., -1.), (-1., 1.), (1., 1.)] {
                        let (px, py) = (cx + dx * 5.4 * k - 4.5 * k, cy + dy * 5.4 * k - 4.5 * k);
                        self.brush(WHITE, |b| self.round(px, py, 9. * k, 9. * k, 2.2 * k, b));
                    }
                }
                bar::Spot::App(i) => {
                    if i == 0 {
                        let left = x + (size - w) / 2. - w * 0.2 - 0.5;
                        self.line((left, 20.), (left, 44.), 1., 0x50ffffff);
                    }
                    let p = &look.programs[i];
                    self.tile(&p.tile, x, y, size);
                    if p.windows.contains(&look.active) {
                        self.brush(WHITE, |b| self.round(cx - 7., 58.2, 14., 3.2, 1.6, b));
                    } else if !p.windows.is_empty() {
                        self.dot(cx, 59.8, 1.7, 0xb0ffffff);
                    }
                }
                _ => (),
            }
        }
    }
    /// Previous, play or pause, next.
    fn transport(&self, hit: control::Hit, cx: f32, cy: f32, playing: bool) {
        match (hit, playing) {
            (control::Hit::Previous, _) => self.triangles(cx, cy, -1.),
            (control::Hit::Next, _) => self.triangles(cx, cy, 1.),
            (_, true) => self.brush(WHITE, |b| {
                self.round(cx - 8., cy - 10., 5.5, 20., 1.8, b);
                self.round(cx + 2.5, cy - 10., 5.5, 20., 1.8, b);
            }),
            _ => self.triangle(cx - 6., cy, 17., 11., 1.),
        }
    }
    /// Five bars around the height y, dots at rest.
    fn wave(&self, x: f32, y: f32, high: f32, wave: &music::Wave, c: [u32; 2]) {
        for (i, v) in wave.iter().enumerate() {
            let h = 3.4 + (high - 3.4) * v;
            let c = lens::mix(c[0], c[1], i as f32 / (music::BARS - 1) as f32);
            self.brush(c, |b| self.round(x + i as f32 * 5.8, y - h / 2., 3.2, h, 1.6, b));
        }
    }
    fn art(&self, m: &MediaInfo, x: f32, y: f32, size: f32) {
        if m.tile.is_empty() {
            self.brush(0x24ffffff, |b| self.round(x, y, size, size, size * 0.22, b));
            self.text(x, y + size / 2., size, "\u{E8D6}", size * 0.4, ICONS, Center, SOFT);
        } else {
            self.tile(&m.tile, x, y, size);
        }
    }
    /// The colours of the cover, or of what is behind the glass if there is none.
    fn colours(&self, m: &MediaInfo, behind: u32) -> [u32; 2] {
        lens::shades(m.colours.unwrap_or([behind; 2]), self.light)
    }
    /// Hands over what is drawn so far, for reading the pixels in between.
    pub fn flush(&self) {
        unsafe { GdipFlush(self.g, FlushIntentionSync) };
    }
    /// The tile at the end of the dock: the wave, or the volume while it changes.
    pub fn music(&self, look: &bar::Look) {
        let Some(m) = &look.media else { return };
        let Some((_, x, w)) = look.dock().0.pop() else { return };
        let heat = look.warmth(bar::Spot::Music);
        let size = w * (1. + 0.13 * heat);
        let (left, top) = (x - (size - w) / 2., 32. - size / 2. - 1.5 * heat);
        let (cx, cy, k) = (left + size / 2., top + size / 2., size / 44.);
        let colours = self.colours(m, look.tint);
        let edge = x - w * 0.2 - 0.5;
        self.line((edge, 20.), (edge, 44.), 1., 0x50ffffff);
        self.brush(0x2effffff + ((heat * 40.) as u32) * 0x1000000, |b| self.round(left, top, size, size, size * 0.29, b));
        if let Some((v, muted)) = look.level {
            let (a, long) = (left + 9. * k, size - 18. * k);
            if muted {
                self.text(left, cy - 5. * k, size, MUTED, 15. * k, ICONS, Center, WHITE);
            } else {
                self.text(left, cy - 5. * k, size, &format!("{:.0}", v * 100.), 15. * k, BOLD, Center, WHITE);
            }
            self.line((a, cy + 11. * k), (a + long, cy + 11. * k), 4. * k, FAINT);
            if v > 0. {
                self.line((a, cy + 11. * k), (a + long * v, cy + 11. * k), 4. * k, if muted { SOFT } else { colours[0] });
            }
            return;
        }
        self.wave(cx - 13.2, cy, 26. * k, &look.wave, if m.playing { colours } else { [SOFT; 2] });
    }
    pub fn player(&self, p: &music::Player) {
        use control::{Hit, PAD, WIDTH};
        let Some(m) = &p.media else { return };
        let (left, top) = (PAD + 4., PAD + 4.);
        let colours = self.colours(m, p.sheet.tint());
        let tint = colours[0];
        self.art(m, left, top, music::ART);
        let x = left + music::ART + 14.;
        let room = WIDTH - PAD - 4. - x;
        self.text(x, top + 16., room, &m.title, 16., BOLD, Left, WHITE);
        self.text(x, top + 38., room, &m.artist, 13., REGULAR, Left, SOFT);
        self.wave(x + 1., top + 68., 24., &p.wave, if m.playing { colours } else { [SOFT; 2] });
        if let Some((now, then)) = p.lines() {
            self.text(left, top + music::ART + 26., WIDTH - left * 2., &now, 15., BOLD, Center, WHITE);
            self.text(left, top + music::ART + 47., WIDTH - left * 2., &then, 12.5, REGULAR, Center, SOFT);
        }
        for (hit, (x, y, w, h)) in music::layout(p.lyrics) {
            let (hot, cx, cy) = (p.hover == Some(hit), x + w / 2., y + h / 2.);
            if hit == Hit::Loud {
                let v = p.volume();
                let on = hot || p.dragging(hit);
                self.text(x - 30., cy, 22., speaker(v.unwrap_or(0.)), 13., ICONS, Center, if v.is_some() { WHITE } else { SOFT });
                self.line((x, cy), (x + w, cy), if on { 6. } else { 4. }, FAINT);
                if let Some(v) = v.filter(|v| *v > 0. || on) {
                    self.line((x, cy), (x + w * v, cy), if on { 6. } else { 4. }, tint);
                    if on {
                        self.dot(x + w * v, cy, 6.5, SNOW);
                    }
                }
            } else if hit != Hit::Seek {
                if hot {
                    self.brush(0x22ffffff, |b| self.round(x, y, w, h, 16., b));
                }
                self.transport(hit, cx, cy, m.playing);
            } else if m.length > 0. {
                let at = p.position();
                let end = x + w * (at / m.length) as f32;
                let thick = if hot || p.dragging(hit) { 6. } else { 4. };
                self.line((x, cy), (x + w, cy), thick, FAINT);
                self.line((x, cy), (end, cy), thick, tint);
                if hot || p.dragging(hit) {
                    self.dot(end, cy, 6.5, SNOW);
                }
                self.text(x, cy + 17., 80., &clock(at), 11., REGULAR, Left, SOFT);
                self.text(x + w - 80., cy + 17., 80., &format!("-{}", clock(m.length - at)), 11., REGULAR, Right, SOFT);
            }
        }
    }
    pub fn status(&self, look: &bar::Look) {
        const MID: f32 = 32.;
        for (spot, x, w) in look.status().0 {
            let heat = look.warmth(spot);
            if heat > 0. {
                self.brush(((heat * 44.) as u32) << 24 | 0xffffff, |b| self.round(x, 11., w, 42., 13., b));
            }
            let glyph = |s: &str, c: u32| self.text(x, MID, w, s, 16., ICONS, Center, c);
            match spot {
                bar::Spot::More => self.text(x, MID, w, "\u{E70E}", 11., ICONS, Center, WHITE),
                bar::Spot::Language => self.text(x, MID, w, &look.language, 13., BOLD, Center, WHITE),
                bar::Spot::Network => match look.net {
                    Net::Off => glyph("\u{EB55}", SOFT),
                    Net::Wire => glyph("\u{E839}", WHITE),
                    Net::Wifi(bars) => {
                        let (cx, cy) = (x + w / 2., MID + 5.);
                        self.dot(cx, cy, 1.9, WHITE);
                        for (r, need) in [(5.4, 2), (9.6, 3), (13.8, 4)] {
                            let c = if bars >= need { WHITE } else { 0x55ffffff };
                            self.pen(c, 2.3, |p| unsafe {
                                GdipDrawArc(self.g, p, cx - r, cy - r, r * 2., r * 2., -132., 84.);
                            });
                        }
                    }
                },
                bar::Spot::Volume => match look.volume {
                    Some((v, false)) => glyph(speaker(v), WHITE),
                    _ => glyph(MUTED, SOFT),
                },
                bar::Spot::Battery => {
                    let Some((level, charging)) = look.battery else { continue };
                    let (left, top, long) = (x + 6.5, MID - 6.5, 28.);
                    self.brush(0x66ffffff, |b| {
                        self.round(left, top, long, 13., 4.2, b);
                        self.round(left + long + 1., MID - 2.2, 1.8, 4.4, 0.9, b);
                    });
                    let c = if charging { GREEN } else if level <= 0.2 { RED } else { WHITE };
                    self.brush(c, |b| self.round(left, top, (long * level).max(8.4), 13., 4.2, b));
                    let ink = if c == RED || self.light && c == WHITE { SNOW } else { 0xff1c1c1e };
                    self.text(left, MID - 0.3, long, &format!("{:.0}", level * 100.), 10., "Segoe UI Bold", Center, ink);
                }
                bar::Spot::Clock => {
                    self.text(x, 23.5, w, &look.time, 16., BOLD, Center, WHITE);
                    self.text(x, 41.5, w, &look.date, 11., REGULAR, Center, 0xd8ffffff);
                }
                bar::Spot::Center => glyph("\u{E91C}", WHITE),
                _ => (),
            }
        }
    }
    /// Icon and number of a slider. White reads on the drop too: the glass dims what is bright.
    pub fn slider(&self, (x, y, w, h): control::Area, v: f32, what: usize, muted: bool) {
        let up = h > w;
        let icon = if what == 1 { "\u{E706}" } else if muted { MUTED } else { speaker(v) };
        let (ix, iy, nx, ny) = if up { (x, y + h - 24., x, y + 22.) } else { (x, y + h / 2., x + w - 48., y + h / 2.) };
        self.text(ix, iy, if up { w } else { 46. }, icon, 18., ICONS, Center, WHITE);
        self.text(nx, ny, if up { w } else { 40. }, &format!("{:.0}", v * 100.), 13., BOLD, Center, WHITE);
    }
    /// What lies in the panel under its drops of glass.
    pub fn under(&self, all: &[(control::Hit, control::Area)], high: f32, dark: bool) {
        if !self.light {
            self.brush(if dark { 0x4014141a } else { 0x1814141a }, |b| self.round(0., 0., control::WIDTH, high, 28., b));
        }
        for (hit, (x, y, w, h)) in all {
            if matches!(hit, control::Hit::Volume | control::Hit::Bright) {
                self.brush(if self.light { 0x20000000 } else { 0x38000000 }, |b| self.round(*x, *y, *w, *h, h / 2. - 0.1, b));
                self.outline(x + 0.5, y + 0.5, w - 1., h - 1., h / 2. - 0.6, 1., 0x30ffffff);
            }
        }
    }
    pub fn pill(&self, w: f32, h: f32, time: &str) {
        self.brush(0x50ffffff, |b| self.round(0., 0., w, h, h / 2. - 0.1, b));
        self.brush(0xb01a1a20, |b| self.round(1., 1., w - 2., h - 2., h / 2. - 1.1, b));
        self.text(0., h / 2., w, time, 15., BOLD, Center, WHITE);
    }
    pub fn centre(&self, c: &control::Centre) {
        use control::*;
        for (hit, area) in c.layout().0 {
            let (mut x, y, w, h) = area;
            if let Hit::Item(i) | Hit::Pill(i) = hit {
                let aside = c.slid(i);
                if aside != 0. {
                    unsafe { GdipSetClipRect(self.g, PAD + 4., y, INNER - 8., h, CombineModeReplace) };
                    if let Hit::Item(_) = hit {
                        // What it uncovers.
                        let (long, right) = (aside.abs().min(w) - 8., x + w);
                        let left = if aside < 0. { right - long } else { x };
                        if long > 12. {
                            self.brush(if far(aside) { RED } else { 0xb0ff453a }, |b| self.round(left, y + 4., long, h - 8., 11.9_f32.min(long / 2.), b));
                        }
                        if long > 34. {
                            self.text(left, y + h / 2., long, "\u{E74D}", 15., ICONS, Center, SNOW);
                        }
                    }
                    x += aside;
                }
            }
            let hot = c.hover == Some(hit);
            let (cx, cy) = (x + w / 2., y + h / 2.);
            let glow = |r: f32| {
                if hot {
                    self.brush(0x22ffffff, |b| self.round(x, y, w, h, r, b));
                }
            };
            match hit {
                Hit::Switch(k) => {
                    let on = c.now.on[k] == Some(true);
                    let fill = if on { [0xff0a84ff, 0xff0a84ff, ORANGE][k] } else if hot { 0x50ffffff } else { 0x38ffffff };
                    self.dot(cx, cy, 17., fill);
                    self.text(x, cy, w, ["\u{E701}", "\u{E702}", "\u{E708}"][k], 16., ICONS, Center, if on { SNOW } else { WHITE });
                }
                Hit::More(k) => {
                    glow(12.);
                    let name = ["Wi-Fi", "Bluetooth", tr("Night light", "Ночной свет")][k];
                    let on = c.now.on[k] == Some(true);
                    let state = match k {
                        0 if on && !c.now.network.is_empty() => &c.now.network,
                        _ if on => tr("On", "Вкл."),
                        _ => tr("Off", "Выкл."),
                    };
                    self.text(x + 3., y + 15., w - 5., name, 13., BOLD, Left, WHITE);
                    self.text(x + 3., y + 30., w - 5., state, 11., REGULAR, Left, SOFT);
                }
                Hit::Previous | Hit::Next | Hit::Toggle => {
                    glow(14.);
                    self.transport(hit, cx, cy, c.media.as_ref().is_some_and(|m| m.playing));
                    if hit == Hit::Previous {
                        // The card's words, placed by its first button.
                        let (left, top, room) = (x, y - 100., 132.);
                        let m = c.media.as_ref();
                        if !m.is_some_and(|m| self.picture(&m.art, left, top + 12., 44., 10.)) {
                            self.brush(0x24ffffff, |b| self.round(left, top + 12., 44., 44., 10., b));
                            self.text(left, top + 34., 44., "\u{E8D6}", 18., ICONS, Center, SOFT);
                        }
                        let title = m.map_or(tr("Nothing playing", "Ничего не играет"), |m| &m.title);
                        self.text(left, top + 70., room, title, 13., BOLD, Left, WHITE);
                        self.text(left, top + 87., room, m.map_or("", |m| &m.artist), 11., REGULAR, Left, SOFT);
                    }
                }
                Hit::Volume => self.slider(area, c.shown[0], 0, c.now.volume.is_some_and(|v| v.1)),
                Hit::Bright => self.slider(area, c.shown[1], 1, false),
                Hit::Nothing | Hit::Mute | Hit::Seek | Hit::Loud => (),
                Hit::Windows | Hit::Custom => {
                    let name = if hit == Hit::Custom { tr("Customize", "Настроить") } else { tr("Windows settings", "Параметры Windows") };
                    self.text(x + 4., cy, w - 8., name, 12.5, BOLD, Center, WHITE);
                }
                Hit::Back => {
                    glow(12.);
                    self.text(x, cy, 32., "\u{E76B}", 13., ICONS, Center, WHITE);
                    let name = match c.page {
                        Page::Wifi => "Wi-Fi".into(),
                        Page::Blue => "Bluetooth".into(),
                        Page::Tray => tr("Hidden icons", "Скрытые значки").into(),
                        Page::Lang => tr("Language", "Язык").into(),
                        Page::News => tr("Notifications", "Уведомления").into(),
                        Page::Date => month_name(c.month),
                        _ => tr("Settings", "Настройки").into(),
                    };
                    self.text(x + 32., cy, w - 32., &name, 15., BOLD, Left, WHITE);
                    if c.page == Page::Date {
                        self.month(c.month, y + 40.);
                    } else if c.rows.is_empty() && c.page != Page::Custom {
                        let none = match c.page {
                            Page::Wifi if c.now.on[0] == Some(false) => tr("Wi-Fi is off", "Wi-Fi выключен"),
                            Page::Blue if c.now.on[1] == Some(false) => tr("Bluetooth is off", "Bluetooth выключен"),
                            Page::Wifi | Page::Blue => tr("Looking…", "Поиск…"),
                            Page::News => tr("Nothing new", "Новых нет"),
                            _ => tr("Nothing here", "Пусто"),
                        };
                        self.text(PAD, y + 72., WIDTH - PAD * 2., none, 13., REGULAR, Center, SOFT);
                    }
                }
                Hit::Turn(by) => {
                    glow(12.);
                    self.text(x, cy, w, if by < 0 { "\u{E70E}" } else { "\u{E70D}" }, 12., ICONS, Center, WHITE);
                }
                Hit::Link(n) => {
                    let l = c.links()[n];
                    self.text(x + 4., cy, w - 8., tr(l.0, l.1), 12.5, BOLD, Center, WHITE);
                }
                Hit::Flip => match c.flip() {
                    Some(k) => {
                        let on = c.now.on[k] == Some(true);
                        self.brush(if on { GREEN } else { 0x48ffffff }, |b| self.round(x, y, w, h, 11.9, b));
                        self.dot(if on { x + 30. } else { x + 12. }, cy, 10., SNOW);
                    }
                    None => {
                        self.brush(if hot { 0x50ffffff } else { 0x30ffffff }, |b| self.round(x, y, w, h, 11.9, b));
                        self.text(x, cy, w, tr("Clear", "Очистить"), 12., BOLD, Center, WHITE);
                    }
                },
                Hit::Pill(_) => {
                    self.brush(if hot { 0x58ffffff } else { 0x34ffffff }, |b| self.round(x, y, w, h, 13.9, b));
                    if c.page == Page::News {
                        self.text(x, cy, w, "\u{E711}", 10., ICONS, Center, WHITE);
                    } else {
                        self.text(x, cy, w, tr("Disconnect", "Отключить"), 12., BOLD, Center, WHITE);
                    }
                }
                Hit::Item(i) if c.page == Page::Tray => {
                    glow(12.);
                    let r = &c.rows[i];
                    if r.tile.is_empty() {
                        self.text(x, y + 23., w, "\u{E71D}", 20., ICONS, Center, WHITE);
                    } else {
                        self.tile(&r.tile, cx - 14., y + 9., 28.);
                    }
                    self.text(x + 3., y + 52., w - 6., &r.name, 10., REGULAR, Center, SOFT);
                }
                Hit::Item(i) => {
                    let r = &c.rows[i];
                    if i > c.top {
                        self.line((x + 50., y), (x + w - 6., y), 1., 0x18ffffff);
                    }
                    if r.click != Click::Nothing || c.page == Page::News {
                        glow(12.);
                    }
                    if r.tile.is_empty() {
                        self.dot(x + 25., cy, 16., if r.on { 0xff0a84ff } else { 0x30ffffff });
                        let ink = if r.on { SNOW } else { WHITE };
                        if c.page == Page::Lang {
                            self.text(x + 5., cy, 40., r.id.split(' ').nth(1).unwrap_or_default(), 12., BOLD, Center, ink);
                        } else {
                            self.text(x + 5., cy, 40., r.glyph, 15., ICONS, Center, ink);
                        }
                    } else {
                        self.tile(&r.tile, x + 9., cy - 16., 32.);
                    }
                    let room = w - 58. - c.pill(i).map_or(0., |p| p + 10.);
                    self.text(x + 52., cy - 8.5, room, &r.name, 13.5, BOLD, Left, WHITE);
                    match c.asking.as_ref().filter(|a| a.0 == r.id) {
                        Some((_, text)) => {
                            self.brush(0x40000000, |b| self.round(x + 48., cy + 0.5, w - 56., 19., 7., b));
                            let (s, ink) = if text.is_empty() { (tr("Password, then Enter", "Пароль, затем Enter").into(), 0xa0ffffff) } else { ("●".repeat(text.chars().count().min(26)), WHITE) };
                            self.text(x + 55., cy + 9.5, w - 70., &format!("{s}|"), 11., REGULAR, Left, ink);
                        }
                        None => self.text(x + 52., cy + 9.5, room, &r.note, 11.5, REGULAR, Left, SOFT),
                    }
                }
                Hit::Row(i) => {
                    let s = &SETTINGS[i];
                    if i > 0 {
                        self.line((x + 6., y), (x + w - 6., y), 1., 0x18ffffff);
                    }
                    self.text(x + 8., cy, if s.choices.is_empty() { w - 66. } else { w - 180. }, tr(s.name.0, s.name.1), 13., REGULAR, Left, WHITE);
                    if s.choices.is_empty() {
                        let on = c.prefs[i] == 1;
                        let left = x + w - 48.;
                        self.brush(if on { GREEN } else { 0x48ffffff }, |b| self.round(left, cy - 12., 42., 24., 11.9, b));
                        self.dot(if on { left + 30. } else { left + 12. }, cy, 10., SNOW);
                    } else {
                        self.brush(0x24ffffff, |b| self.round(x + w - 168., y + 4., 162., h - 8., 9., b));
                    }
                }
                Hit::Choice(i, n) => {
                    if c.prefs[i] as usize == n {
                        self.brush(0x60ffffff, |b| self.round(x + 2., y + 2., w - 4., h - 4., 7.5, b));
                    } else {
                        glow(7.5);
                    }
                    let name = SETTINGS[i].choices[n];
                    self.text(x, cy, w, tr(name.0, name.1), 12., BOLD, Center, WHITE);
                }
            }
            unsafe { GdipResetClip(self.g) };
        }
    }
    /// A shade over the glass keeps small names readable on any page.
    pub fn veil(&self) {
        if !self.light {
            self.brush(0x4014141a, |b| self.round(0., 0., start::WIDTH, start::HEIGHT, 34., b));
        }
    }
    /// One row of programs, on a picture of its own.
    pub fn row(&self, p: &start::Panel, row: usize) {
        use start::*;
        for (n, &i) in p.list.iter().skip(row * COLUMNS).take(COLUMNS).enumerate() {
            let (app, x, y) = (&p.apps[i], PAD + n as f32 * CELL.0, 0.);
            let left = x + (CELL.0 - 52.) / 2.;
            if app.tile.is_empty() {
                self.brush(0x20ffffff, |b| self.round(left, y + 9., 52., 52., 15., b));
            } else {
                self.tile(&app.tile, left, y + 9., 52.);
            }
            self.text(x + 6., y + 75., CELL.0 - 12., &app.name, 12., REGULAR, Center, WHITE);
        }
    }
    pub fn start(&self, p: &start::Panel) {
        use start::*;
        self.brush(0x26ffffff, |b| self.round(PAD, 20., WIDTH - PAD * 2., 40., 14., b));
        self.arc(PAD + 20., 39., 5.6, 1.8, 360., SOFT);
        self.line((PAD + 24.3, 43.3), (PAD + 28., 47.), 1.9, SOFT);
        let (left, room) = (PAD + 42., WIDTH - PAD * 2. - 60.);
        // Spaces at the end are not measured on their own.
        let long = |s: &str| measure(&format!("{s}|"), 15., REGULAR) - measure("|", 15., REGULAR);
        let mut query = &*p.query;
        while long(query) > room {
            query = &query[query.chars().next().map_or(0, char::len_utf8)..]; // keep the end in view
        }
        if query.is_empty() {
            self.text(left, 39.5, room, tr("Search programs and files", "Поиск программ и файлов"), 15., REGULAR, Left, SOFT);
        } else {
            self.text(left, 39.5, room + 12., query, 15., REGULAR, Left, WHITE);
        }
        if let Some(lit) = p.caret {
            self.outline(PAD, 20., WIDTH - PAD * 2., 40., 14., 1.6, 0xc064d2ff);
            if lit {
                let x = left - 1.5 + long(query) + if query.is_empty() { 0. } else { 2. };
                self.line((x, 31.), (x, 49.), 1.8, BLUE);
            }
        }
        if p.list.is_empty() {
            let (a, b) = if p.apps.is_empty() {
                (tr("Reading the list of programs…", "Читаю список программ…"), "")
            } else {
                (tr("No such program", "Такой программы нет"), tr("Press Enter to look among files", "Нажмите Enter, чтобы искать среди файлов"))
            };
            self.text(PAD, 240., WIDTH - PAD * 2., a, 17., BOLD, Center, WHITE);
            self.text(PAD, 266., WIDTH - PAD * 2., b, 13., REGULAR, Center, SOFT);
        }
        // Behind the program under the mouse and the one Enter starts; the rows come over it.
        unsafe { GdipSetClipRect(self.g, 0., TOP, WIDTH, CELL.1 * ROWS as f32, CombineModeReplace) };
        let glow = |n: usize, c: u32| {
            let (x, y) = (PAD + (n % COLUMNS) as f32 * CELL.0, TOP + ((n / COLUMNS) as f32 - p.seat) * CELL.1);
            self.brush(c, |b| self.round(x + 3., y + 1., CELL.0 - 6., CELL.1 - 4., 18., b));
        };
        match p.hover {
            Hit::App(n) => glow(n, 0x2affffff),
            _ if !p.query.is_empty() && !p.list.is_empty() => glow(p.pick, 0x20ffffff),
            _ => (),
        }
        unsafe { GdipResetClip(self.g) };
        if p.rows() > ROWS {
            let (all, long) = (CELL.1 * ROWS as f32 - 16., ROWS as f32 / p.rows() as f32);
            let bar = (all * long).max(24.);
            let y = TOP + 8. + (all - bar) * p.seat / (p.rows() - ROWS) as f32;
            self.brush(0x60ffffff, |b| self.round(WIDTH - 13., y, 4., bar, 2., b));
        }
        let low = HEIGHT - 32.;
        let name = if public() { "User".into() } else { std::env::var("USERNAME").unwrap_or_default() };
        self.brush(0x30ffffff, |b| self.round(PAD + 4., low - 15., 30., 30., 15., b));
        self.text(PAD + 4., low, 30., "\u{E77B}", 14., ICONS, Center, WHITE);
        self.text(PAD + 44., low - 0.5, 300., &name, 14., BOLD, Left, WHITE);
        for (hit, x, glyph) in [(Hit::Settings, WIDTH - 84., "\u{E713}"), (Hit::Power, WIDTH - 42., "\u{E7E8}")] {
            let c = if p.hover == hit { 0x40ffffff } else { 0x1cffffff };
            self.dot(x, low, 17., c);
            self.text(x - 17., low, 34., glyph, 15., ICONS, Center, WHITE);
        }
    }
    /// The label of a player: the song and its keys.
    pub fn keys(&self, s: &str, w: f32, h: f32, playing: bool, hover: Option<control::Hit>) {
        let keys = bar::keys_at(w);
        self.text(18., h / 2. - 0.5, keys[0].1 - 26., s, 13., BOLD, Left, WHITE);
        for (hit, x) in keys {
            if hover == Some(hit) {
                self.brush(0x30ffffff, |b| self.round(x, 4., bar::KEY, h - 8., (h - 8.) / 2. - 0.1, b));
            }
            self.transport(hit, x + bar::KEY / 2., h / 2., playing);
        }
    }
    pub fn label(&self, s: &str, w: f32, h: f32) {
        self.text(12., h / 2. - 0.5, w - 24., s, 13., BOLD, Center, WHITE);
    }

    pub fn clock(&self, d: &Data) {
        const C: f32 = SMALL / 2.;
        self.dot(C, C, 66., 0x1cffffff);
        let at = |turn: f32, r: f32| {
            let a = turn * 2. * PI;
            (C + a.sin() * r, C - a.cos() * r)
        };
        for i in 0..60 {
            if i % 5 != 0 {
                let p = at(i as f32 / 60., 62.);
                self.dot(p.0, p.1, 0.6, 0x80ffffff);
            }
        }
        for n in 1..=12 {
            let (x, y) = at(n as f32 / 12., 54.);
            self.text(x - 12., y, 24., &n.to_string(), 13., BOLD, Center, WHITE);
        }
        let s = d.now.wSecond as f32;
        let m = d.now.wMinute as f32 + s / 60.;
        let h = d.now.wHour as f32 % 12. + m / 60.;
        for (turn, len) in [(h / 12., 30.), (m / 60., 45.)] {
            self.line((C, C), at(turn, len), 1.8, WHITE);
            self.line(at(turn, 11.), at(turn, len), 4.6, WHITE);
        }
        self.dot(C, C, 3.4, WHITE);
        self.line(at(s / 60. + 0.5, 11.), at(s / 60., 58.), 1.4, ORANGE);
        self.dot(C, C, 2.3, ORANGE);
        self.dot(C, C, 1., 0xff202020);
    }

    pub fn weather(&self, d: &Data) {
        if let Some(text) = &d.editing {
            self.text(16., 30., 126., tr("City", "Город"), 15., BOLD, Left, WHITE);
            self.brush(0x40000000, |b| self.round(12., 58., 134., 32., 11., b));
            // Keep the end of a long name in view.
            let n = text.chars().count().saturating_sub(15);
            let tail: String = text.chars().skip(n).collect();
            self.text(21., 74., 120., &format!("{tail}|"), 14., REGULAR, Left, WHITE);
            self.text(16., 124., 130., tr("Enter to save", "Enter — сохранить"), 12., REGULAR, Left, SOFT);
            return;
        }
        let Some(place) = &d.place else {
            self.sky(2, true, 36., 40.);
            self.text(16., 100., 130., tr("Weather", "Погода"), 17., BOLD, Left, WHITE);
            self.text(16., 124., 130., tr("Click to set city", "Выберите город"), 13., REGULAR, Left, SOFT);
            return;
        };
        self.text(16., 25., 126., &place.name, 15., BOLD, Left, WHITE);
        let Some(w) = &d.weather else {
            let t = if d.weather_error {
                tr("Unavailable", "Нет данных")
            } else {
                tr("Loading…", "Загрузка…")
            };
            self.text(16., 124., 130., t, 13., REGULAR, Left, SOFT);
            return;
        };
        self.text(14., 60., 90., &format!("{:.0}°", w.now), 46., LIGHT, Left, WHITE);
        self.sky(w.code, w.day, 124., 60.);
        self.text(16., 109., 130., describe(w.code), 13., BOLD, Left, WHITE);
        let range = format!("↑{:.0}°  ↓{:.0}°", w.high, w.low);
        self.text(16., 129., 130., &range, 13., REGULAR, Left, SOFT);
    }
    /// Weather pictogram for a WMO code, about 36 px wide.
    fn sky(&self, code: u32, day: bool, x: f32, y: f32) {
        let clear = code <= 1;
        if clear || code == 2 {
            let (sx, sy, r) = if clear { (x, y, 9.) } else { (x + 6., y - 7., 7.) };
            if day {
                self.dot(sx, sy, r, YELLOW);
                for i in 0..8 {
                    let a = i as f32 * PI / 4.;
                    let p = |k: f32| (sx + a.cos() * k, sy + a.sin() * k);
                    self.line(p(r + 4.), p(r + 7.), 2., YELLOW);
                }
            } else {
                // A crescent: a disc minus an equal one shifted 0.75 r to the upper right.
                self.brush(0xfff2ecd0, |b| unsafe {
                    let mut p = null_mut();
                    GdipCreatePath(FillModeAlternate, &mut p);
                    let (r, half) = (r + 3., 68.); // half = acos(0.75 / 2), degrees
                    let e = r * 0.75 * 0.5f32.sqrt();
                    GdipAddPathArc(p, sx - r, sy - r, r * 2., r * 2., half - 45., 360. - half * 2.);
                    GdipAddPathArc(p, sx - r + e, sy - r - e, r * 2., r * 2., 135. + half, -half * 2.);
                    GdipClosePathFigure(p);
                    GdipFillPath(self.g, b, p);
                    GdipDeletePath(p);
                });
            }
        }
        if clear {
            return;
        }
        let wet = code >= 45;
        let y = if wet { y - 5. } else { y + 3. };
        self.dot(x - 3., y - 3., 9.5, WHITE);
        self.dot(x + 8., y + 1., 6.5, WHITE);
        self.brush(WHITE, |b| self.round(x - 17., y - 1., 32., 11., 5.5, b));
        for i in -1..=1 {
            let px = x + i as f32 * 9.;
            match code {
                45..=48 => self.line((x - 13., y + 17. + i as f32 * 2.5), (x + 11., y + 17. + i as f32 * 2.5), 1.2, SOFT),
                71..=77 | 85 | 86 => self.dot(px, y + 18. + (i & 1) as f32 * 3., 2., WHITE),
                95.. if i == 0 => {
                    self.line((x + 2., y + 12.), (x - 3., y + 19.), 2.2, YELLOW);
                    self.line((x - 3., y + 19.), (x + 3., y + 19.), 2.2, YELLOW);
                    self.line((x + 3., y + 19.), (x - 2., y + 26.), 2.2, YELLOW);
                }
                51.. => self.line((px + 1., y + 15.), (px - 2., y + 22.), 2.2, BLUE),
                _ => (),
            }
        }
    }

    pub fn media(&self, d: &Data) {
        const ART: f32 = 126.;
        let m = d.media.as_ref();
        if !m.is_some_and(|m| self.picture(&m.art, 16., 16., ART, 20.)) {
            self.brush(0x24ffffff, |b| self.round(16., 16., ART, ART, 20., b));
            self.text(16., 79., ART, "\u{E8D6}", 44., ICONS, Center, SOFT);
        }
        let Some(m) = m else {
            self.text(160., 68., 158., tr("Nothing playing", "Ничего не играет"), 16., BOLD, Left, WHITE);
            self.text(160., 90., 158., tr("Start some music", "Включите музыку"), 13., REGULAR, Left, SOFT);
            return;
        };
        self.text(160., 32., 158., &m.title, 16., BOLD, Left, WHITE);
        self.text(160., 53., 158., &m.artist, 13., REGULAR, Left, SOFT);
        if m.length > 0. {
            let pos = m.position().clamp(0., m.length);
            let end = 162. + 154. * (pos / m.length) as f32;
            self.line((162., 77.), (316., 77.), 4., FAINT);
            self.line((162., 77.), (end, 77.), 4., WHITE);
            self.text(160., 92., 70., &clock(pos), 11., REGULAR, Left, SOFT);
            self.text(248., 92., 70., &format!("-{}", clock(m.length - pos)), 11., REGULAR, Right, SOFT);
        }
        // Solid transport glyphs as in iOS; the hit zones are in App::click.
        self.triangles(188., 124., -1.);
        self.triangles(286., 124., 1.);
        if m.playing {
            self.brush(WHITE, |b| {
                self.round(228.5, 113., 6., 22., 2., b);
                self.round(239.5, 113., 6., 22., 2., b);
            });
        } else {
            self.triangle(229., 124., 19., 12., 1.);
        }
    }
    fn triangles(&self, x: f32, y: f32, dir: f32) {
        self.triangle(x - dir * 12., y, 12., 8., dir);
        self.triangle(x, y, 12., 8., dir);
    }
    /// Points along dir, x is the flat side. The outline pen rounds the corners.
    fn triangle(&self, x: f32, y: f32, len: f32, half: f32, dir: f32) {
        let pts = [
            PointF { X: x, Y: y - half },
            PointF { X: x + len * dir, Y: y },
            PointF { X: x, Y: y + half },
        ];
        self.brush(WHITE, |b| unsafe {
            GdipFillPolygon(self.g, b, pts.as_ptr(), 3, FillModeAlternate);
        });
        self.pen(WHITE, 2., |p| unsafe {
            GdipSetPenLineJoin(p, LineJoinRound);
            GdipDrawPolygon(self.g, p, pts.as_ptr(), 3);
        });
    }

    pub fn tasks(&self, d: &Data) {
        let (t, now) = (&d.tasks, tasks::seconds(&d.now));
        self.text(16., 24., 200., Kind::Tasks.title(), 15., BOLD, Left, WHITE);
        if let Some(hint) = t.hint(now) {
            self.text(100., 24., WIDE - 146., &hint, 13., REGULAR, Right, SNOW);
        } else if !t.list.is_empty() {
            self.text(WIDE - 100., 24., 54., &t.list.len().to_string(), 13., REGULAR, Right, SOFT);
        }
        let (px, py) = (WIDE - 27., 24.);
        self.dot(px, py, 11., 0x38ffffff);
        self.line((px - 4.5, py), (px + 4.5, py), 1.8, WHITE);
        self.line((px, py - 4.5), (px, py + 4.5), 1.8, WHITE);
        let field = |y: f32| {
            let (text, x) = t.view();
            self.brush(0x40000000, |b| self.round(12., y - 12.5, WIDE - 24., 25., 9., b));
            self.text(21., y, WIDE - 42., &text, 13., REGULAR, Left, WHITE);
            self.line((21.5 + x, y - 7.), (21.5 + x, y + 7.), 1.2, WHITE);
        };
        if t.above() {
            field(tasks::FIRST);
            if t.draft.as_ref().is_some_and(|d| d.is_empty()) {
                self.text(27., tasks::FIRST, WIDE - 48., tr("Call Alice 18:30, tea in 10 min", "Позвонить маме 18:30, чай через 10 мин"), 13., REGULAR, Left, 0x80ffffff);
            }
        } else if t.list.is_empty() {
            self.text(16., 82., WIDE - 32., tr("Nothing to do", "Всё сделано"), 16., BOLD, Center, WHITE);
            self.text(16., 104., WIDE - 32., tr("Click to add a task", "Нажмите, чтобы добавить задачу"), 13., REGULAR, Center, SOFT);
        }
        for (i, y) in t.rows() {
            let task = &t.list[i];
            let done = task.done.is_some();
            if task.open {
                field(y);
                continue;
            }
            if done {
                self.dot(26., y, 8.5, GREEN);
                self.line((22.3, y + 0.3), (25., y + 3.), 1.8, SNOW);
                self.line((25., y + 3.), (30., y - 3.), 1.8, SNOW);
            } else {
                self.outline(18., y - 8., 16., 16., 7.9, 1.5, SOFT);
            }
            let mut room = WIDE - 44. - 18.;
            if let Some(due) = task.due {
                let c = if !done && due <= now { ORANGE } else { SOFT };
                self.text(WIDE - 118., y, 100., &format!("{}{}", if task.days != 0 { "↻ " } else { "" }, tasks::when(due, now)), 12., REGULAR, Right, c);
                room -= 104.;
            }
            self.text(44., y, room, &task.text, 14., REGULAR, Left, if done { 0x80ffffff } else { WHITE });
        }
        if let Some((above, seen)) = t.bar() {
            self.brush(0x60ffffff, |b| self.round(WIDE - 9., 42. + 102. * above, 3., 102. * seen, 1.5, b));
        }
    }
    pub fn timer(&self, d: &Data) {
        const C: f32 = SMALL / 2.;
        let t = &d.timer;
        let (left, share) = t.look();
        self.arc(C, 60., 44., 5., 359.9, FAINT);
        if t.started() && share > 0. {
            self.arc(C, 60., 44., 5., 359.9 * share.min(1.), if t.running() { ORANGE } else { SOFT });
        }
        self.text(C - 42., 59., 84., &format!("{}:{:02}", left / 60, left % 60), 23., BOLD, Center, WHITE);
        // The hit zones are thirds, in App::click.
        for x in [29., C, SMALL - 29.] {
            self.dot(x, 132., 15., 0x24ffffff);
        }
        if t.started() {
            self.text(14., 132., 30., "\u{E711}", 12., ICONS, Center, WHITE);
        } else {
            self.line((24., 132.), (34., 132.), 2., WHITE);
        }
        let x = SMALL - 29.;
        self.line((x - 5., 132.), (x + 5., 132.), 2., WHITE);
        self.line((x, 127.), (x, 137.), 2., WHITE);
        if t.running() {
            self.brush(WHITE, |b| {
                self.round(C - 5.5, 126., 4., 12., 1.4, b);
                self.round(C + 1.5, 126., 4., 12., 1.4, b);
            });
        } else {
            self.triangle(C - 3.5, 132., 9., 5.5, 1.);
        }
    }

    /// A page of the calendar, so many months from now.
    fn month(&self, from_now: i32, y: f32) {
        use control::{PAD, WIDTH};
        let (now, year, month) = month_at(from_now);
        let first = locale(LOCALE_IFIRSTDAYOFWEEK).parse().unwrap_or(0); // 0 is Monday
        let wide = (WIDTH - PAD * 2.) / 7.;
        for i in 0..7 {
            let name = locale(LOCALE_SSHORTESTDAYNAME1 + (i + first) % 7);
            self.text(PAD + i as f32 * wide, y + 12., wide, &name, 12., BOLD, Center, if (i + first) % 7 > 4 { 0x80ffffff } else { SOFT });
        }
        let (lead, days) = month_grid(year, month, first);
        for day in 1..=days {
            let cell = lead + day - 1;
            let (x, cy) = (PAD + (cell % 7) as f32 * wide, y + 44. + (cell / 7) as f32 * 36.);
            let today = from_now == 0 && day == now.wDay as u32;
            if today {
                self.dot(x + wide / 2., cy, 16., RED);
            }
            let weekend = (cell + first) % 7 > 4;
            self.text(x, cy, wide, &day.to_string(), 14., BOLD, Center, if today { SNOW } else if weekend { 0x90ffffff } else { WHITE });
        }
    }
    pub fn calendar(&self, d: &Data) {
        let t = &d.now;
        let first = locale(LOCALE_IFIRSTDAYOFWEEK).parse().unwrap_or(0); // 0 is Monday
        let month = locale(LOCALE_SMONTHNAME1 + t.wMonth as u32 - 1).to_uppercase();
        self.text(17., 22., 100., &month, 12., BOLD, Left, 0xffff7b72);
        let col = |i: u32| 12. + i as f32 * 19.2;
        for i in 0..7 {
            let name = locale(LOCALE_SSHORTESTDAYNAME1 + (i + first) % 7);
            let c = if (i + first) % 7 > 4 { 0x80ffffff } else { SOFT };
            let letter: String = name.chars().take(1).collect();
            self.text(col(i), 41., 19.2, &letter.to_uppercase(), 10., BOLD, Center, c);
        }
        let (lead, days) = month_grid(t.wYear as i32, t.wMonth as i32, first);
        // Five-row months get airier rows than six-row ones.
        let step = if lead + days > 35 { 16.4 } else { 19.6 };
        for day in 1..=days {
            let cell = lead + day - 1;
            let (x, y) = (col(cell % 7), 58. + (cell / 7) as f32 * step);
            let today = day == t.wDay as u32;
            if today {
                self.dot(x + 9.6, y, 9., RED);
            }
            let weekend = (cell + first) % 7 > 4;
            let c = if weekend && !today { 0x90ffffff } else { WHITE };
            self.text(x, y, 19.2, &day.to_string(), 11., BOLD, Center, c);
        }
    }

    pub fn system(&self, d: &Data) {
        let s = &d.stats;
        let heat = |v: f32| match v {
            v if v > 0.9 => RED,
            v if v > 0.7 => ORANGE,
            _ => GREEN,
        };
        let mut rings = vec![
            ("CPU", s.cpu, heat(s.cpu)),
            ("RAM", s.ram, heat(s.ram)),
            (tr("Disk", "Диск"), s.disk, heat(s.disk)),
        ];
        if let Some((level, charging)) = s.battery {
            let c = if level < 0.2 && !charging { RED } else { GREEN };
            rings.push((if charging { "⚡" } else { tr("Batt", "Бат.") }, level, c));
        }
        let four = rings.len() == 4;
        for (i, (name, v, c)) in rings.into_iter().enumerate() {
            // Without a battery the third ring sits centred below.
            let x = if i == 2 && !four { 79. } else { 45. + (i % 2) as f32 * 68. };
            let y = 45. + (i / 2) as f32 * 68.;
            self.arc(x, y, 25., 6., 360., FAINT);
            if v > 0.005 {
                self.arc(x, y, 25., 6., 360. * v.min(1.), c);
            }
            self.text(x - 24., y - 4., 48., &format!("{:.0}", v * 100.), 16., BOLD, Center, WHITE);
            self.text(x - 24., y + 10., 48., name, 9.5, BOLD, Center, SOFT);
        }
    }
}
const SNOW: u32 = 0xfffefefe; // stays white on light glass
const MUTED: &str = "\u{E74F}";
fn speaker(v: f32) -> &'static str {
    ["\u{E992}", "\u{E993}", "\u{E994}", "\u{E995}"][((v * 3.).ceil() as usize).min(3)]
}
fn clock(s: f64) -> String {
    format!("{}:{:02}", s as u32 / 60, s as u32 % 60)
}
/// A cover as a tile with round corners, decoded once; empty if it is no picture.
pub fn cover(art: &[u8]) -> Vec<u32> {
    const N: i32 = shell::TILE;
    let mut px = vec![0; (N * N) as usize];
    let ok = !art.is_empty() && Paint::new(&mut px, N, N, 1., 0.).picture(art, 0., 0., N as f32, N as f32 * 0.22);
    if ok { px } else { vec![] }
}
/// Width of one line of text.
pub fn measure(s: &str, size: f32, face: &str) -> f32 {
    let mut px = [0u32; 1];
    let p = Paint::new(&mut px, 1, 1, 1., 0.);
    unsafe {
        let (mut fam, mut font, mut base) = (null_mut(), null_mut(), null_mut());
        if GdipCreateFontFamilyFromName(wide(face).as_ptr(), null_mut(), &mut fam) != 0 {
            GdipGetGenericFontFamilySansSerif(&mut fam);
        }
        GdipCreateFont(fam, size, 0, UnitPixel, &mut font);
        GdipStringFormatGetGenericTypographic(&mut base);
        let (t, area) = (wide(s), RectF { X: 0., Y: 0., Width: 2000., Height: 100. });
        let mut out: RectF = zeroed();
        GdipMeasureString(p.g, t.as_ptr(), t.len() as i32 - 1, font, &area, base, &mut out, null_mut(), null_mut());
        GdipDeleteFont(font);
        GdipDeleteFontFamily(fam);
        out.Width
    }
}
fn locale(what: u32) -> String {
    let mut b = [0u16; 80];
    let n = unsafe { GetLocaleInfoEx(region(), what, b.as_mut_ptr(), 80) };
    String::from_utf16_lossy(&b[..(n - 1).max(0) as usize])
}
/// Blank cells before day 1 and the month's length; first is the week start, 0 = Monday.
fn month_grid(y: i32, m: i32, first: u32) -> (u32, u32) {
    // Days from civil, Howard Hinnant's algorithm.
    let days = |y: i32, m: i32| {
        let y = if m <= 2 { y - 1 } else { y };
        let era = y / 400;
        let yoe = y - era * 400;
        let doy = (153 * ((m + 9) % 12) + 2) / 5;
        era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
    };
    let start = days(y, m);
    let next = if m == 12 { days(y + 1, 1) } else { days(y, m + 1) };
    let monday = (start + 3).rem_euclid(7) as u32; // 1970-01-01 was a Thursday
    ((monday + 7 - first) % 7, (next - start) as u32)
}
#[test]
fn months() {
    assert_eq!(month_grid(2026, 12, 0), (1, 31)); // Tuesday
    assert_eq!(month_grid(2028, 2, 0), (1, 29)); // leap year, Tuesday
    assert_eq!(month_grid(2026, 2, 6), (0, 28)); // Sunday, weeks start on Sunday
}
#[test]
fn covers_become_tiles() {
    unsafe {
        let (mut t, input) = (0, GdiplusStartupInput { GdiplusVersion: 1, ..zeroed() });
        GdiplusStartup(&mut t, &input, null_mut());
    }
    let path = std::env::temp_dir().join("liquid-cover-test.png");
    save_png(path.to_str().unwrap(), &mut [0xff336699; 60 * 40], 60, 40);
    let tile = cover(&fs::read(&path).unwrap());
    let _ = fs::remove_file(path);
    let n = shell::TILE as usize;
    assert_eq!((tile[n * n / 2 + n / 2], tile[0]), (0xff336699, 0), "filled, with round corners");
    assert!(cover(&[]).is_empty() && cover(b"no picture").is_empty());
}
/// Today, and the year and month so many months from it.
fn month_at(from_now: i32) -> (SYSTEMTIME, i32, i32) {
    let mut t: SYSTEMTIME = unsafe { zeroed() };
    unsafe { GetLocalTime(&mut t) };
    if public() {
        t = Data::sample().now;
    }
    let n = t.wYear as i32 * 12 + t.wMonth as i32 - 1 + from_now;
    (t, n.div_euclid(12), n.rem_euclid(12) + 1)
}
fn month_name(from_now: i32) -> String {
    let (_, year, month) = month_at(from_now);
    let name = locale(LOCALE_SMONTHNAME1 + month as u32 - 1);
    let first = name.chars().next().map_or(String::new(), |c| c.to_uppercase().collect());
    format!("{first}{} {year}", name.chars().skip(1).collect::<String>())
}
