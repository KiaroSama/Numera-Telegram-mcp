//! Qt `qSmoothScaleImage` integer separable box/bilinear resampling for Desktop thumbnails.

use super::{IccError, PixelLayout, validate_buf};

pub type ScaleTaps = Vec<(usize, Vec<i64>)>;

pub fn down_taps(source: u32, target: u32) -> ScaleTaps {
    if source == 0 || target == 0 {
        return Vec::new();
    }
    let (src, dst) = (source as i64, target as i64);
    let (inc, cp, mut val) = ((src << 16) / dst, ((dst << 14) + src - 1) / src, 0_i64);
    (0..target)
        .map(|_| {
            let ap = ((0x10000 - (val & 0xFFFF)) * cp) >> 16;
            let (mut w, mut rest, start) = (vec![ap], (1_i64 << 14) - ap, (val >> 16) as usize);
            while rest > cp {
                w.push(cp);
                rest -= cp;
            }
            w.push(rest);
            val += inc;
            (start, w)
        })
        .collect()
}

pub fn up_taps(source: u32, target: u32) -> ScaleTaps {
    if source == 0 || target == 0 {
        return Vec::new();
    }
    let (src, dst) = (source as i64, target as i64);
    let (inc, mut val) = ((src << 16) / dst, (0x8000 * src) / dst - 0x8000);
    (0..target)
        .map(|_| {
            let pos = val >> 16;
            let w = if pos < 0 || pos >= src - 1 {
                0
            } else {
                (val >> 8) & 0xFF
            };
            val += inc;
            (pos.max(0) as usize, vec![256 - w, w])
        })
        .collect()
}

pub fn smooth_scale(
    px: &[u8],
    src_w: u32,
    src_h: u32,
    layout: PixelLayout,
    dst_w: u32,
    dst_h: u32,
) -> Result<(Vec<u8>, PixelLayout), IccError> {
    validate_buf(px, src_w, src_h, layout)?;
    if dst_w == 0 || dst_h == 0 {
        return Err(IccError::InvalidDimensions {
            width: dst_w,
            height: dst_h,
        });
    }
    if src_w == dst_w && src_h == dst_h {
        return Ok((px.to_vec(), layout));
    }
    let (work, out_l) = match layout {
        PixelLayout::Gray8 => (
            px.iter().flat_map(|&g| [g as i32; 3]).collect::<Vec<_>>(),
            PixelLayout::Rgb8,
        ),
        _ => (px.iter().map(|&b| b as i32).collect(), layout),
    };
    let (ch, sw, sh, dw, dh) = (
        out_l.channels(),
        src_w as usize,
        src_h as usize,
        dst_w as usize,
        dst_h as usize,
    );
    let out = match (dw >= sw, dh >= sh) {
        (false, false) => {
            let hx = tap_axis_i32(&work, sw, sh, ch, &down_taps(src_w, dst_w), true, 4);
            tap_axis_u8_final(&hx, dw, sh, ch, &down_taps(src_h, dst_h), false, 24)
        }
        (true, false) => {
            let vy = tap_axis_i32(&work, sw, sh, ch, &down_taps(src_h, dst_h), false, 0);
            tap_axis_u8_final(&vy, sw, dh, ch, &up_taps(src_w, dst_w), true, 22)
        }
        (false, true) => {
            let hx = tap_axis_i32(&work, sw, sh, ch, &down_taps(src_w, dst_w), true, 0);
            tap_axis_u8_final(&hx, dw, sh, ch, &up_taps(src_h, dst_h), false, 22)
        }
        (true, true) => {
            let vy = tap_axis_i32(&work, sw, sh, ch, &up_taps(src_h, dst_h), false, 8);
            tap_axis_u8_final(&vy, sw, dh, ch, &up_taps(src_w, dst_w), true, 8)
        }
    };
    Ok((out, out_l))
}

fn tap_axis_i32(
    src: &[i32],
    sw: usize,
    sh: usize,
    ch: usize,
    taps: &ScaleTaps,
    x_axis: bool,
    shift: u32,
) -> Vec<i32> {
    if x_axis {
        let (dw, mut dst) = (taps.len(), vec![0_i32; sh * taps.len() * ch]);
        for y in 0..sh {
            let rin = &src[y * sw * ch..(y + 1) * sw * ch];
            let rout = &mut dst[y * dw * ch..(y + 1) * dw * ch];
            match ch {
                3 => {
                    for (x, (st, ws)) in taps.iter().enumerate() {
                        let mut acc = [0_i32; 3];
                        for (k, &w) in ws.iter().enumerate() {
                            let s = (st + k).min(sw - 1) * 3;
                            let w = w as i32;
                            acc[0] += rin[s] * w;
                            acc[1] += rin[s + 1] * w;
                            acc[2] += rin[s + 2] * w;
                        }
                        let o = x * 3;
                        rout[o] = acc[0] >> shift;
                        rout[o + 1] = acc[1] >> shift;
                        rout[o + 2] = acc[2] >> shift;
                    }
                }
                4 => {
                    for (x, (st, ws)) in taps.iter().enumerate() {
                        let mut acc = [0_i32; 4];
                        for (k, &w) in ws.iter().enumerate() {
                            let s = (st + k).min(sw - 1) * 4;
                            let w = w as i32;
                            acc[0] += rin[s] * w;
                            acc[1] += rin[s + 1] * w;
                            acc[2] += rin[s + 2] * w;
                            acc[3] += rin[s + 3] * w;
                        }
                        let o = x * 4;
                        rout[o] = acc[0] >> shift;
                        rout[o + 1] = acc[1] >> shift;
                        rout[o + 2] = acc[2] >> shift;
                        rout[o + 3] = acc[3] >> shift;
                    }
                }
                _ => {
                    for (x, (st, ws)) in taps.iter().enumerate() {
                        let out_idx = x * ch;
                        for (k, &w) in ws.iter().enumerate() {
                            let s = (st + k).min(sw - 1) * ch;
                            let w = w as i32;
                            for c in 0..ch {
                                rout[out_idx + c] += rin[s + c] * w;
                            }
                        }
                        if shift > 0 {
                            for c in 0..ch {
                                rout[out_idx + c] >>= shift;
                            }
                        }
                    }
                }
            }
        }
        dst
    } else {
        let (stride, mut dst) = (sw * ch, vec![0_i32; taps.len() * sw * ch]);
        for (y, (st, ws)) in taps.iter().enumerate() {
            let rout = &mut dst[y * stride..(y + 1) * stride];
            for (k, &w) in ws.iter().enumerate() {
                let s = (st + k).min(sh - 1) * stride;
                let w = w as i32;
                for (o, &i) in rout.iter_mut().zip(&src[s..s + stride]) {
                    *o += i * w;
                }
            }
            if shift > 0 {
                for o in rout.iter_mut() {
                    *o >>= shift;
                }
            }
        }
        dst
    }
}

