//! Small colour helper shared by the painters.

/// Parse `#rrggbb` (or `#rgb`) into an RGB triple in `[0, 1]`.
#[must_use]
pub(crate) fn parse_hex_color(value: &str) -> (f64, f64, f64) {
    let hex = value.trim().strip_prefix('#').unwrap_or(value.trim());
    let expanded;
    let hex = if hex.len() == 3 {
        expanded = hex.chars().flat_map(|ch| [ch, ch]).collect::<String>();
        expanded.as_str()
    } else {
        hex
    };
    if hex.len() != 6 {
        return (0.0, 0.0, 0.0);
    }
    let Ok(value) = u32::from_str_radix(hex, 16) else {
        return (0.0, 0.0, 0.0);
    };
    (
        f64::from((value >> 16) & 0xFF) / 255.0,
        f64::from((value >> 8) & 0xFF) / 255.0,
        f64::from(value & 0xFF) / 255.0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_short_and_long_hex() {
        assert_eq!(parse_hex_color("#000000"), (0.0, 0.0, 0.0));
        assert_eq!(parse_hex_color("#ffffff"), (1.0, 1.0, 1.0));
        assert_eq!(parse_hex_color("#f00"), (1.0, 0.0, 0.0));
        assert_eq!(parse_hex_color("garbage"), (0.0, 0.0, 0.0));
    }
}
