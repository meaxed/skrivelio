//! App-level PDF export wrapper and headless `--export-pdf` CLI.

use skrivelio_core::Project;
use skrivelio_math::MathClient;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

/// Export selected zero-based pages from a project to a PDF byte buffer.
pub fn export_project_pdf<F>(
    project: &Project,
    page_indices: &[usize],
    math: &mut MathClient,
    on_progress: F,
    cancel_flag: &AtomicBool,
) -> Result<Vec<u8>, String>
where
    F: FnMut(usize, usize),
{
    skrivelio_pdf::export_document_pdf(project, page_indices, math, on_progress, cancel_flag)
        .map_err(|error| error.to_string())
}

/// Headless CLI: `--export-pdf <input> <output.pdf> [--page N]`.
pub fn run_cli(input: &Path, output: &Path, page: Option<usize>) -> Result<usize, String> {
    let started = Instant::now();
    let project = Project::load(input)
        .map_err(|error| format!("cannot load {}: {error}", input.display()))?;
    let page_indices: Vec<usize> = match page {
        Some(index) => {
            if index >= project.document.page_order.len() {
                return Err(format!(
                    "page {index} is out of range (document has {} pages)",
                    project.document.page_order.len()
                ));
            }
            vec![index]
        }
        None => (0..project.document.page_order.len()).collect(),
    };
    if page_indices.is_empty() {
        return Err("document has no pages".to_string());
    }
    let mut math = MathClient::new();
    let cancel = AtomicBool::new(false);
    let bytes = export_project_pdf(
        &project,
        &page_indices,
        &mut math,
        |_done, _total| {},
        &cancel,
    )?;
    skrivelio_pdf::write_pdf_atomic(output, &bytes).map_err(|error| error.to_string())?;
    let elapsed = started.elapsed().as_secs_f64() * 1000.0;
    let size = std::fs::metadata(output)
        .map(|meta| meta.len())
        .unwrap_or(0);
    println!(
        "export-pdf: loaded {} ({} pages)",
        input.display(),
        project.document.page_order.len()
    );
    println!("export-pdf: wrote {} page(s)", page_indices.len());
    println!(
        "export-pdf: saved {} ({} bytes) in {:.1} ms",
        output.display(),
        size,
        elapsed
    );
    Ok(page_indices.len())
}

/// Suggested PDF output path for a project.
#[must_use]
pub fn default_export_path(project_path: Option<&Path>, display_name: &str) -> PathBuf {
    if let Some(path) = project_path {
        return path.with_extension("pdf");
    }
    Path::new(display_name).with_extension("pdf")
}