fn tap_axis_u8_final(
    src: &[i32],
    sw: usize,
    sh: usize,
    ch: usize,
    taps: &ScaleTaps,
    x_axis: bool,
    shift: u32,
) -> Vec<u8> {
    if x_axis {
        let (dw, mut dst) = (taps.len(), vec![0_u8; sh * taps.len() * ch]);
        for y in 0..sh {
            let rin = &src[y * sw * ch..(y + 1) * sw * ch];
            let rout = &mut dst[y * dw * ch..(y + 1) * dw * ch];
            for (x, (st, ws)) in taps.iter().enumerate() {
                let mut acc = [0_i64; 4];
                for (k, &w) in ws.iter().enumerate() {
                    let s = (st + k).min(sw - 1) * ch;
                    for (c, a) in acc.iter_mut().take(ch).enumerate() {
                        *a += i64::from(rin[s + c]) * w;
                    }
                }
                let out_idx = x * ch;
                for (c, &a) in acc.iter().take(ch).enumerate() {
                    rout[out_idx + c] = (a >> shift).clamp(0, 255) as u8;
                }
            }
        }
        dst
    } else {
        let (stride, mut dst) = (sw * ch, vec![0_u8; taps.len() * sw * ch]);
        let mut row = vec![0_i64; stride];
        for (y, (st, ws)) in taps.iter().enumerate() {
            row.fill(0);
            for (k, &w) in ws.iter().enumerate() {
                let s = (st + k).min(sh - 1) * stride;
                for (o, &i) in row.iter_mut().zip(&src[s..s + stride]) {
                    *o += i64::from(i) * w;
                }
            }
            let rout = &mut dst[y * stride..(y + 1) * stride];
            for (o, &a) in rout.iter_mut().zip(&row) {
                *o = (a >> shift).clamp(0, 255) as u8;
            }
        }
        dst
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_qt_taps_and_scales_rgb_and_gray() {
        assert_eq!(
            down_taps(3, 2),
            vec![(0, vec![10923, 5461]), (1, vec![5461, 10923])]
        );
        assert_eq!(
            up_taps(2, 4),
            vec![
                (0, vec![256, 0]),
                (0, vec![192, 64]),
                (0, vec![64, 192]),
                (1, vec![256, 0])
            ]
        );
        let (rgb, l) = smooth_scale(
            &[0, 0, 0, 1, 1, 1, 2, 2, 2, 3, 3, 3],
            2,
            2,
            PixelLayout::Rgb8,
            1,
            1,
        )
        .expect("scale");
        assert_eq!((rgb, l), (vec![1, 1, 1], PixelLayout::Rgb8));
        let (gr, gl) = smooth_scale(&[10, 90], 2, 1, PixelLayout::Gray8, 1, 1).expect("gray");
        assert_eq!((gr, gl), (vec![50, 50, 50], PixelLayout::Rgb8));
    }

    #[test]
    fn downscales_128x128_to_48x48_without_overflow() {
        let rgb = vec![255_u8; 128 * 128 * 3];
        let (out_rgb, l_rgb) =
            smooth_scale(&rgb, 128, 128, PixelLayout::Rgb8, 48, 48).expect("rgb downscale");
        assert_eq!(l_rgb, PixelLayout::Rgb8);
        assert_eq!(out_rgb.len(), 48 * 48 * 3);
        assert!(out_rgb.iter().all(|&v| v == 255));

        let rgba = vec![255_u8; 128 * 128 * 4];
        let (out_rgba, l_rgba) =
            smooth_scale(&rgba, 128, 128, PixelLayout::Rgba8, 48, 48).expect("rgba downscale");
        assert_eq!(l_rgba, PixelLayout::Rgba8);
        assert_eq!(out_rgba.len(), 48 * 48 * 4);
        assert!(out_rgba.iter().all(|&v| v == 255));
    }
}
