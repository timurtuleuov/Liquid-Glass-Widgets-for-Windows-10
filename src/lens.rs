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
/// One line of the body.
struct Row<'a> {
    src: &'a [u32],
    cover: &'a [u8],
    light: &'a [u8],
    shadow: &'a [u8],
    layer: &'a [u32],
}
impl Row<'_> {
    fn shade(&self, dim: i32, lift: i32, bright: bool, out: &mut [u32]) {
        #[target_feature(enable = "avx2")]
        fn wide(r: &Row, dim: i32, lift: i32, bright: bool, out: &mut [u32]) {
            if bright { r.mix::<true>(dim, lift, out) } else { r.mix::<false>(dim, lift, out) }
        }
        if is_x86_feature_detected!("avx2") {
            return unsafe { wide(self, dim, lift, bright, out) };
        }
        if bright { self.mix::<true>(dim, lift, out) } else { self.mix::<false>(dim, lift, out) }
    }
    /// No branches and no divisions, so that the compiler makes vector code of it.
    #[inline(always)]
    fn mix<const BRIGHT: bool>(&self, dim: i32, lift: i32, out: &mut [u32]) {
        let n = out.len();
        let (src, cover, light, shadow, layer) = (&self.src[..n], &self.cover[..n], &self.light[..n], &self.shadow[..n], &self.layer[..n]);
        for i in 0..n {
            let (c, a, light, top) = (src[i], cover[i] as i32, light[i] as i32, layer[i]);
            let y = luma(c) as i32;
            let one = |bit: u32| glaze::<BRIGHT>((c >> bit) as i32 & 255, y, light, dim, lift);
            let see = 255 - (top >> 24) as i32;
            let mix = |bit: u32| (by255((by255(one(bit) * see) + (top >> bit & 255) as i32).min(255) * a) as u32) << bit;
            let p = mix(0) | mix(8) | mix(16);
            let shade = by255(shadow[i] as i32 * (255 - a));
            out[i] = p | ((a + shade) as u32) << 24;
        }
    }
}
/// One channel of the glass; y is how bright the pixel is.
#[inline(always)]
fn glaze<const BRIGHT: bool>(v: i32, y: i32, light: i32, dim: i32, lift: i32) -> i32 {
    let v = (y + (((v - y) * 5) >> 2)).clamp(0, 255); // vibrancy
    let v = if BRIGHT {
        // On white a rim shows as a fine shade; dark spots are lifted for the dark ink.
        let v = by255(v * 236);
        let v = v + by255((255 - v) * (lift + 70).min(255));
        v - ((v * light * 205) >> 17)
    } else {
        let v = ((v * (dim - by255(y * 95))) >> 8) + 14;
        let v = v + by255((255 - v) * lift);
        v + by255((255 - v) * light)
    };
    v.clamp(0, 255)
}
/// x / 255 for 0..=65025.
#[inline(always)]
fn by255(x: i32) -> i32 {
    (x + 1 + (x >> 8)) >> 8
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
                if k < 0.3 {
                    continue; // too little to see
                }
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
    pub fn shade(&self, soft: &[u32], layer: &[u32], out: &mut [u32]) {
        let mut src = soft.to_vec();
        for &(i, [ref r, ref g, ref b]) in &self.bend {
            src[i as usize] = self.sample(soft, r, 16) | self.sample(soft, g, 8) | self.sample(soft, b, 0);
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
        let (w, bw, m) = (self.w as usize, self.bw as usize, self.m as usize);
        for y in 0..self.bh as usize {
            let (i, at) = (y * bw, (y + m) * w + m);
            let row = Row {
                src: &src[i..i + bw],
                cover: &self.cover[i..i + bw],
                light: &self.light[i..i + bw],
                shadow: &self.shadow[at..at + bw],
                layer: &layer[at..at + bw],
            };
            row.shade(dim, self.lift, self.bright, &mut out[at..at + bw]);
        }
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
#[inline(always)]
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
fn quick_division() {
    assert!((0..=65025).all(|x| by255(x) == x / 255));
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
/// One clear colour out of many: grey parts count little, and a grey view gives plain ink.
pub fn tint(px: &[u32], light: bool) -> u32 {
    let (mut sum, mut all, mut n) = ([0u64; 3], 0, 0);
    for p in px.iter().step_by(13) {
        let c = [p >> 16 & 255, p >> 8 & 255, p & 255];
        let vivid = (c.iter().max().unwrap() - c.iter().min().unwrap()) as u64;
        (0..3).for_each(|i| sum[i] += c[i] as u64 * vivid);
        (all, n) = (all + vivid, n + 1);
    }
    if all < 14 * n || all == 0 {
        return 0xffffffff;
    }
    clear(sum.map(|s| s as f32 / all as f32), light, if light { 0.85 } else { 0.38 })
}
/// The hue stays; how strong and how bright is ours, so that it reads on the glass.
fn clear(c: [f32; 3], light: bool, strong: f32) -> u32 {
    let (top, low) = (c.iter().copied().fold(0., f32::max), c.iter().copied().fold(255., f32::min));
    let value = if light { 150. } else { 255. };
    c.iter().fold(0xff, |out, v| out << 8 | (value * (1. - strong * (top - v) / (top - low).max(1.))) as u32)
}
/// The two main colours of a cover, twice the same if it has one. White for a grey one:
/// the faint hue that nearly every black has is not what the eye sees.
pub fn palette(px: &[u32]) -> [u32; 2] {
    let mut hues = [([0f32; 3], 0f32); 12];
    for p in px {
        let c = [16, 8, 0].map(|s| (p >> s & 255) as f32);
        let (top, low) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
        let vivid = top - low;
        if vivid < 24. {
            continue; // grey, or noise of the compression
        }
        let turn = if top == c[0] { (c[1] - c[2]) / vivid } else if top == c[1] { 2. + (c[2] - c[0]) / vivid } else { 4. + (c[0] - c[1]) / vivid };
        let h = &mut hues[(turn * 2.).round().rem_euclid(12.) as usize];
        (0..3).for_each(|i| h.0[i] += c[i] * vivid);
        h.1 += vivid;
    }
    let best = |far: &dyn Fn(usize) -> bool| (0..12).filter(|&i| far(i)).max_by(|&a, &b| hues[a].1.total_cmp(&hues[b].1)).unwrap();
    let one = best(&|_| true);
    if hues[one].1 <= px.len() as f32 * 3. {
        return [0xffffffff; 2];
    }
    let two = best(&|i| (2..=10).contains(&((i + 12 - one) % 12)));
    let two = if hues[two].1 > hues[one].1 * 0.12 { two } else { one };
    [one, two].map(|i| hues[i].0.iter().fold(0xff, |out, v| out << 8 | (v / hues[i].1) as u32))
}
/// These colours as they read on the glass, always two that differ.
pub fn shades(c: [u32; 2], light: bool) -> [u32; 2] {
    let ink = if light { 0xff141418 } else { 0xffffffff };
    let show = |c: u32| if c & 0xffffff == 0xffffff { ink } else { clear([16, 8, 0].map(|s| (c >> s & 255) as f32), light, if light { 0.85 } else { 0.62 }) };
    let next = |c: u32| mix(c, 0xff000000 | (c & 255) << 16 | c >> 8 & 0xffff, 0.35); // a step along the rainbow
    match c {
        [a, b] if a != b => [show(a), show(b)],
        [a, _] if a & 0xffffff == 0xffffff => [ink, ink & 0x59ffffff],
        [a, _] => [show(a), show(next(a))],
    }
}
pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    [24, 16, 8, 0].iter().fold(0, |out, s| {
        let (a, b) = ((a >> s & 255) as f32, (b >> s & 255) as f32);
        out << 8 | (a + (b - a) * t).round() as u32
    })
}
#[test]
fn covers_give_colours() {
    let part = |c: u32, n: usize| vec![c; n];
    assert_eq!(palette(&[part(0xff101010, 80), part(0xfff0f0f0, 20)].concat()), [0xffffffff; 2], "black and white");
    assert_eq!(palette(&part(0xff0f0c10, 9)), [0xffffffff; 2], "a black that is a little violet is black");
    assert_eq!(palette(&[part(0xff000000, 70), part(0xffc01020, 20), part(0xff2040c0, 10)].concat()), [0xffc01020, 0xff2040c0]);
    let [a, b] = shades(palette(&part(0xffc01020, 9)), false);
    let green = |c: u32| c >> 8 & 255;
    assert!(a >> 16 & 255 == 255 && b >> 16 & 255 == 255 && green(b) > green(a) + 50, "red goes to orange: {a:x} {b:x}");
    assert!([true, false].iter().all(|&l| shades([0xffffffff; 2], l)[0] != shades([0xffffffff; 2], l)[1]));
    assert_eq!((mix(0xff000000, 0xffffffff, 0.), mix(0xff000000, 0xffffffff, 1.)), (0xff000000, 0xffffffff));
}
#[test]
fn tints() {
    assert_eq!(tint(&[0xff808080; 100], false), 0xffffffff, "grey gives plain ink");
    assert_eq!(tint(&[], false), 0xffffffff);
    let blue = tint(&[0xff102060; 100], false);
    assert!(blue & 255 == 255 && blue >> 16 & 255 < 170, "{blue:x}");
    assert!(tint(&[0xffc0d0ff; 100], true) & 255 <= 150, "dark on light glass");
}
/// What a frame costs for a small widget.
#[test]
#[ignore = "prints times, for a release build"]
fn frame_cost() {
    use super::*;
    let l = Lens::new(158., 158., 26., 1.25, RADIUS);
    let px = demo(l.bw, l.bh, false);
    let (layer, mut out, mut soft) = (vec![0; l.shadow.len()], vec![0; l.shadow.len()], px.clone());
    let time = |name: &str, f: &mut dyn FnMut()| {
        let t = Instant::now();
        (0..300).for_each(|_| f());
        println!("{name}: {} us", t.elapsed().as_micros() / 300);
    };
    println!("{} pixels, {} bent", px.len(), l.bend.len());
    time("blur", &mut || {
        soft.copy_from_slice(&px);
        blur(&mut soft, l.bw as _, l.bh as _, 2);
    });
    time("rows", &mut || {
        let r = Row { src: &px, cover: &l.cover, light: &l.light, shadow: &l.cover, layer: &px };
        r.shade(200, 0, false, &mut out[..px.len()]);
    });
    time("shade", &mut || l.shade(&soft, &layer, &mut out));
    time("bend", &mut || {
        let bent: Vec<u32> = l.bend.iter().map(|(_, [r, g, b])| l.sample(&px, r, 16) | l.sample(&px, g, 8) | l.sample(&px, b, 0)).collect();
        std::hint::black_box(bent);
    });
}
