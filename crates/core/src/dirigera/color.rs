//! Between CIE xy (what the shared lamp driver speaks) and the hub's colour
//! hue (0 to 360 degrees) and saturation (0 to 1).

use crate::hue::color::hex_to_xy;

/// Hue and saturation of the sRGB colour nearest to an xy point.
pub fn xy_to_hs(x: f64, y: f64) -> (f64, f64) {
    if y <= 0.0 {
        return (0.0, 0.0);
    }
    let (cx, cz) = (x / y, (1.0 - x - y) / y);
    let linear = [
        3.2406 * cx - 1.5372 - 0.4986 * cz,
        -0.9689 * cx + 1.8758 + 0.0415 * cz,
        0.0557 * cx - 0.2040 + 1.0570 * cz,
    ]
    .map(|c| c.max(0.0));
    let peak = linear.into_iter().fold(f64::MIN_POSITIVE, f64::max);
    let [r, g, b] = linear.map(|c| {
        let c = c / peak;
        if c > 0.003_130_8 {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        } else {
            12.92 * c
        }
    });
    // Brightest channel is 1 after scaling, so saturation is 1 - min.
    let min = r.min(g).min(b);
    let spread = 1.0 - min;
    if spread < 1e-9 {
        return (0.0, 0.0);
    }
    let hue = if r >= g && r >= b {
        60.0 * ((g - b) / spread).rem_euclid(6.0)
    } else if g >= b {
        60.0 * ((b - r) / spread + 2.0)
    } else {
        60.0 * ((r - g) / spread + 4.0)
    };
    let round = |v: f64, to: f64| (v * to).round() / to;
    (round(hue, 10.0) % 360.0, round(spread, 1000.0))
}

/// The xy point of a fully bright colour with this hue and saturation.
pub fn hs_to_xy(hue: f64, saturation: f64) -> (f64, f64) {
    let channel = |n: f64| {
        let k = (n + hue / 60.0).rem_euclid(6.0);
        let v = 1.0 - saturation.clamp(0.0, 1.0) * k.min(4.0 - k).clamp(0.0, 1.0);
        (v * 255.0).round() as u8
    };
    let hex = format!(
        "#{:02x}{:02x}{:02x}",
        channel(5.0),
        channel(3.0),
        channel(1.0)
    );
    hex_to_xy(&hex).unwrap_or((0.3127, 0.329))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_colours_come_out_as_the_expected_hue() {
        for (hex, hue, saturation) in [
            ("#ff0000", 0.0, 1.0),
            ("#00ff00", 120.0, 1.0),
            ("#0000ff", 240.0, 1.0),
            ("#2f7bff", 218.1, 0.816),
            ("#ff9500", 35.1, 1.0),
        ] {
            let (x, y) = hex_to_xy(hex).unwrap();
            let (h, s) = xy_to_hs(x, y);
            // xy is rounded to four decimals on the way in: allow a little.
            assert!(
                (h - hue).abs() < 1.5 || (h - hue).abs() > 358.5,
                "{hex}: hue {h}"
            );
            assert!((s - saturation).abs() < 0.02, "{hex}: saturation {s}");
        }
        assert_eq!(xy_to_hs(0.3127, 0.329).1, 0.0);
    }

    #[test]
    fn hue_and_saturation_survive_the_round_trip() {
        for (hue, saturation) in [(30.0, 1.0), (200.0, 0.5), (300.0, 0.8)] {
            let (x, y) = hs_to_xy(hue, saturation);
            let (h, s) = xy_to_hs(x, y);
            assert!((h - hue).abs() < 2.0, "hue {hue} came back as {h}");
            assert!(
                (s - saturation).abs() < 0.03,
                "saturation {saturation} came back as {s}"
            );
        }
    }
}
