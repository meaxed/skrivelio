//! Skrivelio desktop application entry point.

mod canvas;
mod canvas_widget;
mod crop_dialog;
mod document_export;
mod editor_state;
mod equation_dialog;
mod export_dialog;
mod file_ops;
mod image_import;
mod keybind_dialog;
mod keybinds;
mod math_popup;
mod page_extension_dialog;
mod page_sidebar;
#[cfg(test)]
mod pdf_background_tests;
mod pdf_import;
mod properties_panel;
mod recent;
mod smoke;
mod tool_icons;
mod tools;
mod window;

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(index) = args.iter().position(|arg| arg == "--render-smoke") {
        return match smoke::run(&args[index + 1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("render-smoke error: {error:#}");
                ExitCode::FAILURE
            }
        };
    }
    if let Some(index) = args.iter().position(|arg| arg == "--export-pdf") {
        return match run_export_pdf(&args[index + 1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("export-pdf error: {error}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        print_help();
        return ExitCode::SUCCESS;
    }
    let initial: Option<PathBuf> = args
        .iter()
        .find(|arg| !arg.starts_with('-'))
        .map(PathBuf::from);
    match window::run(initial) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("skrivelio error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run_export_pdf(args: &[String]) -> Result<(), String> {
    let mut positional = Vec::new();
    let mut page = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--page" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| "--page needs a value".to_string())?;
                page = Some(
                    value
                        .parse::<usize>()
                        .map_err(|_| format!("invalid --page value {value:?}"))?,
                );
                index += 2;
            }
            value if value.starts_with("--") => {
                return Err(format!("unknown option {value}"));
            }
            value => {
                positional.push(value.to_string());
                index += 1;
            }
        }
    }
    if positional.len() != 2 {
        return Err("usage: skrivelio --export-pdf <input> <output.pdf> [--page N]".to_string());
    }
    document_export::run_cli(
        std::path::Path::new(&positional[0]),
        std::path::Path::new(&positional[1]),
        page,
    )
    .map(|_| ())
}

fn print_help() {
    println!(
        "Skrivelio — technical document and math editor\n\
         \n\
         Usage:\n\
           skrivelio [document.skrivelio|document.techdoc]\n\
           skrivelio --render-smoke <input> <output.png> [--page N] [--zoom Z]\n\
           skrivelio --export-pdf <input> <output.pdf> [--page N]\n\
         \n\
         The render-smoke and export-pdf modes are fully headless and do not require a display."
    );
}
