//! Headless `--render-smoke` verifier: load a project, composite one page and save a PNG.

use anyhow::{anyhow, bail, Context, Result};
use skrivelio_core::Project;
use skrivelio_math::MathClient;
use skrivelio_render::{BackgroundLayer, PageCache, PdfBackgroundWorker, PdfRenderRequest};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Options {
    input: PathBuf,
    output: PathBuf,
    page: usize,
    zoom: f64,
}

/// Run the headless render smoke test and print timings.
pub fn run(args: &[String]) -> Result<()> {
    let options = parse_options(args)?;
    let total_started = Instant::now();

    let load_started = Instant::now();
    let project = Project::load(&options.input)
        .with_context(|| format!("cannot load {}", options.input.display()))?;
    let load_ms = load_started.elapsed().as_secs_f64() * 1000.0;
    if options.page >= project.document.page_order.len() {
        bail!(
            "page {} is out of range (document has {} pages)",
            options.page,
            project.document.page_order.len()
        );
    }
    println!(
        "render-smoke: loaded {} in {load_ms:.1} ms ({} pages, {} assets)",
        options.input.display(),
        project.document.page_order.len(),
        project.assets.len()
    );

    let page_id = &project.document.page_order[options.page];
    let page = project
        .document
        .pages
        .get(page_id)
        .ok_or_else(|| anyhow!("page {page_id} is missing"))?;
    let (page_w, page_h) = page.size_pt();
    println!(
        "render-smoke: page {}/{} · {:.3}×{:.3} pt · zoom {:.3} · {} objects",
        options.page + 1,
        project.document.page_order.len(),
        page_w,
        page_h,
        options.zoom,
        page.objects.len()
    );

    let dpr = 1.0;
    let assets: Arc<BTreeMap<String, Arc<Vec<u8>>>> = Arc::new(
        project
            .assets
            .iter()
            .map(|(sha, asset)| (sha.clone(), Arc::new(asset.data.clone())))
            .collect(),
    );

    let mut cache = PageCache::new(MathClient::new());
    let provider_assets = Arc::clone(&assets);
    cache
        .images_mut()
        .set_provider(Box::new(move |sha| provider_assets.get(sha).cloned()));

    let background_info = pdf_background(&project, options.page)?;
    let background = background_info.as_ref().map(|info| BackgroundLayer {
        asset_sha: &info.asset_sha,
        source_page: info.source_page,
        source_size_pt: info.source_size_pt,
        render_annotations: true,
    });
    let mut worker = PdfBackgroundWorker::new();
    let mut pdf_error = None;
    if let Some(layer) = &background {
        let (target_w, target_h) = layer.target_size(options.zoom, dpr);
        let key = layer.key();
        let bytes = assets
            .get(&key.asset_sha)
            .cloned()
            .ok_or_else(|| anyhow!("PDF asset {} is missing", key.asset_sha))?;
        let started = Instant::now();
        worker
            .request(PdfRenderRequest {
                asset_sha: key.asset_sha.clone(),
                pdf_bytes: bytes,
                source_page: key.source_page,
                width_px: target_w,
                height_px: target_h,
                render_annotations: true,
            })
            .map_err(|error| anyhow!("cannot queue PDF background: {error}"))?;
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut finished = false;
        while !finished && Instant::now() < deadline {
            while let Some(result) = worker.try_recv() {
                if result.key != key {
                    continue;
                }
                finished = true;
                if let Some(error) = result.error {
                    pdf_error = Some(error);
                } else {
                    cache
                        .insert_pdf_result(
                            &result.key,
                            result.width_px,
                            result.height_px,
                            &result.rgba,
                        )
                        .context("cannot cache PDF background raster")?;
                }
            }
            if !finished && !worker.has_pending() {
                break;
            }
            if !finished {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let pdf_ms = started.elapsed().as_secs_f64() * 1000.0;
        if let Some(error) = &pdf_error {
            println!("render-smoke: PDF background unavailable ({pdf_ms:.1} ms): {error}");
        } else {
            println!("render-smoke: PDF background {target_w}×{target_h}px in {pdf_ms:.1} ms");
        }
    } else {
        println!("render-smoke: no PDF background");
    }

    let render_started = Instant::now();
    let rendered = cache
        .page_surface(
            page,
            u64::from(options.page as u32),
            options.zoom,
            dpr,
            background.as_ref(),
        )
        .context("page render failed")?;
    let render_ms = render_started.elapsed().as_secs_f64() * 1000.0;
    println!(
        "render-smoke: page render {render_ms:.1} ms ({}×{} px, pending_pdf={}, cache_hit={})",
        rendered.width_px, rendered.height_px, rendered.pending_pdf, rendered.cache_hit
    );

    if let Some(parent) = options.output.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    let save_started = Instant::now();
    {
        let mut file = std::fs::File::create(&options.output)
            .with_context(|| format!("cannot create {}", options.output.display()))?;
        rendered
            .surface
            .write_to_png(&mut file)
            .with_context(|| format!("cannot write {}", options.output.display()))?;
    }
    let save_ms = save_started.elapsed().as_secs_f64() * 1000.0;
    let metadata = std::fs::metadata(&options.output)
        .with_context(|| format!("cannot stat {}", options.output.display()))?;
    println!(
        "render-smoke: saved {} ({} bytes, {}×{} px) in {save_ms:.1} ms",
        options.output.display(),
        metadata.len(),
        rendered.width_px,
        rendered.height_px
    );
    println!(
        "render-smoke: total {:.1} ms",
        total_started.elapsed().as_secs_f64() * 1000.0
    );
    worker.shutdown();
    Ok(())
}

fn parse_options(args: &[String]) -> Result<Options> {
    let mut positional = Vec::new();
    let mut page = 0usize;
    let mut zoom = 1.0_f64;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--page" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| anyhow!("--page needs a value"))?;
                page = value
                    .parse()
                    .with_context(|| format!("invalid --page value {value:?}"))?;
                index += 2;
            }
            "--zoom" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| anyhow!("--zoom needs a value"))?;
                zoom = value
                    .parse()
                    .with_context(|| format!("invalid --zoom value {value:?}"))?;
                index += 2;
            }
            value if value.starts_with("--") => {
                bail!("unknown option {value}");
            }
            value => {
                positional.push(value.to_string());
                index += 1;
            }
        }
    }
    if positional.len() != 2 {
        bail!(
            "usage: skrivelio --render-smoke <input.skrivelio|input.techdoc> <output.png> \
             [--page N] [--zoom Z]"
        );
    }
    if !zoom.is_finite() || zoom <= 0.0 {
        bail!("--zoom must be a positive number");
    }
    Ok(Options {
        input: PathBuf::from(&positional[0]),
        output: PathBuf::from(&positional[1]),
        page,
        zoom,
    })
}

struct PdfBackgroundInfo {
    asset_sha: String,
    source_page: usize,
    source_size_pt: (f64, f64),
}

fn pdf_background(project: &Project, page_index: usize) -> Result<Option<PdfBackgroundInfo>> {
    let page_id = &project.document.page_order[page_index];
    let page = project
        .document
        .pages
        .get(page_id)
        .ok_or_else(|| anyhow!("page {page_id} is missing"))?;
    if page.background.kind != "pdf" {
        return Ok(None);
    }
    let sha = page
        .background
        .asset
        .clone()
        .ok_or_else(|| anyhow!("PDF page has no asset"))?;
    let asset = project
        .assets
        .get(&sha)
        .ok_or_else(|| anyhow!("PDF asset {sha} is missing"))?;
    let info = skrivelio_pdf::inspect_pdf_bytes(&asset.data)
        .with_context(|| format!("cannot inspect PDF {sha}"))?;
    let source_page = page.background.source_page.max(0) as usize;
    let source = info
        .pages
        .get(source_page)
        .ok_or_else(|| anyhow!("PDF source page {source_page} is missing"))?
        .visible_size_pt();
    Ok(Some(PdfBackgroundInfo {
        asset_sha: sha,
        source_page,
        source_size_pt: source,
    }))
}
