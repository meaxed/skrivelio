//! PDF export dialog with page scope, background progress and cancellation.

use crate::canvas;
use crate::document_export;
use gtk4::prelude::*;
use gtk4::{gio, glib};
use skrivelio_math::MathClient;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

enum Message {
    Progress(usize, usize),
    Done(Result<(PathBuf, usize, f64), String>),
}

/// Open the export dialog for the current canvas project.
pub fn open(parent: &gtk4::ApplicationWindow, state: &Rc<RefCell<canvas::Canvas>>) {
    let project = canvas::project_snapshot(state);
    let display_name = canvas::display_name(state);
    let project_path = canvas::project_path(state);
    let current_page = canvas::active_page_index(state);
    let page_count = project.document.page_order.len();

    let window = gtk4::Window::builder()
        .title("Export PDF")
        .transient_for(parent)
        .modal(true)
        .default_width(520)
        .default_height(240)
        .build();

    let scope = gtk4::DropDown::from_strings(&["All pages", "Current page"]);
    let scope_label = gtk4::Label::new(Some(&format!("Pages 1–{page_count}")));
    scope_label.set_xalign(0.0);
    let progress = gtk4::ProgressBar::new();
    progress.set_show_text(true);
    let status = gtk4::Label::new(Some("Choose an output file and press Export."));
    status.set_xalign(0.0);
    status.set_wrap(true);
    let cancel = gtk4::Button::with_label("Cancel");
    let export = gtk4::Button::with_label("Export…");
    let buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    buttons.set_halign(gtk4::Align::End);
    buttons.append(&cancel);
    buttons.append(&export);

    let layout = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    layout.set_margin_top(12);
    layout.set_margin_bottom(12);
    layout.set_margin_start(12);
    layout.set_margin_end(12);
    layout.append(&scope_label);
    layout.append(&scope);
    layout.append(&progress);
    layout.append(&status);
    layout.append(&buttons);
    window.set_child(Some(&layout));

    let cancel_flag = Arc::new(AtomicBool::new(false));
    {
        let flag = Arc::clone(&cancel_flag);
        let window = window.clone();
        cancel.connect_clicked(move |_| {
            flag.store(true, Ordering::Relaxed);
            window.close();
        });
    }
    {
        let window = window.clone();
        let status = status.clone();
        let progress = progress.clone();
        let cancel_flag = Arc::clone(&cancel_flag);
        let scope = scope.clone();
        let project = project.clone();
        let display_name = display_name.clone();
        let project_path = project_path.clone();
        export.connect_clicked(move |_| {
            cancel_flag.store(false, Ordering::Relaxed);
            let selected_scope = scope.selected();
            let page_indices: Vec<usize> = if selected_scope == 1 {
                vec![current_page]
            } else {
                (0..project.document.page_order.len()).collect()
            };
            if page_indices.is_empty() {
                status.set_text("The document has no pages to export.");
                return;
            }
            let default_path =
                document_export::default_export_path(project_path.as_deref(), &display_name);
            let dialog = gtk4::FileDialog::builder()
                .title("Export PDF")
                .modal(true)
                .initial_name(default_path.file_name().map_or_else(
                    || "document.pdf".to_string(),
                    |name| name.to_string_lossy().into_owned(),
                ))
                .build();
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some("PDF documents"));
            filter.add_pattern("*.pdf");
            let filters = gio::ListStore::new::<gtk4::FileFilter>();
            filters.append(&filter);
            dialog.set_filters(Some(&filters));

            let status_callback = status.clone();
            let progress_callback = progress.clone();
            let cancel_flag_callback = Arc::clone(&cancel_flag);
            let project = project.clone();
            dialog.save(Some(&window), gio::Cancellable::NONE, move |result| {
                let Ok(file) = result else {
                    return;
                };
                let Some(mut path) = file.path() else {
                    return;
                };
                if path
                    .extension()
                    .and_then(|value| value.to_str())
                    .map(|value| value.eq_ignore_ascii_case("pdf"))
                    != Some(true)
                {
                    path.set_extension("pdf");
                }
                let total = page_indices.len();
                progress_callback.set_fraction(0.0);
                progress_callback.set_text(Some(&format!("0 / {total}")));
                status_callback.set_text("Exporting…");
                let (sender, receiver) = mpsc::channel();
                let output = path.clone();
                let cancel_for_thread = Arc::clone(&cancel_flag_callback);
                std::thread::spawn(move || {
                    let started = Instant::now();
                    let mut math = MathClient::new();
                    let result = document_export::export_project_pdf(
                        &project,
                        &page_indices,
                        &mut math,
                        |done, total| {
                            let _ = sender.send(Message::Progress(done, total));
                        },
                        &cancel_for_thread,
                    )
                    .and_then(|bytes| {
                        skrivelio_pdf::write_pdf_atomic(&output, &bytes)
                            .map_err(|error| error.to_string())?;
                        let size = bytes.len();
                        Ok((
                            output.clone(),
                            size,
                            started.elapsed().as_secs_f64() * 1000.0,
                        ))
                    });
                    let _ = sender.send(Message::Done(result));
                });
                let receiver: Rc<RefCell<Receiver<Message>>> = Rc::new(RefCell::new(receiver));
                let flag_for_timeout = Arc::clone(&cancel_flag_callback);
                let status_for_timeout = status_callback.clone();
                let progress_for_timeout = progress_callback.clone();
                glib::timeout_add_local(Duration::from_millis(50), move || {
                    let mut done = false;
                    loop {
                        let message = receiver.borrow_mut().try_recv();
                        match message {
                            Ok(Message::Progress(done_count, total)) => {
                                progress_for_timeout
                                    .set_fraction(done_count as f64 / total.max(1) as f64);
                                progress_for_timeout
                                    .set_text(Some(&format!("{done_count} / {total}")));
                            }
                            Ok(Message::Done(result)) => {
                                done = true;
                                match result {
                                    Ok((path, size, elapsed)) => {
                                        progress_for_timeout.set_fraction(1.0);
                                        status_for_timeout.set_text(&format!(
                                            "Exported {} page(s), {} bytes, {:.0} ms → {}",
                                            total,
                                            size,
                                            elapsed,
                                            path.file_name().map_or_else(
                                                || path.display().to_string(),
                                                |name| name.to_string_lossy().into_owned()
                                            )
                                        ));
                                    }
                                    Err(error) => {
                                        if flag_for_timeout.load(Ordering::Relaxed) {
                                            status_for_timeout
                                                .set_text("Export cancelled; output unchanged.");
                                        } else {
                                            status_for_timeout
                                                .set_text(&format!("Export failed: {error}"));
                                        }
                                    }
                                }
                                break;
                            }
                            Err(mpsc::TryRecvError::Empty) => break,
                            Err(mpsc::TryRecvError::Disconnected) => {
                                done = true;
                                break;
                            }
                        }
                    }
                    if done {
                        glib::ControlFlow::Break
                    } else {
                        glib::ControlFlow::Continue
                    }
                });
            });
        });
    }
    let keys = gtk4::EventControllerKey::new();
    keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
    {
        let window = window.clone();
        keys.connect_key_pressed(move |_controller, key, _code, _mods| {
            if key == gtk4::gdk::Key::Escape {
                window.close();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
    }
    window.add_controller(keys);
    window.present();
}
