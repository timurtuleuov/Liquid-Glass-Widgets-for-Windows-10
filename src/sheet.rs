//! Glass that fades in over everything: the start panel, the control center, the level slider.
use super::*;
use std::collections::HashMap;
const RISE: f32 = 22.;

/// A piece of glass lying on the glass: place in logical px and how white it is, of 255.
#[derive(Clone, PartialEq)]
pub struct Bead(pub control::Area, pub f32, pub i32);

pub struct Sheet {
    pub glass: Widget,
    behind: Frame,
    pub area: RECT, // what behind covers
    raw: Vec<u32>,  // the same before the blur, to notice changes
    pub open: bool,
    show: f32,
    pub soft: f32, // blur; a little of it makes clear glass, much a frosted one
    lenses: HashMap<(i32, i32), Lens>,
    base: (Vec<Bead>, Vec<u32>), // the beads that stay, and the picture with them
}
impl Sheet {
    pub fn new(glass: Widget, soft: f32) -> Self {
        Self { glass, behind: Frame::default(), area: rect(0, 0, 0, 0), raw: vec![], open: false, show: 0., soft, lenses: HashMap::new(), base: (vec![], vec![]) }
    }
    /// The colour of what is behind, for marks on the glass.
    pub fn tint(&self) -> u32 {
        lens::tint(&self.behind.px, self.glass.lens.bright)
    }
    pub fn hidden(&self) -> bool {
        self.show == 0.
    }
    /// Size and corner radius in logical px, top-left of the glass in screen px.
    pub fn shape(&mut self, (w, h, r): (f32, f32, f32), at: impl Fn(i32, i32) -> POINT, s: f32) {
        let g = &mut self.glass;
        if (g.size, g.scale, g.lens.bh) != (w, s, (h * s).round() as i32) {
            (g.size, g.scale) = (w, s);
            let bright = g.lens.bright;
            g.lens = Lens::new(w, h, MARGIN, s, r);
            g.lens.bright = bright;
            self.base.1.clear();
            g.out = None;
        }
        let at = at(g.lens.bw, g.lens.bh);
        g.pos = POINT { x: at.x - g.lens.m, y: at.y - g.lens.m };
    }
    /// The first look at what is behind; live() goes on from there.
    pub unsafe fn still(&mut self, area: RECT) {
        let (w, h) = (area.right - area.left, area.bottom - area.top);
        let mut c = Canvas::new(w, h);
        let dc = GetDC(null_mut());
        BitBlt(c.dc, 0, 0, w, h, dc, area.left, area.top, SRCCOPY);
        ReleaseDC(null_mut(), dc);
        self.area = area;
        self.raw = c.pixels().to_vec();
        self.behind = Frame { px: self.raw.clone(), w, h, x: area.left, y: area.top };
        self.soften();
    }
    /// Takes over a fresh view of the desktop; true if it has to be painted.
    pub fn live(&mut self, f: &Frame) -> bool {
        let a = self.area;
        let inside = f.x <= a.left && f.y <= a.top && f.x + f.w >= a.right && f.y + f.h >= a.bottom;
        if !self.open || !inside {
            return false;
        }
        let (w, h) = (a.right - a.left, a.bottom - a.top);
        let px = f.crop(POINT { x: a.left, y: a.top }, w, h);
        if px == self.raw {
            return false;
        }
        self.raw = px.clone();
        self.behind = Frame { px, w, h, x: a.left, y: a.top };
        self.soften();
        true
    }
    /// Another blur for the same view.
    pub fn refocus(&mut self, soft: f32) {
        self.soft = soft;
        if self.raw.len() == self.behind.px.len() {
            self.behind.px.clone_from(&self.raw);
            self.soften();
        }
    }
    fn soften(&mut self) {
        let f = &mut self.behind;
        self.glass.lens.bright = lens::bright(&f.px, self.glass.lens.bright);
        let r = (self.soft * self.glass.scale).round() as usize;
        if r < 5 {
            blur(&mut f.px, f.w as _, f.h as _, r);
        } else {
            f.px = mist(&f.px, f.w as _, f.h as _, r);
        }
        self.base.1.clear();
    }
    /// Call after shape and still. Starts to fade in; the first paint gives it a picture.
    pub unsafe fn raise(&mut self, name: &str, extra: u32) {
        if self.glass.hwnd.is_null() {
            self.glass.hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | extra,
                CLASS,
                wide(name).as_ptr(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
        }
        (self.open, self.show) = (true, 0.);
    }
    pub unsafe fn appear(&self) {
        self.send(false);
        SetWindowPos(self.glass.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
    pub unsafe fn focus(&self) {
        // Windows lets the front program choose who comes next, so speak on its behalf.
        let front = GetWindowThreadProcessId(GetForegroundWindow(), null_mut());
        let me = GetCurrentThreadId();
        let joined = front != 0 && front != me && AttachThreadInput(me, front, 1) != 0;
        SetForegroundWindow(self.glass.hwnd);
        SetFocus(self.glass.hwnd);
        if joined {
            AttachThreadInput(me, front, 0);
        }
    }
    pub fn draw(&self, with: impl Fn(&Paint)) -> Vec<u32> {
        let (w, h, s) = (self.glass.lens.w, self.glass.lens.h, self.glass.scale);
        let mut layer = vec![0; (w * h) as usize];
        let mut p = Paint::new(&mut layer, w, h, s, MARGIN);
        p.light = self.glass.lens.bright;
        with(&p);
        drop(p);
        layer
    }
    /// The glass with its layer, the beads on it, and marks over everything. While the layer and
    /// the still beads are the same only the moving ones cost time.
    pub fn put(&mut self, layer: Vec<u32>, still: &[Bead], moving: &[Bead], marks: &[u32]) {
        if self.lenses.len() > 24 {
            self.lenses.clear(); // the fill of a slider leaves one for every length
        }
        let s = self.glass.scale;
        let light = self.glass.lens.bright;
        let same = !self.base.1.is_empty() && self.glass.layer == layer && self.base.0 == still;
        if !same {
            self.glass.layer = layer;
            let b = self.glass.body();
            let src = self.behind.crop(POINT { x: b.left, y: b.top }, b.right - b.left, b.bottom - b.top);
            let c = self.glass.cast(&src);
            lay(&mut self.lenses, still, c.w, c.pixels(), s, light);
            self.base = (still.to_vec(), c.pixels().to_vec());
        }
        if let Some(c) = &mut self.glass.out {
            let (w, out) = (c.w, c.pixels());
            out.copy_from_slice(&self.base.1);
            lay(&mut self.lenses, moving, w, out, s, light);
            for (o, &p) in out.iter_mut().zip(marks) {
                *o = lens::over(p, *o);
            }
        }
        unsafe { self.send(true) };
    }
    /// Hands the picture, or just its place and opacity, to Windows.
    unsafe fn send(&self, picture: bool) {
        let g = &self.glass;
        if g.hwnd.is_null() {
            return; // a preview
        }
        let k = 1. - (1. - self.show).powi(3);
        let at = POINT { x: g.pos.x, y: g.pos.y + ((1. - k) * RISE * g.scale) as i32 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as _,
            BlendFlags: 0,
            SourceConstantAlpha: (k * 255.) as u8,
            AlphaFormat: AC_SRC_ALPHA as _,
        };
        let Some(c) = &g.out else { return };
        let (size, zero) = (SIZE { cx: c.w, cy: c.h }, POINT { x: 0, y: 0 });
        if picture {
            UpdateLayeredWindow(g.hwnd, null_mut(), &at, &size, c.dc, &zero, 0, &blend, ULW_ALPHA);
        } else {
            UpdateLayeredWindow(g.hwnd, null_mut(), &at, null(), null_mut(), null(), 0, &blend, ULW_ALPHA);
        }
    }
    /// One animation step; true while it moves.
    pub unsafe fn fade(&mut self, dt: f32) -> bool {
        let goal = self.open as u8 as f32;
        if self.show == goal {
            return false;
        }
        let time = if self.open { 0.2 } else { 0.12 };
        self.show = (self.show + (goal - self.show).signum() * dt / time).clamp(0., 1.);
        self.send(false);
        if self.show == 0. {
            ShowWindow(self.glass.hwnd, SW_HIDE);
        }
        self.show != goal
    }
    /// The point in logical px of the glass.
    pub fn inside(&self, p: POINT) -> (f32, f32) {
        let (b, s) = (self.glass.body(), self.glass.scale);
        ((p.x - b.left) as f32 / s, (p.y - b.top) as f32 / s)
    }
    /// Lies over a picture instead of the desktop.
    pub fn over(&mut self, f: &Frame) {
        let (b, l) = (self.glass.body(), &self.glass.lens);
        let px = f.crop(POINT { x: b.left, y: b.top }, l.bw, l.bh);
        self.behind = Frame { px, w: l.bw, h: l.bh, x: b.left, y: b.top };
        self.soften();
    }
    pub fn picture(&mut self) -> (POINT, i32, Vec<u32>) {
        let c = self.glass.out.as_mut().unwrap();
        (self.glass.pos, c.w, c.pixels().to_vec())
    }
}
fn lay(lenses: &mut HashMap<(i32, i32), Lens>, beads: &[Bead], w: i32, out: &mut [u32], s: f32, light: bool) {
    for Bead((x, y, bw, bh), r, lift) in beads {
        let key = ((bw * s).round() as i32, (bh * s).round() as i32);
        let lens = lenses.entry(key).or_insert_with(|| Lens::new(*bw, *bh, 0., s, *r));
        (lens.lift, lens.bright) = (*lift, light);
        let from = (((y + MARGIN) * s).round() as i32 * w + ((x + MARGIN) * s).round() as i32) as usize;
        let row = |j: i32| from + (j * w) as usize..from + (j * w + lens.w) as usize;
        let src: Vec<u32> = (0..lens.h).flat_map(|j| out[row(j)].iter().copied()).collect();
        let mut bead = vec![0; src.len()];
        lens.shade(&src, &vec![0; bead.len()], &mut bead);
        for (j, line) in bead.chunks(lens.w as usize).enumerate() {
            for (o, &p) in out[row(j as i32)].iter_mut().zip(line) {
                *o = lens::over(p, *o);
            }
        }
    }
}
/// A wide blur, worked out at half the size: nobody can tell, and it takes a quarter of the time.
fn mist(px: &[u32], w: usize, h: usize, r: usize) -> Vec<u32> {
    // Red and blue, then green: weights of 16 in all still fit between the channels.
    let mix = |c: [(u32, u32); 4]| {
        let part = |mask: u32| c.iter().map(|(p, k)| (p & mask) * k).sum::<u32>() >> 4 & mask;
        part(0xff00ff) | part(0xff00)
    };
    let (hw, hh) = (w.div_ceil(2), h.div_ceil(2));
    let mut half: Vec<u32> = Vec::with_capacity(hw * hh);
    for y in 0..hh {
        let (a, b) = (&px[y * 2 * w..][..w], &px[(y * 2 + 1).min(h - 1) * w..][..w]);
        half.extend((0..hw).map(|x| {
            let (l, r) = (x * 2, (x * 2 + 1).min(w - 1));
            mix([(a[l], 4), (a[r], 4), (b[l], 4), (b[r], 4)])
        }));
    }
    blur(&mut half, hw, hh, r / 2);
    let far = |i: usize, n: usize| if i % 2 == 1 { (i / 2 + 1).min(n - 1) } else { (i / 2).saturating_sub(1) };
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        let (a, b) = (&half[y / 2 * hw..][..hw], &half[far(y, hh) * hw..][..hw]);
        out.extend((0..w).map(|x| {
            let (l, r) = (x / 2, far(x, hw));
            mix([(a[l], 9), (a[r], 3), (b[l], 3), (b[r], 1)])
        }));
    }
    out
}
#[test]
fn mist_keeps_colour() {
    assert!(mist(&[], 0, 0, 9).is_empty());
    let flat = mist(&[0x336699; 35 * 21], 35, 21, 9);
    assert_eq!(flat.len(), 35 * 21);
    assert!(flat.iter().all(|&p| p == 0x336699));
}
