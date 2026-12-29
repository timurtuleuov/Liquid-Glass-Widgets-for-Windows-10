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
// Sliding box filter, transposed on each pass.
pub fn blur(data: &mut [u32], w: usize, h: usize, r: usize) {
    fn pass(src: &[u32], dst: &mut [u32], w: usize, h: usize, r: usize) {
        for y in 0..h {
            let row = &src[y * w..][..w];
            let split = |x: usize| {
                let p = row[x.min(w - 1)] as u64;
                (p & 255) | ((p & 0xff00) << 12) | ((p & 0xff0000) << 24)
            };
            let mut sum = split(0) * r as u64;
            for x in 0..=r {
                sum += split(x);
            }
            // Fixed-point reciprocal: exact for sums below 2^20 and far cheaper than division.
            let k = (1u64 << 32) / (2 * r + 1) as u64 + 1;
            for x in 0..w {
                dst[x * h + y] = ((((sum & 0xfffff) * k) >> 32)
                    | (((((sum >> 20) & 0xfffff) * k) >> 32) << 8)
                    | ((((sum >> 40) * k) >> 32) << 16)) as u32;
                sum += split(x + r + 1);
                sum -= split(x.saturating_sub(r));
            }
        }
    }
    let mut tmp = vec![0; data.len()];
    for _ in 0..2 {
        pass(data, &mut tmp, w, h, r);
        pass(&tmp, data, h, w, r);
    }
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
}
