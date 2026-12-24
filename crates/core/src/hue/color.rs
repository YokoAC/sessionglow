//! sRGB to CIE xy, the colour space CLIP v2 uses.

/// Convert `#rrggbb` to CIE xy (D65), rounded to four decimals. The bridge
/// clamps the point to each lamp's gamut itself.
pub fn hex_to_xy(hex: &str) -> Option<(f64, f64)> {
    let digits = hex.strip_prefix('#')?;
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let rgb = u32::from_str_radix(digits, 16).ok()?;
    let linear = |shift: u32| {
        let c = f64::from((rgb >> shift) & 0xff) / 255.0;
        if c > 0.04045 {
            ((c + 0.055) / 1.055).powf(2.4)
        } else {
            c / 12.92
        }
    };
    let (r, g, b) = (linear(16), linear(8), linear(0));
    let x = r * 0.4124 + g * 0.3576 + b * 0.1805;
    let y = r * 0.2126 + g * 0.7152 + b * 0.0722;
    let z = r * 0.0193 + g * 0.1192 + b * 0.9505;
    let sum = x + y + z;
    if sum == 0.0 {
        return Some((0.3127, 0.329)); // black has no chromaticity: use the white point
    }
    let round = |v: f64| (v * 10_000.0).round() / 10_000.0;
    Some((round(x / sum), round(y / sum)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primaries_and_white() {
        assert_eq!(hex_to_xy("#ff0000"), Some((0.6401, 0.33)));
        assert_eq!(hex_to_xy("#00FF00"), Some((0.3, 0.6)));
        assert_eq!(hex_to_xy("#0000ff"), Some((0.15, 0.06)));
        assert_eq!(hex_to_xy("#ffffff"), Some((0.3127, 0.329)));
        assert_eq!(hex_to_xy("#000000"), Some((0.3127, 0.329)));
    }

    #[test]
    fn rejects_anything_but_six_hex_digits() {
        for bad in [
            "ff0000", "#ff00", "#ff00000", "#gg0000", "#+f0000", "red", "",
        ] {
            assert_eq!(hex_to_xy(bad), None, "{bad}");
        }
    }
}
