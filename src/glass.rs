use super::*;
pub struct Canvas {
    pub dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    ptr: *mut u32,
    pub w: i32,
    pub h: i32,
}
impl Canvas {
    pub unsafe fn new(w: i32, h: i32) -> Self {
        let dc = CreateCompatibleDC(null_mut());
        let mut info: BITMAPINFO = zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: 40,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            ..zeroed()
        };
        let mut p = null_mut();
        let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut p, null_mut(), 0);
        assert!(!bmp.is_null() && !dc.is_null());
        let old = SelectObject(dc, bmp);
        Self {
            dc,
            bmp,
            old,
            ptr: p.cast(),
            w,
            h,
        }
    }
    pub fn pixels(&mut self) -> &mut [u32] {
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts_mut(self.ptr, (self.w * self.h) as usize)
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp);
            DeleteDC(self.dc);
        }
    }
}
/// Two box filters each way. Whole rows at a time, which the compiler turns into vector code.
pub fn blur(data: &mut [u32], w: usize, h: usize, r: usize) {
    #[target_feature(enable = "avx2")]
    fn wide(data: &mut [u32], w: usize, h: usize, r: usize) {
        slide(data, w, h, r)
    }
    if data.is_empty() {
        return; // a panel that has not looked behind itself yet
    }
    if is_x86_feature_detected!("avx2") {
        return unsafe { wide(data, w, h, r) };
    }
    slide(data, w, h, r)
}
#[inline(always)]
fn slide(data: &mut [u32], w: usize, h: usize, r: usize) {
    #[inline(always)]
    fn pass(src: &[u32], dst: &mut [u32], w: usize, h: usize, r: usize) {
        let (_, src, _) = unsafe { src.align_to::<u8>() };
        let (_, dst, _) = unsafe { dst.align_to_mut::<u8>() };
        let n = w * 4;
        let row = |y: usize| &src[y.min(h - 1) * n..][..n];
        let mut sum = vec![0u16; n];
        for y in (0..r).map(|_| 0).chain(0..=r) {
            for (s, &v) in sum.iter_mut().zip(row(y)) {
                *s += v as u16;
            }
        }
        let k = 65536 / (2 * r as u32 + 1) + 1;
        for (y, out) in dst.chunks_exact_mut(n).enumerate() {
            let (new, old) = (row(y + r + 1), row(y.saturating_sub(r)));
            for (((o, s), &new), &old) in out.iter_mut().zip(&mut sum).zip(new).zip(old) {
                *o = ((*s as u32 * k) >> 16) as u8;
                *s = s.wrapping_add(new as u16).wrapping_sub(old as u16);
            }
        }
    }
    #[inline(always)]
    fn turn(src: &[u32], dst: &mut [u32], w: usize, h: usize) {
        for top in (0..h).step_by(8) {
            for x in 0..w {
                for y in top..(top + 8).min(h) {
                    dst[x * h + y] = src[y * w + x];
                }
            }
        }
    }
    let r = r.min(127); // the sums are 16 bit
    let mut tmp = vec![0; data.len()];
    pass(data, &mut tmp, w, h, r);
    pass(&tmp, data, w, h, r);
    turn(data, &mut tmp, w, h);
    pass(&tmp, data, h, w, r);
    pass(data, &mut tmp, h, w, r);
    turn(&tmp, data, h, w);
}
/// A high-contrast abstract background makes refraction visible in the previews.
pub fn demo(w: i32, h: i32, pale: bool) -> Vec<u32> {
    let colour = |i: i32| {
        let u = (i % w) as f32 / w as f32;
        let v = (i / w) as f32 / h as f32;
        let phase = u * 9. + v * 3. + (u * 7. + v * 2.).sin() * 1.4;
        let line = (0.5 + 0.5 * (phase * 3.).sin()).powi(12);
        let coral = (0.5 + 0.5 * (phase + 1.).sin()).powi(2);
        let blue = (0.5 + 0.5 * (phase - 1.5).sin()).powi(2);
        let channel = |n: f32| if pale { 255. - (255. - n.min(255.)) * 0.3 } else { n.min(255.) } as u32;
        0xff000000
            | (channel(23. + coral * 225. + line * 75.) << 16)
            | (channel(21. + blue * 108. + coral * 86. + line * 107.) << 8)
            | channel(68. + blue * 180. + coral * 55. + line * 95.)
    };
    (0..w * h).map(colour).collect()
}
#[test]
fn uniform_blur() {
    let mut p = [0x41efac; 120];
    blur(&mut p, 12, 10, 6);
    assert_eq!(p, [0x41efac; 120]);
    blur(&mut [], 0, 0, 6);
}
