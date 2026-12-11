//! MathJax SVG metrics parsing and text helpers.
//!
//! MathJax emits coordinates in units of 1/1000 em. The `viewBox` is relative to the
//! expression baseline, so `-view_y` is the ascent and `view_y + view_h` is the descent.

use crate::error::MathError;

/// Parsed geometry of a MathJax SVG, in MathJax units (1 em = 1000 units).
#[derive(Clone, Debug, PartialEq)]
pub struct MathMetrics {
    /// `viewBox` minimum x.
    pub view_x: f64,
    /// `viewBox` minimum y (negative for content above the baseline).
    pub view_y: f64,
    /// `viewBox` width.
    pub view_w: f64,
    /// `viewBox` height.
    pub view_h: f64,
    /// Optional MathJax `vertical-align` value in ex units.
    pub baseline_ex: Option<f64>,
}

impl MathMetrics {
    /// Width in painter units for the given em size.
    #[must_use]
    pub fn width_at(&self, em_size: f64) -> f64 {
        self.view_w * em_size / 1000.0
    }

    /// Height in painter units for the given em size.
    #[must_use]
    pub fn height_at(&self, em_size: f64) -> f64 {
        self.view_h * em_size / 1000.0
    }

    /// Distance from the top of the `viewBox` to the baseline (`-view_y`) at the given em size.
    #[must_use]
    pub fn ascent_at(&self, em_size: f64) -> f64 {
        -self.view_y * em_size / 1000.0
    }

    /// Distance from the baseline to the bottom of the `viewBox` at the given em size.
    #[must_use]
    pub fn descent_at(&self, em_size: f64) -> f64 {
        (self.view_y + self.view_h) * em_size / 1000.0
    }
}

/// Parse the `viewBox` (and optional `vertical-align`) from a MathJax SVG.
pub fn parse_math_svg(svg: &str) -> Result<MathMetrics, MathError> {
    let marker = "viewBox=\"";
    let start = svg.find(marker).ok_or(MathError::MissingViewBox)?;
    let rest = &svg[start + marker.len()..];
    let end = rest.find('"').ok_or(MathError::MissingViewBox)?;
    let raw = &rest[..end];
    let mut values = Vec::with_capacity(4);
    for part in raw
        .split(|ch: char| ch.is_whitespace() || ch == ',')
        .filter(|part| !part.is_empty())
    {
        values.push(
            part.parse::<f64>()
                .map_err(|_| MathError::InvalidViewBox(raw.to_string()))?,
        );
    }
    if values.len() != 4 {
        return Err(MathError::InvalidViewBox(raw.to_string()));
    }
    let (view_x, view_y, view_w, view_h) = (values[0], values[1], values[2], values[3]);
    if view_w <= 0.0 || view_h <= 0.0 {
        return Err(MathError::InvalidViewBox(raw.to_string()));
    }
    Ok(MathMetrics {
        view_x,
        view_y,
        view_w,
        view_h,
        baseline_ex: parse_vertical_align(svg),
    })
}

fn parse_vertical_align(svg: &str) -> Option<f64> {
    let marker = "vertical-align:";
    let start = svg.find(marker)?;
    let rest = svg[start + marker.len()..].trim_start();
    let number_len = rest
        .char_indices()
        .take_while(|(_, ch)| ch.is_ascii_digit() || matches!(ch, '-' | '+' | '.'))
        .map(|(index, ch)| index + ch.len_utf8())
        .last()?;
    let number = rest[..number_len].parse::<f64>().ok()?;
    if rest[number_len..].starts_with("ex") {
        Some(number)
    } else {
        None
    }
}

/// MathJax renders TeX errors as an `mmerror` box with the message in `data-mjx-error`.
#[must_use]
pub fn parse_math_error(svg: &str) -> Option<String> {
    let marker = "data-mjx-error=\"";
    let start = svg.find(marker)?;
    let rest = &svg[start + marker.len()..];
    let end = rest.find('"')?;
    Some(unescape_xml(&rest[..end]))
}

