//! M6.5 drag-performance regression tests.

use image::{ImageFormat, Rgba, RgbaImage};
use skrivelio_core::geometry::Rect;
use skrivelio_core::model::{ImageObject, Object, Page, TextBoxObject};
use skrivelio_core::text_model::{MathRun, Run, TextBlock, TextBoxContent, TextRun};
use skrivelio_math::MathClient;
use skrivelio_render::{render_objects_surface, BackgroundLayer, PageCache, PdfRenderKey};
use std::collections::HashSet;
use std::io::Cursor;
use std::sync::Arc;
use std::time::Instant;

fn offscreen_math() -> MathClient {
    MathClient::new().with_script("/nonexistent")
}

fn text_object(id: &str, rect: Rect, with_math: bool) -> Object {
    let mut runs = vec![Run::Text(TextRun::new("Drag performance text "))];
    if with_math {
        runs.push(Run::Math(MathRun::new(r"\sum_{i=0}^{n} i^2")));
    }
    Object::TextBox(TextBoxObject::new(
        id,
        rect,
        TextBoxContent {
            blocks: vec![TextBlock {
                runs,
                ..TextBlock::default()
            }],
            ..TextBoxContent::default()
        },
    ))
}

fn png_bytes(width: u32, height: u32) -> Vec<u8> {
    let image = RgbaImage::from_pixel(width, height, Rgba([30, 120, 200, 255]));
    let mut cursor = Cursor::new(Vec::new());
    image.write_to(&mut cursor, ImageFormat::Png).unwrap();
    cursor.into_inner()
}

#[test]
fn excluded_base_cache_hits_and_invalidates() {
    let mut cache = PageCache::new(offscreen_math());
    let mut page = Page::with_id("p", (200.0, 200.0));
    page.objects
        .push(Object::rect("a", Rect::new(10.0, 10.0, 40.0, 40.0)));
    page.objects
        .push(Object::rect("b", Rect::new(60.0, 10.0, 40.0, 40.0)));
    let exclude_a = HashSet::from(["a".to_string()]);
    let exclude_b = HashSet::from(["b".to_string()]);

    let first = cache
        .page_surface_excluding(&page, 1, 1.0, 1.0, None, &exclude_a)
        .unwrap();
    assert!(!first.cache_hit);
    let second = cache
        .page_surface_excluding(&page, 1, 1.0, 1.0, None, &exclude_a)
        .unwrap();
    assert!(second.cache_hit, "same excluded base must be a cache hit");

    let changed_revision = cache
        .page_surface_excluding(&page, 2, 1.0, 1.0, None, &exclude_a)
        .unwrap();
    assert!(!changed_revision.cache_hit);
    let changed_exclude = cache
        .page_surface_excluding(&page, 2, 1.0, 1.0, None, &exclude_b)
        .unwrap();
    assert!(!changed_exclude.cache_hit);

    cache.invalidate_page("p");
    let after_invalidate = cache
        .page_surface_excluding(&page, 2, 1.0, 1.0, None, &exclude_b)
        .unwrap();
    assert!(!after_invalidate.cache_hit);

    cache.clear_excluded_base();
    let after_clear = cache
        .page_surface_excluding(&page, 2, 1.0, 1.0, None, &exclude_b)
        .unwrap();
    assert!(!after_clear.cache_hit);
}

#[test]
fn sixty_drag_frames_use_cached_base_and_selection_surface() {
    let script = skrivelio_math::default_script_path();
    let has_math = script.exists();
    let math = if has_math {
        MathClient::new().with_script(script)
    } else {
        offscreen_math()
    };

    let mut page = Page::with_id("drag", (595.0, 842.0));
    let png = Arc::new(png_bytes(1200, 900));
    let image = ImageObject::new(
        "photo",
        Rect::new(80.0, 120.0, 360.0, 270.0),
        "photo-sha",
        (1200, 900),
        [0.0, 0.0, 1.0, 1.0],
    );
    page.objects.push(Object::Image(image.clone()));
    page.objects.push(text_object(
        "caption",
        Rect::new(80.0, 410.0, 360.0, 80.0),
        has_math,
    ));

    let zoom = 1.5_f64;
    let dpr = 1.0_f64;
    let scale = zoom * dpr;
    let mut cache = PageCache::new(math);
    cache.images_mut().set_provider(Box::new(move |sha| {
        (sha == "photo-sha").then(|| Arc::clone(&png))
    }));

    let sha = "d".repeat(64);
    let background = BackgroundLayer {
        asset_sha: &sha,
        source_page: 0,
        source_size_pt: (595.0, 842.0),
        render_annotations: true,
    };
    let (pdf_w, pdf_h) = background.target_size(zoom, dpr);
    let pdf_rgba = vec![245u8; (pdf_w * pdf_h * 4) as usize];
    cache
        .insert_pdf_result(&PdfRenderKey::new(&sha, 0), pdf_w, pdf_h, &pdf_rgba)
        .unwrap();

    let exclude = HashSet::from(["photo".to_string()]);
    // Warm the excluded PDF-backed base and the cached moving selection surface.
    let warm = cache
        .page_surface_excluding(&page, 1, zoom, dpr, Some(&background), &exclude)
        .unwrap();
    assert!(!warm.cache_hit);
    let drag_surface = {
        let (math, images) = cache.parts_mut();
        render_objects_surface(
            std::slice::from_ref(&Object::Image(image)),
            Rect::new(80.0, 120.0, 360.0, 270.0),
            scale,
            math,
            images,
        )
        .unwrap()
    };

    let page_w = (595.0 * scale).ceil() as i32;
    let page_h = (842.0 * scale).ceil() as i32;
    let target = cairo::ImageSurface::create(cairo::Format::ARgb32, page_w, page_h).unwrap();
    let cr = cairo::Context::new(&target).unwrap();

    let started = Instant::now();
    let frames = 60;
    for frame in 0..frames {
        let render = cache
            .page_surface_excluding(&page, 1, zoom, dpr, Some(&background), &exclude)
            .unwrap();
        assert!(render.cache_hit, "frame {frame} must hit the excluded base");
        let _ = cr.save();
        let _ = cr.set_source_surface(&render.surface, 0.0, 0.0);
        cr.paint().unwrap();
        let dx = f64::from(frame) * 2.0;
        let dy = f64::from(frame);
        let _ = cr.set_source_surface(&drag_surface, dx, dy);
        let pattern = cr.source();
        pattern.set_filter(cairo::Filter::Fast);
        cr.paint().unwrap();
        let _ = cr.restore();
    }
    let elapsed = started.elapsed();
    let mean_ms = elapsed.as_secs_f64() * 1000.0 / f64::from(frames);
    eprintln!(
        "drag benchmark: {frames} frames in {:.3} ms, mean {mean_ms:.4} ms/frame ({} build)",
        elapsed.as_secs_f64() * 1000.0,
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
    assert!(
        mean_ms < 5.0,
        "cached drag frames averaged {mean_ms:.4} ms/frame (must be < 5 ms)"
    );
}
