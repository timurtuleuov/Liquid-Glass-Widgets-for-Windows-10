//! Glass optics, precomputed per widget so that a frame is mostly table lookups.
pub struct Lens {
    pub w: i32, // whole window, shadow margin included
    pub h: i32,
    pub m: i32, // margin; everything but the shadow covers only the body inside it
    pub bw: i32,
    pub bh: i32,
    pub shadow: Vec<u8>,
    cover: Vec<u8>,
    light: Vec<u8>,
    pub lift: i32, // milky white mixed in, of 255
    pub bright: bool, // light glass for bright surroundings, with dark ink on it
    bend: Vec<(u32, [Ray; 3])>, // body pixel, where its red, green and blue come from
}
/// Source pixel and its bilinear weights in 1/256.
type Ray = (u32, u16, u16);
pub const RADIUS: f32 = 36.;
// In corner radii, so that a thin bar gets proportionally thin glass.
const BEZEL: f32 = 0.667;
const DEPTH: f32 = 0.72; // slab under the bevel: sets how far the rim bends light
const INDEX: f32 = 1.5;
const CURVE: f32 = 2.5; // above 2 gives continuous, squircle-like corners

/// Depth inside the outline (negative outside) and the outward normal.
pub fn field(x: f32, y: f32, hw: f32, hh: f32, r: f32) -> (f32, f32, f32) {
    let (qx, qy) = (x.abs() - hw + r, y.abs() - hh + r);
    let (px, py) = (qx.max(0.), qy.max(0.));
    if px == 0. && py == 0. {
        return (r - qx.max(qy), 0., 0.);
    }
    let len = (px.powf(CURVE) + py.powf(CURVE)).powf(1. / CURVE);
    let (nx, ny) = (px.powf(CURVE - 1.), py.powf(CURVE - 1.));
    let n = nx.hypot(ny);
    (r - len, nx / n * x.signum(), ny / n * y.signum())
}
/// Snell refraction through a convex bevel; t is 0 at the rim and 1 on the flat top.
fn shift(t: f32) -> f32 {
    if t >= 1. {
        return 0.;
    }
    let u = 1. - t.max(0.004);
    let height = (1. - u.powi(4)).powf(0.25);
    let slope = u.powi(3) / height.powi(3);
    let a = slope.atan();
    let b = (a.sin() / INDEX).asin();
    (DEPTH + height * BEZEL) * (a - b).tan()
}
impl Lens {
    pub fn new(width: f32, height: f32, margin: f32, s: f32, radius: f32) -> Self {
        let bezel = BEZEL * radius;
        let (w, h) = (
            ((width + margin * 2.) * s).round() as i32,
            ((height + margin * 2.) * s).round() as i32,
        );
        let m = (margin * s) as i32;
        let (bw, bh) = (w - 2 * m, h - 2 * m);
        let n = (bw * bh) as usize;
        let shadow = vec![0; (w * h) as usize];
        let mut l = Lens { w, h, m, bw, bh, shadow, cover: vec![0; n], light: vec![0; n], lift: 0, bright: false, bend: vec![] };
        let (hw, hh) = (width / 2., height / 2.);
        for i in 0..w * h {
            let (px, py) = (i % w, i / w);
            let x = (px as f32 + 0.5 - w as f32 / 2.) / s;
            let y = (py as f32 + 0.5 - h as f32 / 2.) / s;
            let (d, nx, ny) = field(x, y, hw, hh, radius);
            let cover = (d * s + 0.5).clamp(0., 1.);
            if cover < 1. {
                let (sd, ..) = field(x, y - 5., hw, hh, radius);
                let out = (-sd).max(0.) / 9.;
                // Fade to nothing before the window edge.
                let edge = (margin - x.abs().max(0.) + hw).min(margin - y.abs() + hh) / 8.;
                l.shadow[i as usize] = (70. * (-out * out).exp() * edge.clamp(0., 1.)) as u8;
            }
            let (px, py) = (px - m, py - m);
            if cover == 0. || px < 0 || py < 0 || px >= bw || py >= bh {
                continue;
            }
            let i = (py * bw + px) as usize;
            l.cover[i] = (cover * 255.) as u8;
            // Light from the upper left, with the echo a real slab shows opposite it.
            let facing = -(nx * 0.55 + ny * 0.835);
            let spec = facing.max(0.).powi(2) + (-facing).max(0.).powi(2) * 0.7;
            let rim = (1. - (d - 0.7).abs() / 0.95).clamp(0., 1.);
            let glow = (-d.max(0.) / 7.).exp();
            // Light caught inside the bevel, a second line within the first.
            let inner = (1. - (d / radius - 0.17).abs() / 0.09).max(0.).powi(2) * (0.07 + 0.24 * spec.powi(2));
            let sheen = 0.05 * (1. - (y + hh) / height).clamp(0., 1.);
            l.light[i] = (255. * (rim * (0.20 + 0.70 * spec) + glow * (0.05 + 0.17 * spec) + inner + sheen).min(1.)) as u8;
            if d < bezel {
                let k = shift(d / bezel) * radius * s;
                // Dispersion: each channel bends by a slightly different amount.
                let ray = [0.92, 1., 1.08].map(|c| {
                    let x = (px as f32 - nx * k * c).clamp(0., bw as f32 - 1.01);
                    let y = (py as f32 - ny * k * c).clamp(0., bh as f32 - 1.01);
                    let at = y as u32 * bw as u32 + x as u32;
                    (at, (x.fract() * 256.) as u16, (y.fract() * 256.) as u16)
                });
                l.bend.push((i as u32, ray));
            }
        }
        l
    }
    /// src: blurred wallpaper under the body. layer: premultiplied content, window-sized.
    /// Writes only the body of the window-sized out; the margin holds a constant shadow.
    pub fn shade(&self, src: &mut [u32], layer: &[u32], out: &mut [u32]) {
        let bent: Vec<u32> = self
            .bend
            .iter()
            .map(|(_, [r, g, b])| {
                self.sample(src, r, 16) | self.sample(src, g, 8) | self.sample(src, b, 0)
            })
            .collect();
        for (&(i, ..), c) in self.bend.iter().zip(bent) {
            src[i as usize] = c;
        }
        let (mut sum, mut count) = (0u64, 1u64);
        for (&c, &a) in src.iter().zip(&self.cover).step_by(7) {
            if a == 255 {
                sum += luma(c) as u64;
                count += 1;
            }
        }
        // Darken bright wallpaper, overall and locally, to keep white text readable.
        let depth = if self.lift > 0 { 95 } else { 60 };
        let dim = 256 - (sum / count) as i32 * depth / 255;
        let (w, bw) = (self.w as usize, self.bw as usize);
        let body = self.m as usize * w; // where the body begins
        let src = &*src;
        let part = |first: usize, out: &mut [u32]| {
        for (i, &c) in src.iter().enumerate().skip(first * bw).take(out.len() / w * bw) {
            let a = self.cover[i] as u32;
            if a == 0 {
                continue;
            }
            let at = body + i / bw * w + i % bw + self.m as usize;
            let y = luma(c) as i32;
            let light = self.light[i] as i32;
            let mut p = 0xff00_0000;
            for bit in [0, 8, 16] {
                let v = ((c >> bit) & 255) as i32;
                let v = (y + (v - y) * 5 / 4).clamp(0, 255); // vibrancy
                let v = if self.bright {
                    // On white a rim shows as a fine shade; dark spots are lifted for the dark ink.
                    let v = v * 236 / 255;
                    let v = v + (255 - v) * (self.lift + 70).min(255) / 255;
                    v - v * light / 640
                } else {
                    let v = v * (dim - y * 95 / 255) / 256 + 14;
                    let v = v + (255 - v) * self.lift / 255;
                    v + (255 - v) * light / 255
                };
                p |= (v.clamp(0, 255) as u32) << bit;
            }
            p = over(layer[at], p);
            if a < 255 {
                p = over(scale(p, a), (self.shadow[at] as u32) << 24);
            }
            out[at - body - first * w] = p;
        }
        };
        let out = &mut out[body..body + self.bh as usize * w];
        if src.len() < 1 << 17 {
            return part(0, out);
        }
        let rows = (self.bh as usize).div_ceil(4);
        std::thread::scope(|s| {
            for (k, out) in out.chunks_mut(rows * w).enumerate() {
                let part = &part;
                s.spawn(move || part(k * rows, out));
            }
        });
    }
    fn sample(&self, src: &[u32], &(i, fx, fy): &Ray, bit: u32) -> u32 {
        let (i, fx, fy, w) = (i as usize, fx as u32, fy as u32, self.bw as usize);
        let at = |i: usize| (src[i] >> bit) & 255;
        let top = at(i) * (256 - fx) + at(i + 1) * fx;
        let low = at(i + w) * (256 - fx) + at(i + w + 1) * fx;
        ((top * (256 - fy) + low * fy) >> 16) << bit
    }
}
/// Whether glass over this should be light; it was so far. A wide gap keeps it from flickering.
pub fn bright(px: &[u32], was: bool) -> bool {
    let few = px.iter().step_by(13);
    let n = few.len().max(1) as u32;
    few.map(|&c| luma(c)).sum::<u32>() / n > if was { 125 } else { 160 }
}
fn luma(c: u32) -> u32 {
    (((c >> 16) & 255) * 54 + ((c >> 8) & 255) * 183 + (c & 255) * 19) >> 8
}
pub fn scale(p: u32, a: u32) -> u32 {
    let f = |bit: u32| (((p >> bit) & 255) * a / 255) << bit;
    f(0) | f(8) | f(16) | f(24)
}
/// Premultiplied source-over.
pub fn over(top: u32, bottom: u32) -> u32 {
    match top >> 24 {
        0 => bottom,
        255 => top,
        a => {
            let b = scale(bottom, 255 - a);
            let f = |bit: u32| (((top >> bit) & 255) + ((b >> bit) & 255)).min(255) << bit;
            f(0) | f(8) | f(16) | f(24)
        }
    }
}
#[test]
fn optics() {
    let l = Lens::new(158., 158., 26., 1., RADIUS);
    let mid = (l.bh / 2 * l.bw + l.bw / 2) as usize;
    assert_eq!((l.cover[0], l.cover[mid]), (0, 255));
    assert_eq!(l.shadow[0], 0, "shadow must not be cut by the window edge");
    assert!(l.bend.iter().all(|b| b.0 as usize != mid), "flat centre must not bend");
    assert!(shift(0.05) > shift(0.5) && shift(0.5) > shift(0.95) && shift(1.) == 0.);
    // The left rim shows what lies further right, blue bent more than red.
    let left = (l.bh / 2 * l.bw + 1) as u32;
    let [r, _, b] = l.bend.iter().find(|b| b.0 == left).unwrap().1;
    assert!(r.0 > left + 5 && b.0 > r.0);
    assert_eq!(over(0xff123456, 0xff000000), 0xff123456);
    assert_eq!(over(0x80808080, 0xffffffff), 0xffffffff);
}