fn unescape_xml(value: &str) -> String {
    value
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// Extract the `<svg>` element from MathJax's `<mjx-container>` wrapper.
pub fn inner_svg(container_html: &str) -> Result<String, MathError> {
    let start = container_html.find("<svg").ok_or(MathError::NoSvgElement)?;
    let end = container_html
        .rfind("</svg>")
        .ok_or(MathError::NoSvgElement)?;
    Ok(container_html[start..end + 6].to_string())
}

/// Build a [`MathExpression`](crate::MathExpression) from raw SVG.
pub fn expression_from_svg(
    tex: &str,
    svg: &str,
    display: bool,
    key: &str,
) -> Result<crate::MathExpression, MathError> {
    Ok(crate::MathExpression {
        tex: tex.to_string(),
        display,
        svg: svg.to_string(),
        metrics: parse_math_svg(svg)?,
        key: key.to_string(),
        error: parse_math_error(svg),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const INLINE_X: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="6.4ex" height="2.1ex" role="img" focusable="false" viewBox="0 -677 285.8 943" xmlns:xlink="http://www.w3.org/1999/xlink"><defs><path id="MJX-1-TEX-I-1D465" d="M0 0h10v10H0z"/></defs><g stroke="currentColor" fill="currentColor" stroke-width="0" transform="scale(1,-1)"><use xlink:href="#MJX-1-TEX-I-1D465"/></g></svg>"##;

    #[test]
    fn parses_inline_viewbox() {
        let metrics = parse_math_svg(INLINE_X).unwrap();
        assert_eq!(metrics.view_x, 0.0);
        assert_eq!(metrics.view_y, -677.0);
        assert_eq!(metrics.view_w, 285.8);
        assert_eq!(metrics.view_h, 943.0);
        assert!((metrics.width_at(12.0) - 3.4296).abs() < 1e-9);
        assert!((metrics.height_at(12.0) - 11.316).abs() < 1e-9);
        assert!((metrics.ascent_at(12.0) - 8.124).abs() < 1e-9);
        assert!((metrics.descent_at(12.0) - 3.192).abs() < 1e-9);
    }

    #[test]
    fn parses_fraction_and_integral_shapes() {
        let fraction = r#"<svg viewBox="0 -1080 1000 2000"><g><path d=""/></g></svg>"#;
        let metrics = parse_math_svg(fraction).unwrap();
        assert_eq!(metrics.ascent_at(10.0), 10.8);
        assert_eq!(metrics.descent_at(10.0), 9.2);
        let integral = r#"<svg viewBox="0 -2000 800 3000"></svg>"#;
        let metrics = parse_math_svg(integral).unwrap();
        assert_eq!(metrics.height_at(12.0), 36.0);
    }

    #[test]
    fn parses_error_node_and_unescapes() {
        let svg = r#"<svg viewBox="0 -700 800 900"><g data-mjx-error="Undefined control sequence \invalidcmd &amp; more"></g></svg>"#;
        let error = parse_math_error(svg).unwrap();
        assert_eq!(error, "Undefined control sequence \\invalidcmd & more");
        assert!(parse_math_svg(svg).is_ok());
    }

    #[test]
    fn rejects_missing_and_invalid_viewbox() {
        assert!(parse_math_svg("<svg></svg>").is_err());
        assert!(parse_math_svg(r#"<svg viewBox="0 0 0 10"></svg>"#).is_err());
        assert!(parse_math_svg(r#"<svg viewBox="0 0 a 10"></svg>"#).is_err());
    }

    #[test]
    fn extracts_inner_svg() {
        let html = r#"<mjx-container><svg viewBox="0 0 1 1"></svg></mjx-container>"#;
        assert_eq!(inner_svg(html).unwrap(), r#"<svg viewBox="0 0 1 1"></svg>"#);
        assert!(inner_svg("<div>no svg</div>").is_err());
    }

    #[test]
    fn parses_vertical_align() {
        let svg = r#"<svg viewBox="0 -700 800 900" style="vertical-align: -0.352ex"></svg>"#;
        assert_eq!(parse_math_svg(svg).unwrap().baseline_ex, Some(-0.352));
    }
}
