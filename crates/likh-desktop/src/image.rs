//! A captured region on its way to the model: password fields blacked out,
//! shrunk to a bounded size, JPEG, data URL.

use base64::Engine as _;

/// 8-bit BGRA rows, tightly packed (`w * 4` bytes a row).
#[derive(Clone, Debug, PartialEq)]
pub struct Pixels {
    pub w: usize,
    pub h: usize,
    pub bgra: Vec<u8>,
}

/// The longest side the model gets. Big enough to read UI text, small
/// enough that one picture costs about 100 KB.
pub const MAX_SIDE: usize = 1280;
pub const JPEG_QUALITY: u8 = 72;

impl Pixels {
    pub fn new(w: usize, h: usize, bgra: Vec<u8>) -> Result<Pixels, String> {
        if w == 0 || h == 0 || bgra.len() != w * h * 4 {
            return Err("the capture came back empty".into());
        }
        Ok(Pixels { w, h, bgra })
    }

    /// Paint `[x, y, w, h]` (pixel units of this image, clipped) black.
    pub fn black_out(&mut self, x: i64, y: i64, w: i64, h: i64) {
        let x0 = x.clamp(0, self.w as i64) as usize;
        let y0 = y.clamp(0, self.h as i64) as usize;
        let x1 = (x + w).clamp(0, self.w as i64) as usize;
        let y1 = (y + h).clamp(0, self.h as i64) as usize;
        for row in y0..y1 {
            let start = (row * self.w + x0) * 4;
            let end = (row * self.w + x1) * 4;
            for px in self.bgra[start..end].as_chunks_mut::<4>().0 {
                px.copy_from_slice(&[0, 0, 0, 255]);
            }
        }
    }

    /// Area-average down so the longest side is at most `max_side`.
    pub fn shrink_to(&self, max_side: usize) -> Pixels {
        let longest = self.w.max(self.h);
        if longest <= max_side || max_side == 0 {
            return self.clone();
        }
        let ratio = max_side as f64 / longest as f64;
        let nw = ((self.w as f64 * ratio).round() as usize).max(1);
        let nh = ((self.h as f64 * ratio).round() as usize).max(1);
        let mut out = vec![0u8; nw * nh * 4];
        for oy in 0..nh {
            let sy0 = oy * self.h / nh;
            let sy1 = ((oy + 1) * self.h / nh).max(sy0 + 1);
            for ox in 0..nw {
                let sx0 = ox * self.w / nw;
                let sx1 = ((ox + 1) * self.w / nw).max(sx0 + 1);
                let mut sum = [0u64; 4];
                for sy in sy0..sy1 {
                    for sx in sx0..sx1 {
                        let i = (sy * self.w + sx) * 4;
                        for (total, byte) in sum.iter_mut().zip(&self.bgra[i..i + 4]) {
                            *total += u64::from(*byte);
                        }
                    }
                }
                let n = ((sy1 - sy0) * (sx1 - sx0)) as u64;
                let o = (oy * nw + ox) * 4;
                for (byte, total) in out[o..o + 4].iter_mut().zip(sum) {
                    *byte = (total / n) as u8;
                }
            }
        }
        Pixels { w: nw, h: nh, bgra: out }
    }

    pub fn jpeg(&self, quality: u8) -> Result<Vec<u8>, String> {
        let w = u16::try_from(self.w).map_err(|_| "the picture is too wide")?;
        let h = u16::try_from(self.h).map_err(|_| "the picture is too tall")?;
        let mut out = Vec::new();
        let encoder = jpeg_encoder::Encoder::new(&mut out, quality);
        encoder
            .encode(&self.bgra, w, h, jpeg_encoder::ColorType::Bgra)
            .map_err(|e| format!("couldn't encode the picture: {e}"))?;
        Ok(out)
    }

    pub fn data_url(&self, quality: u8) -> Result<String, String> {
        let bytes = self.jpeg(quality)?;
        Ok(format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: usize, h: usize, bgra: [u8; 4]) -> Pixels {
        Pixels { w, h, bgra: bgra.repeat(w * h) }
    }

    #[test]
    fn black_out_paints_only_the_clipped_rect() {
        let mut p = solid(4, 3, [9, 9, 9, 255]);
        p.black_out(2, 1, 10, 10);
        let at = |x: usize, y: usize| p.bgra[(y * 4 + x) * 4];
        assert_eq!(at(1, 1), 9);
        assert_eq!(at(2, 1), 0);
        assert_eq!(at(3, 2), 0);
        assert_eq!(at(3, 0), 9);
    }

    #[test]
    fn shrink_keeps_aspect_and_averages() {
        let mut p = solid(4000, 2000, [0, 0, 0, 255]);
        // Right half white: the shrunk picture keeps the split.
        for y in 0..2000 {
            for x in 2000..4000 {
                let i = (y * 4000 + x) * 4;
                p.bgra[i..i + 3].copy_from_slice(&[255, 255, 255]);
            }
        }
        let s = p.shrink_to(MAX_SIDE);
        assert_eq!((s.w, s.h), (1280, 640));
        assert_eq!(s.bgra[(100 * 1280 + 10) * 4], 0);
        assert_eq!(s.bgra[(100 * 1280 + 1200) * 4], 255);
        assert_eq!(solid(10, 10, [1, 2, 3, 4]).shrink_to(1280).w, 10);
    }

    #[test]
    fn data_url_is_a_decodable_jpeg() {
        let url = solid(64, 32, [30, 60, 200, 255]).data_url(JPEG_QUALITY).unwrap_or_default();
        let b64 = url.strip_prefix("data:image/jpeg;base64,").unwrap_or_default();
        let bytes = base64::engine::general_purpose::STANDARD.decode(b64).unwrap_or_default();
        assert_eq!(&bytes[..3], &[0xFF, 0xD8, 0xFF], "JPEG start of image");
        assert_eq!(&bytes[bytes.len() - 2..], &[0xFF, 0xD9], "JPEG end of image");
        assert!(bytes.len() < 4000);
    }

    #[test]
    fn empty_or_mismatched_captures_are_refused() {
        assert!(Pixels::new(0, 4, vec![]).is_err());
        assert!(Pixels::new(2, 2, vec![0; 15]).is_err());
        assert!(Pixels::new(2, 2, vec![0; 16]).is_ok());
    }
}
