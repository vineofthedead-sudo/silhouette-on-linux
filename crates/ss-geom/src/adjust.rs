//! Deterministic raster adjustments (saturation, contrast, brightness) for placed images.
//!
//! Saturation scales OKLab chroma, so lightness and hue are kept; contrast and brightness are
//! linear on the sRGB-encoded values. Alpha is never touched.

use crate::trace::srgb_to_linear_table;

/// Largest magnitude of each adjustment, as shown in the UI.
pub const ADJUST_RANGE: f32 = 100.0;

const ENCODE_STEPS: usize = 16_384;
/// Brightness `+100` lifts every channel by this fraction of the full range.
const BRIGHTNESS_SPAN: f32 = 0.5;

/// True when the three amounts leave every pixel unchanged.
pub fn is_identity(saturation: f32, contrast: f32, brightness: f32) -> bool {
    [saturation, contrast, brightness].iter().all(|v| v.abs() < 1e-4)
}

fn encode_table() -> Vec<f32> {
    (0..ENCODE_STEPS)
        .map(|i| {
            let c = i as f64 / (ENCODE_STEPS - 1) as f64;
            (if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }) as f32
        })
        .collect()
}

fn to_oklab(r: f32, g: f32, b: f32) -> [f32; 3] {
    let l = (0.412_221_47 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

fn from_oklab([l, a, b]: [f32; 3]) -> [f32; 3] {
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;
    let (l3, m3, s3) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    [
        4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_93 * s3,
        -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_4 * s3,
        -0.004_196_086_3 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3,
    ]
}

/// Adjusts an RGBA8 buffer in place. Each amount is in `-100.0..=100.0` (values outside are
/// clamped): saturation `-100` is greyscale and `+100` doubles chroma, contrast scales distance
/// from mid-grey by `1 + contrast/100`, and brightness `±100` shifts channels by half the range.
pub fn adjust_rgba(rgba: &mut [u8], saturation: f32, contrast: f32, brightness: f32) {
    let sat = saturation.clamp(-ADJUST_RANGE, ADJUST_RANGE);
    let con = contrast.clamp(-ADJUST_RANGE, ADJUST_RANGE);
    let bri = brightness.clamp(-ADJUST_RANGE, ADJUST_RANGE);
    if is_identity(sat, con, bri) {
        return;
    }
    let chroma = 1.0 + sat / ADJUST_RANGE;
    let slope = 1.0 + con / ADJUST_RANGE;
    let offset = bri / ADJUST_RANGE * BRIGHTNESS_SPAN;
    let desaturate = sat.abs() >= 1e-4;
    let tone = con.abs() >= 1e-4 || bri.abs() >= 1e-4;

    let decode: Vec<f32> = srgb_to_linear_table().iter().map(|&v| v as f32).collect();
    let encode = if desaturate { encode_table() } else { Vec::new() };
    let to_srgb = |lin: f32| encode[(lin.clamp(0.0, 1.0) * (ENCODE_STEPS - 1) as f32 + 0.5) as usize];

    for px in rgba.as_chunks_mut::<4>().0 {
        let mut c = if desaturate {
            let [l, a, b] = to_oklab(decode[usize::from(px[0])], decode[usize::from(px[1])], decode[usize::from(px[2])]);
            let [r, g, bl] = from_oklab([l, a * chroma, b * chroma]);
            [to_srgb(r), to_srgb(g), to_srgb(bl)]
        } else {
            [f32::from(px[0]) / 255.0, f32::from(px[1]) / 255.0, f32::from(px[2]) / 255.0]
        };
        if tone {
            for v in &mut c {
                *v = (*v - 0.5) * slope + 0.5 + offset;
            }
        }
        for (dst, v) in px.iter_mut().zip(c) {
            *dst = (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Relative luminance (linear light, 0..=1).
    fn lum(p: &[u8]) -> f32 {
        let lin = |v: u8| (f32::from(v) / 255.0).powf(2.2);
        0.2126 * lin(p[0]) + 0.7152 * lin(p[1]) + 0.0722 * lin(p[2])
    }

    const SAMPLE: [u8; 16] = [200, 40, 40, 255, 20, 90, 200, 128, 245, 205, 80, 0, 128, 128, 128, 255];

    #[test]
    fn zero_adjustments_leave_pixels_byte_identical() {
        let mut px = SAMPLE;
        adjust_rgba(&mut px, 0.0, 0.0, 0.0);
        assert_eq!(px, SAMPLE);
        assert!(is_identity(0.0, 0.0, 0.00001));
    }

    #[test]
    fn full_desaturation_is_grey_and_keeps_lightness_and_alpha() {
        let mut px = SAMPLE;
        adjust_rgba(&mut px, -100.0, 0.0, 0.0);
        for (out, src) in px.chunks(4).zip(SAMPLE.chunks(4)) {
            assert!(out[0].abs_diff(out[1]) <= 1 && out[1].abs_diff(out[2]) <= 1, "{out:?} is not grey");
            assert_eq!(out[3], src[3], "alpha is untouched");
            assert!((lum(out) - lum(src)).abs() < 0.05, "lightness is kept: {out:?} vs {src:?}");
        }
    }

    #[test]
    fn positive_saturation_raises_chroma_and_negative_lowers_it() {
        let spread = |p: &[u8]| i32::from(p[..3].iter().max().copied().unwrap()) - i32::from(p[..3].iter().min().copied().unwrap());
        let (mut more, mut less) = (SAMPLE, SAMPLE);
        adjust_rgba(&mut more, 50.0, 0.0, 0.0);
        adjust_rgba(&mut less, -50.0, 0.0, 0.0);
        for i in [0, 4] {
            assert!(spread(&more[i..i + 3]) > spread(&SAMPLE[i..i + 3]));
            assert!(spread(&less[i..i + 3]) < spread(&SAMPLE[i..i + 3]));
        }
    }

    #[test]
    fn contrast_and_brightness_are_linear_and_clamped() {
        let mut mid = [64u8, 128, 192, 255];
        adjust_rgba(&mut mid, 0.0, 100.0, 0.0);
        assert!(mid[1].abs_diff(128) <= 1, "mid grey stays");
        assert!(mid[0] < 64 && mid[2] > 192, "contrast spreads away from grey: {mid:?}");
        let mut flat = [100u8, 100, 100, 255];
        adjust_rgba(&mut flat, 0.0, -100.0, 0.0);
        assert!(flat[0].abs_diff(128) <= 1, "contrast -100 flattens to grey: {flat:?}");
        let mut bright = [100u8, 100, 100, 7];
        adjust_rgba(&mut bright, 0.0, 0.0, 100.0);
        assert_eq!(bright, [228, 228, 228, 7]);
        let mut dark = [100u8, 100, 100, 255];
        adjust_rgba(&mut dark, 0.0, 0.0, -100.0);
        assert_eq!(dark[0], 0);
    }

    #[test]
    fn adjustment_is_deterministic_and_clamps_out_of_range_amounts() {
        let (mut a, mut b, mut c) = (SAMPLE, SAMPLE, SAMPLE);
        adjust_rgba(&mut a, 37.0, -12.0, 9.0);
        adjust_rgba(&mut b, 37.0, -12.0, 9.0);
        assert_eq!(a, b);
        adjust_rgba(&mut b, 5000.0, 0.0, 0.0);
        adjust_rgba(&mut c, 100.0, 0.0, 0.0);
        let mut d = SAMPLE;
        adjust_rgba(&mut d, 5000.0, 0.0, 0.0);
        assert_eq!(d, c, "amounts beyond +-100 clamp to +-100");
    }
}
