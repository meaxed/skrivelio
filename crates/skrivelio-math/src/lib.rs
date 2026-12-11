//! `skrivelio-math` — MathJax SVG service, metrics, cache and rasterization.
//!
//! This crate has **zero GTK/Cairo/Pango dependencies** so it can be shared by the renderer, the
//! PDF exporter and headless tools.

#![deny(missing_docs)]

mod cache;
mod client;
mod error;
mod metrics;
mod render;

pub use cache::{default_cache_dir, MathCache, DEFAULT_MEMORY_LIMIT};
pub use client::{
    default_script_path, MathClient, MathExpression, DEFAULT_TIMEOUT_SECS, MATHJAX_VERSION,
};
pub use error::MathError;
pub use metrics::{expression_from_svg, inner_svg, parse_math_error, parse_math_svg, MathMetrics};
pub use render::{render_svg_bgra, render_svg_pixmap, render_svg_png, render_svg_rgba, svg_tree};
pub use tiny_skia;
pub use usvg;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colored_only_replaces_non_black() {
        let expression = MathExpression {
            tex: "x".to_string(),
            display: false,
            svg: "<svg stroke=\"currentColor\"></svg>".to_string(),
            metrics: MathMetrics {
                view_x: 0.0,
                view_y: -700.0,
                view_w: 500.0,
                view_h: 900.0,
                baseline_ex: None,
            },
            key: "k".to_string(),
            error: None,
        };
        assert_eq!(
            expression.colored("#000000"),
            "<svg stroke=\"currentColor\"></svg>"
        );
        assert_eq!(
            expression.colored("#ff0000"),
            "<svg stroke=\"#ff0000\"></svg>"
        );
    }
}
