//! GTK4 vector canvas: viewport, page compositing, selection overlays, tools and PDF polling.

use crate::canvas_widget::CanvasWidget;
use crate::editor_state::{DrawStyle, EditorState, StyleChange, ToolKind};
use crate::equation_dialog::{self, EquationEditorState};
use crate::math_popup::{self, MathEditMode};
use crate::recent::RecentFiles;
use crate::tools::text_editor::{PointerAction, TextEditSession};
use crate::tools::{DrawController, Modifiers, SelectController};
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib};
use skrivelio_core::commands;
use skrivelio_core::geometry::{rotate_point, Point, Rect};
use skrivelio_core::model::{Object, Page, TextBoxObject};
use skrivelio_core::selection::hit_test;
use skrivelio_core::text_clipboard;
use skrivelio_core::text_model::{Run, RunStyle};
use skrivelio_core::Project;
use skrivelio_math::MathClient;
use skrivelio_render::{
    clamp_pan, zoom_bucket_for, BackgroundLayer, PageCache, PageLayout, PdfBackgroundWorker,
    PdfRenderKey, PdfRenderRequest, RulerHandle, ViewportTransform,
};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Callback invoked when a project archive is dropped onto the canvas.
type ProjectOpenHandler = Rc<dyn Fn(&Path)>;

const DESK_RED: f64 = 0.898;
const DESK_GREEN: f64 = 0.906;
const DESK_BLUE: f64 = 0.922;
const VIEW_MARGIN_PX: f64 = 24.0;
/// Pointer distance from the set-square hypotenuse that starts edge snapping (logical pixels).
const RULER_SNAP_PX: f64 = 30.0;
/// Extra radius around the protractor half-disc that starts a line at the `0 cm` mark.
const PROTRACTOR_START_TOL_PX: f64 = 8.0;
/// Minimum selectable line width in points.
pub const MIN_STROKE_WIDTH_PT: f64 = 0.1;
/// Line width at the centre of the non-linear width slider.
pub const STROKE_WIDTH_SLIDER_MIDPOINT_PT: f64 = 1.5;
/// Maximum selectable line width in points.
pub const MAX_STROKE_WIDTH_PT: f64 = 10.0;
/// Keyboard increment in normalized slider units.
pub const STROKE_WIDTH_SLIDER_STEP: f64 = 0.01;

/// Map a normalized slider position (`0..=1`) to a line width in points.
///
/// The scale is piecewise linear so that the slider centre is exactly
/// [`STROKE_WIDTH_SLIDER_MIDPOINT_PT`]: the lower half covers the small, precise pen widths and
/// the upper half covers the remaining bold widths.
#[must_use]
pub fn stroke_width_from_slider(position: f64) -> f64 {
    let position = position.clamp(0.0, 1.0);
    if position <= 0.5 {
        MIN_STROKE_WIDTH_PT
            + (position / 0.5) * (STROKE_WIDTH_SLIDER_MIDPOINT_PT - MIN_STROKE_WIDTH_PT)
    } else {
        STROKE_WIDTH_SLIDER_MIDPOINT_PT
            + ((position - 0.5) / 0.5) * (MAX_STROKE_WIDTH_PT - STROKE_WIDTH_SLIDER_MIDPOINT_PT)
    }
}

/// Map a line width in points back to the normalized slider position (`0..=1`).
#[must_use]
pub fn stroke_width_to_slider(width_pt: f64) -> f64 {
    let width = width_pt.clamp(MIN_STROKE_WIDTH_PT, MAX_STROKE_WIDTH_PT);
    if width <= STROKE_WIDTH_SLIDER_MIDPOINT_PT {
        (width - MIN_STROKE_WIDTH_PT) / (STROKE_WIDTH_SLIDER_MIDPOINT_PT - MIN_STROKE_WIDTH_PT)
            * 0.5
    } else {
        0.5 + (width - STROKE_WIDTH_SLIDER_MIDPOINT_PT)
            / (MAX_STROKE_WIDTH_PT - STROKE_WIDTH_SLIDER_MIDPOINT_PT)
            * 0.5
    }
}

/// GTK widgets that the canvas updates or keeps in sync.
pub struct Chrome {
    /// Zoom readout/reset button.
    pub zoom_button: gtk4::Button,
    /// Undo toolbar button.
    pub undo_button: gtk4::Button,
    /// Redo toolbar button.
    pub redo_button: gtk4::Button,
    /// Page status label.
    pub page_status: gtk4::Label,
    /// Zoom status label.
    pub zoom_status: gtk4::Label,
    /// Cursor coordinate label.
    pub cursor_status: gtk4::Label,
    /// PDF background diagnostic/warning label.
    pub pdf_status: gtk4::Label,
    /// Contextual rich-text formatting bar.
    pub format_bar: gtk4::Box,
    /// Default drawing/selection style bar.
    pub style_bar: gtk4::Box,
    /// Ruler contextual bar.
    pub ruler_bar: gtk4::Box,
    /// Ruler toggle button.
    pub ruler_toggle: gtk4::ToggleButton,
    /// Graph-paper grid toggle button.
    pub grid_toggle: gtk4::ToggleButton,
    /// Ruler angle spinbox.
    pub ruler_angle: gtk4::SpinButton,
    /// Ruler snap toggle.
    pub ruler_snap: gtk4::ToggleButton,
    /// Exact line length (cm) spinbox.
    pub line_length: gtk4::SpinButton,
    /// Exact line angle (degrees) spinbox.
    pub line_angle: gtk4::SpinButton,
    /// Container that hides line controls when no line/arrow is selected.
    pub line_box: gtk4::Box,
    /// Tool toggle buttons in toolbar order.
    pub tool_buttons: Vec<(ToolKind, gtk4::ToggleButton)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum RulerDragMode {
    Move,
    RotateResize { side: RulerHandle, anchor: Point },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DrawRulerMode {
    #[default]
    Free,
    /// The gesture started near the hypotenuse, so every point is projected onto it.
    EdgeLocked,
    /// The gesture started on the protractor scale, so the line starts at the `0 cm` mark.
    FromOrigin,
}

#[derive(Clone, Copy, Debug)]
struct RulerDrag {
    mode: RulerDragMode,
    start_doc: Point,
    start_origin: Point,
}

#[derive(Clone, Copy, Debug)]
struct RulerPlacement {
    start_doc: Point,
}

struct DragSurfaceCache {
    page_id: String,
    scale: f64,
    bounds_pt: Rect,
    texture: gdk::Texture,
}

/// One page entry displayed by the thumbnail sidebar.
#[derive(Clone, Debug, PartialEq)]
pub struct PageSummary {
    /// Persistent page id.
    pub id: String,
    /// Page size in millimetres.
    pub size_mm: (f64, f64),
    /// True when the page is backed by an imported PDF.
    pub is_pdf: bool,
    /// Cache/render revision.
    pub revision: u64,
    /// True for the active page.
    pub active: bool,
}

/// Snapshot consumed by the Properties panel.
#[derive(Clone, Debug)]
pub struct PropertiesSnapshot {
    /// Selected objects on the active page.
    pub selected: Vec<Object>,
    /// Active zero-based page index.
    pub active_page_index: usize,
    /// Total page count.
    pub page_count: usize,
    /// Active page size in millimetres.
    pub page_size_mm: (f64, f64),
    /// True for PDF-backed pages.
    pub page_is_pdf: bool,
    /// Number of locked objects in the current session.
    pub locked_count: usize,
    /// True when the selection is non-empty and every selected object is locked.
    pub selection_locked: bool,
}

/// Mutable canvas and document state.
pub struct Canvas {
    editor: EditorState,
    layout: PageLayout,
    viewport: ViewportTransform,
    cache: PageCache,
    worker: PdfBackgroundWorker,
    asset_bytes: Arc<BTreeMap<String, Arc<Vec<u8>>>>,
    pdf_sizes: HashMap<String, Vec<(f64, f64)>>,
    page_textures: HashMap<u64, gdk::Texture>,
    requested_pdf: HashMap<PdfRenderKey, (u32, u32)>,
    failed_pdf: HashSet<PdfRenderKey>,
    settled: bool,
    settle_generation: u64,
    fit_pending: bool,
    polling: bool,
    space_down: bool,
    pan_start: Option<Point>,
    pointer: Point,
    drag_start_view: Point,
    left_button_down: bool,
    middle_button_down: bool,
    tool_pressed: bool,
    select: SelectController,
    draw: DrawController,
    text_session: Option<TextEditSession>,
    drag_surface: Option<DragSurfaceCache>,
    ruler: skrivelio_render::RulerState,
    grid: skrivelio_render::GridState,
    ruler_drag: Option<RulerDrag>,
    ruler_armed: bool,
    ruler_placement: Option<RulerPlacement>,
    draw_ruler_mode: DrawRulerMode,
    caret_visible: bool,
    caret_blink_running: bool,
    last_click: Option<(Instant, Point)>,
    last_cursor_status: Instant,
    click_count: u32,
    last_text_clipboard: Option<(Vec<u8>, String)>,
    syncing_tools: bool,
    im_context: gtk4::IMMulticontext,
    area: CanvasWidget,
    window: gtk4::ApplicationWindow,
    chrome: Chrome,
    display_name: String,
    recent: Rc<RefCell<RecentFiles>>,
    project_open_handler: Option<ProjectOpenHandler>,
}

impl Canvas {
    /// Create the canvas, attach input controllers and install a blank demo document.
    pub fn new(
        area: &CanvasWidget,
        window: &gtk4::ApplicationWindow,
        chrome: Chrome,
        recent: Rc<RefCell<RecentFiles>>,
    ) -> Rc<RefCell<Self>> {
        let state = Rc::new(RefCell::new(Self {
            editor: EditorState::new(Project::empty()),
            layout: PageLayout::default(),
            viewport: ViewportTransform::default(),
            cache: PageCache::new(MathClient::new()),
            worker: PdfBackgroundWorker::new(),
            asset_bytes: Arc::new(BTreeMap::new()),
            pdf_sizes: HashMap::new(),
            page_textures: HashMap::new(),
            requested_pdf: HashMap::new(),
            failed_pdf: HashSet::new(),
            settled: true,
            settle_generation: 0,
            fit_pending: true,
            polling: false,
            space_down: false,
            pan_start: None,
            pointer: Point::default(),
            drag_start_view: Point::default(),
            left_button_down: false,
            middle_button_down: false,
            tool_pressed: false,
            select: SelectController::new(),
            draw: DrawController::new(),
            text_session: None,
            drag_surface: None,
            ruler: skrivelio_render::RulerState::default(),
            grid: skrivelio_render::GridState::default(),
            ruler_drag: None,
            ruler_armed: false,
            ruler_placement: None,
            draw_ruler_mode: DrawRulerMode::default(),
            caret_visible: true,
            caret_blink_running: false,
            last_click: None,
            last_cursor_status: Instant::now() - Duration::from_secs(1),
            click_count: 1,
            last_text_clipboard: None,
            syncing_tools: false,
            im_context: gtk4::IMMulticontext::new(),
            area: area.clone(),
            window: window.clone(),
            chrome,
            display_name: "Untitled".to_string(),
            recent,
            project_open_handler: None,
        }));
        {
            let canvas = state.borrow_mut();
            canvas.im_context.set_client_widget(Some(area));
            let im = canvas.im_context.clone();
            let commit_state = Rc::clone(&state);
            im.connect_commit(move |_context, text| {
                text_insert(&commit_state, text);
            });
        }
        install_blank(&state);
        connect(&state);
        state
    }

    fn install_project(&mut self, project: Project, display_name: String) -> Result<(), String> {
        let mut editor = EditorState::new(project);
        let layout = PageLayout::from_document(&editor.project.document)
            .map_err(|error| format!("cannot build page layout: {error}"))?;
        let asset_bytes: Arc<BTreeMap<String, Arc<Vec<u8>>>> = Arc::new(
            editor
                .project
                .assets
                .iter()
                .map(|(sha, asset)| (sha.clone(), Arc::new(asset.data.clone())))
                .collect(),
        );
        let pdf_sizes = collect_pdf_sizes(&editor.project);
        let mut cache = PageCache::new(MathClient::new());
        let provider_assets = Arc::clone(&asset_bytes);
        cache
            .images_mut()
            .set_provider(Box::new(move |sha| provider_assets.get(sha).cloned()));
        editor.active_tool = ToolKind::Select;
        self.worker.clear_pending();
        self.editor = editor;
        self.layout = layout;
        self.cache = cache;
        self.asset_bytes = asset_bytes;
        self.pdf_sizes = pdf_sizes;
        self.page_textures.clear();
        self.requested_pdf.clear();
        self.failed_pdf.clear();
        self.polling = false;
        self.select = SelectController::new();
        self.draw = DrawController::new();
        self.editor.unlock_all();
        self.text_session = None;
        self.drag_surface = None;
        self.ruler = skrivelio_render::RulerState::default();
        self.grid = skrivelio_render::GridState::default();
        self.ruler_drag = None;
        self.ruler_armed = false;
        self.ruler_placement = None;
        self.draw_ruler_mode = DrawRulerMode::default();
        self.caret_visible = true;
        self.caret_blink_running = false;
        self.last_click = None;
        self.last_text_clipboard = None;
        self.tool_pressed = false;
        self.left_button_down = false;
        self.middle_button_down = false;
        self.pan_start = None;
        self.viewport = ViewportTransform::new(1.0, Point::default(), self.dpr());
        self.settled = true;
        self.fit_pending = true;
        self.display_name = display_name;
        self.refresh_title();
        self.refresh_chrome();
        self.area.queue_draw();
        Ok(())
    }

    fn register_click(&mut self, position: Point) -> u32 {
        let now = Instant::now();
        let is_repeat = self.last_click.is_some_and(|(last_time, last_pos)| {
            now.duration_since(last_time) <= Duration::from_millis(350)
                && (position.x - last_pos.x).hypot(position.y - last_pos.y) <= 5.0
        });
        self.click_count = if is_repeat {
            (self.click_count + 1).min(3)
        } else {
            1
        };
        self.last_click = Some((now, position));
        self.click_count
    }

    fn session_local_at(&self, view: Point) -> Option<Point> {
        let session = self.text_session.as_ref()?;
        let rect = session.working.geometry.rect;
        let page_index = self
            .layout
            .pages()
            .iter()
            .position(|page| page.id == session.page_id)?;
        let origin = self.layout.page_origin(page_index)?;
        let doc_point = self.viewport.px_to_doc(view);
        Some(text_session_local_point(
            doc_point,
            origin,
            rect,
            session.working.geometry.rotation,
        ))
    }

    fn start_text_existing(&mut self, page_id: String, index: usize, object: TextBoxObject) {
        self.select.cancel(&mut self.editor);
        self.draw.cancel();
        self.tool_pressed = false;
        self.drag_surface = None;
        self.cache.clear_excluded_base();
        self.editor.set_active_page(&page_id);
        self.editor.set_selection(&page_id, vec![object.id.clone()]);
        self.text_session = Some(TextEditSession::from_object(page_id, index, object));
        self.refresh_text_layout();
        self.caret_visible = true;
        self.refresh_chrome();
        self.area.queue_draw();
    }

    fn start_text_new(&mut self, page_id: String, page_local: Point, page_width: f64) {
        self.select.cancel(&mut self.editor);
        self.draw.cancel();
        self.tool_pressed = false;
        self.drag_surface = None;
        self.cache.clear_excluded_base();
        let page_object_count = self
            .editor
            .project
            .document
            .pages
            .get(&page_id)
            .map_or(0, |page| page.objects.len());
        let style = RunStyle {
            family: Some("DejaVu Serif".to_string()),
            size_pt: Some(12.0),
            color: Some("#000000".to_string()),
            ..RunStyle::default()
        };
        self.editor.set_active_page(&page_id);
        self.editor.clear_selection();
        self.text_session = Some(TextEditSession::new_auto_box(
            page_id,
            page_local,
            page_width,
            style,
            4.0,
            page_object_count,
        ));
        self.refresh_text_layout();
        self.caret_visible = true;
        self.refresh_chrome();
        self.area.queue_draw();
    }

    fn create_text_box_at_pointer(&mut self) -> bool {
        let pointer = self.pointer;
        let page_local = self.page_local_at(pointer.x, pointer.y).or_else(|| {
            let page_id = self.editor.active_page_id()?;
            self.active_page_local(pointer.x, pointer.y)
                .map(|local| (page_id, local))
        });
        let Some((page_id, local)) = page_local else {
            return false;
        };
        let page_width = self
            .layout
            .pages()
            .iter()
            .find(|page| page.id == page_id)
            .map_or(595.0, |page| page.size_pt.0);
        let local = Point::new(
            local.x.clamp(0.0, (page_width - 24.0).max(0.0)),
            local.y.max(0.0),
        );
        self.start_text_new(page_id, local, page_width);
        true
    }

    fn refresh_text_layout(&mut self) {
        if let Some(session) = self.text_session.as_mut() {
            let _ = session.relayout(self.cache.math_mut());
        }
    }

    fn after_text_edit(&mut self) {
        self.refresh_text_layout();
        self.caret_visible = true;
        self.refresh_chrome();
        self.area.queue_draw();
    }

    fn commit_text_session_inner(&mut self) -> bool {
        let Some(mut session) = self.text_session.take() else {
            return false;
        };
        self.select.cancel(&mut self.editor);
        self.draw.cancel();
        self.tool_pressed = false;
        self.drag_surface = None;
        self.cache.clear_excluded_base();
        if let Err(error) = session.relayout(self.cache.math_mut()) {
            eprintln!("text commit relayout failed: {error}");
        }
        let page_id = session.page_id.clone();
        let object_id = session.object_id.clone();
        let was_new = session.is_new;
        let mut command = session.into_commit_command();
        self.cache.invalidate_page(&page_id);
        self.editor.finish_text_editing();
        self.draw.set_tool(ToolKind::Select);
        self.caret_visible = true;
        if let Some(command_ref) = &command {
            if command_ref.is_noop() {
                command = None;
            }
        }
        let mut changed = false;
        if let Some(command) = command {
            let object_still_exists = !was_new
                && self
                    .editor
                    .project
                    .document
                    .pages
                    .get(&page_id)
                    .is_some_and(|page| page.objects.iter().any(|object| object.id() == object_id));
            let mut command = command;
            if !was_new && !object_still_exists {
                // The document object was removed behind the session's back (for example by an
                // old document-level shortcut). Re-add the edited box instead of dropping text.
                for snapshot in &mut command.objects {
                    snapshot.before = None;
                    snapshot.index = None;
                }
            }
            match self.editor.execute_command(command, None) {
                Ok(true) => {
                    changed = true;
                    self.after_mutation();
                    self.editor.set_selection(&page_id, vec![object_id]);
                }
                Ok(false) => {}
                Err(error) => eprintln!("text commit failed: {error}"),
            }
        }
        self.refresh_chrome();
        self.area.queue_draw();
        changed
    }

    fn record_recent(&self, path: &Path) {
        let mut recent = self.recent.borrow_mut();
        recent.record(path);
        if let Err(error) = recent.save() {
            eprintln!("cannot save recent documents: {error}");
        }
    }

    fn commit_active_text_session(&mut self) {
        if self.text_session.is_some() {
            self.commit_text_session_inner();
        }
    }

    fn cancel_text_session_inner(&mut self) -> bool {
        if self.text_session.take().is_some() {
            self.select.cancel(&mut self.editor);
            self.draw.cancel();
            self.tool_pressed = false;
            self.drag_surface = None;
            self.cache.clear_excluded_base();
            self.editor.finish_text_editing();
            self.draw.set_tool(ToolKind::Select);
            self.caret_visible = true;
            self.refresh_chrome();
            self.area.queue_draw();
            true
        } else {
            false
        }
    }

    fn set_text_clipboard(&self, payload: &[u8], plain: &str) {
        let clipboard = self.area.clipboard();
        let text_provider = gdk::ContentProvider::for_value(&plain.to_value());
        let bytes = glib::Bytes::from_owned(payload.to_vec());
        let legacy_provider = gdk::ContentProvider::for_bytes(text_clipboard::MIME_TYPE, &bytes);
        let skrivelio_provider =
            gdk::ContentProvider::for_bytes("application/x-skrivelio-text+json", &bytes);
        let provider =
            gdk::ContentProvider::new_union(&[text_provider, legacy_provider, skrivelio_provider]);
        if let Err(error) = clipboard.set_content(Some(&provider)) {
            eprintln!("clipboard text copy failed: {error}");
        }
    }

    fn dpr(&self) -> f64 {
        f64::from(self.area.scale_factor().max(1))
    }

    fn refresh_title(&self) {
        let marker = if self.editor.dirty { "*" } else { "" };
        self.window
            .set_title(Some(&format!("Skrivelio — {}{marker}", self.display_name)));
    }

    fn update_ruler_armed_style(&self) {
        if self.ruler_armed {
            self.chrome.ruler_toggle.add_css_class("ruler-armed");
        } else {
            self.chrome.ruler_toggle.remove_css_class("ruler-armed");
        }
    }

    fn refresh_chrome(&mut self) {
        self.update_ruler_armed_style();
        self.chrome
            .zoom_button
            .set_label(&format!("{:.0}%", self.viewport.zoom * 100.0));
        self.chrome
            .zoom_status
            .set_text(&format!("Zoom {:.0}%", self.viewport.zoom * 100.0));
        self.chrome
            .undo_button
            .set_sensitive(self.editor.undo.can_undo());
        self.chrome
            .redo_button
            .set_sensitive(self.editor.undo.can_redo());
        self.syncing_tools = true;
        for (tool, button) in &self.chrome.tool_buttons {
            let active = *tool == self.editor.active_tool;
            if button.is_active() != active {
                button.set_active(active);
            }
        }
        self.syncing_tools = false;
        self.refresh_subbar();
    }

    fn after_mutation(&mut self) {
        self.drag_surface = None;
        self.cache.clear_excluded_base();
        let pages = self.editor.last_changed_pages().to_vec();
        for page_id in pages {
            self.cache.invalidate_page(&page_id);
        }
        if let Err(error) = self.rebuild_layout() {
            eprintln!("cannot rebuild page layout: {error}");
        }
        self.refresh_title();
        self.refresh_chrome();
        self.area.queue_draw();
    }

    fn fit_width_inner(&mut self, width_px: f64) {
        let (document_w, _) = self.layout.document_size_pt();
        if document_w <= 0.0 {
            return;
        }
        self.viewport
            .fit_width(width_px, document_w, VIEW_MARGIN_PX);
        self.viewport.pan.y = VIEW_MARGIN_PX;
        self.clamp_view(width_px, self.area.height() as f64);
    }

    fn clamp_view(&mut self, width_px: f64, height_px: f64) {
        clamp_pan(
            &mut self.viewport,
            Rect::new(0.0, 0.0, width_px, height_px),
            self.layout.document_size_pt(),
            VIEW_MARGIN_PX,
        );
    }

    fn request_pdf_for(&mut self, key: PdfRenderKey, width_px: u32, height_px: u32) -> bool {
        if self.failed_pdf.contains(&key) {
            return false;
        }
        if self.requested_pdf.get(&key) == Some(&(width_px, height_px)) {
            return false;
        }
        let Some(bytes) = self.asset_bytes.get(&key.asset_sha).cloned() else {
            self.failed_pdf.insert(key);
            return false;
        };
        let request = PdfRenderRequest {
            asset_sha: key.asset_sha.clone(),
            pdf_bytes: bytes,
            source_page: key.source_page,
            width_px,
            height_px,
            render_annotations: true,
        };
        match self.worker.request(request) {
            Ok(()) => {
                self.requested_pdf.insert(key, (width_px, height_px));
                true
            }
            Err(error) => {
                eprintln!("PDF background request failed: {error}");
                self.failed_pdf.insert(key);
                false
            }
        }
    }

    fn page_status_text(&self, width_px: f64, height_px: f64) -> String {
        let count = self.layout.len();
        if count == 0 {
            return "Page 0 / 0".to_string();
        }
        let center = Point::new(width_px / 2.0, height_px / 2.0);
        let doc_point = self.viewport.px_to_doc(center);
        let index = self
            .layout
            .page_at_doc_point(doc_point)
            .map(|(index, _)| index)
            .unwrap_or_else(|| if doc_point.y < 0.0 { 0 } else { count - 1 });
        format!("Page {} / {}", index + 1, count)
    }

    fn page_local_at(&self, view_x: f64, view_y: f64) -> Option<(String, Point)> {
        let doc_point = self.viewport.px_to_doc(Point::new(view_x, view_y));
        let (index, local) = self.layout.page_at_doc_point(doc_point)?;
        let page_id = self.layout.page(index)?.id.clone();
        Some((page_id, local))
    }

    fn active_page_local(&self, view_x: f64, view_y: f64) -> Option<Point> {
        let page_id = self.editor.active_page_id()?;
        let index = self
            .layout
            .pages()
            .iter()
            .position(|page| page.id == page_id)?;
        let origin = self.layout.page_origin(index)?;
        let doc_point = self.viewport.px_to_doc(Point::new(view_x, view_y));
        Some(Point::new(doc_point.x - origin.x, doc_point.y - origin.y))
    }

    fn ruler_snap_local(
        &self,
        page_origin: Point,
        local: Point,
        shift: bool,
    ) -> (Point, Option<f64>) {
        let doc = Point::new(page_origin.x + local.x, page_origin.y + local.y);
        match self
            .ruler
            .snap_point(doc, RULER_SNAP_PX / self.viewport.zoom.max(1e-6), shift)
        {
            Some((snapped, along_cm)) => (
                Point::new(snapped.x - page_origin.x, snapped.y - page_origin.y),
                Some(along_cm),
            ),
            None => (local, None),
        }
    }

    fn draw_snap_local(
        &self,
        page_origin: Point,
        local: Point,
        modifiers: Modifiers,
    ) -> (Point, Option<f64>) {
        let (ruler_local, label) = self.ruler_snap_local(page_origin, local, modifiers.shift);
        if label.is_some() {
            return (ruler_local, label);
        }
        if !modifiers.alt && self.grid.visible && self.grid.snap_enabled {
            return (skrivelio_render::snap_point_pt(local, &self.grid), None);
        }
        (local, None)
    }

    fn begin_draw_snap_local(
        &mut self,
        page_origin: Point,
        local: Point,
        modifiers: Modifiers,
    ) -> Point {
        let doc = Point::new(page_origin.x + local.x, page_origin.y + local.y);
        let mode = ruler_draw_mode(
            &self.ruler,
            self.editor.active_tool,
            doc,
            self.viewport.zoom,
        );
        self.draw_ruler_mode = mode;
        match mode {
            DrawRulerMode::Free => self.draw_snap_local(page_origin, local, modifiers).0,
            DrawRulerMode::EdgeLocked => {
                let tolerance = RULER_SNAP_PX / self.viewport.zoom.max(1e-6);
                match self.ruler.snap_point(doc, tolerance, modifiers.shift) {
                    Some((snapped, _)) => {
                        Point::new(snapped.x - page_origin.x, snapped.y - page_origin.y)
                    }
                    None => {
                        self.draw_ruler_mode = DrawRulerMode::Free;
                        self.draw_snap_local(page_origin, local, modifiers).0
                    }
                }
            }
            DrawRulerMode::FromOrigin => {
                let zero = self.ruler.zero_pt();
                Point::new(zero.x - page_origin.x, zero.y - page_origin.y)
            }
        }
    }

    fn draw_pointer_local(&self, page_origin: Point, local: Point, modifiers: Modifiers) -> Point {
        match self.draw_ruler_mode {
            DrawRulerMode::Free => self.draw_snap_local(page_origin, local, modifiers).0,
            DrawRulerMode::EdgeLocked => {
                let doc = Point::new(page_origin.x + local.x, page_origin.y + local.y);
                let (snapped, _) = self.ruler.project_point(doc, modifiers.shift);
                Point::new(snapped.x - page_origin.x, snapped.y - page_origin.y)
            }
            DrawRulerMode::FromOrigin => local,
        }
    }

    fn update_ruler_placement_inner(&mut self, start_doc: Point, doc: Point, shift: bool) {
        self.ruler
            .place_from_drag(start_doc, doc, shift.then_some(5.0));
        self.area.queue_draw();
    }

    fn finish_ruler_placement_inner(&mut self) {
        self.ruler_armed = false;
        self.ruler_placement = None;
        self.draw.cancel();
        self.draw.set_tool(ToolKind::Pen);
        self.editor.active_tool = ToolKind::Pen;
        self.draw_ruler_mode = DrawRulerMode::Free;
        self.tool_pressed = false;
        self.refresh_chrome();
        self.area.queue_draw();
    }

    fn update_ruler_drag_inner(&mut self, doc: Point, shift: bool) {
        let Some(drag) = self.ruler_drag else {
            return;
        };
        match drag.mode {
            RulerDragMode::Move => {
                self.ruler.origin_pt = Point::new(
                    drag.start_origin.x + (doc.x - drag.start_doc.x),
                    drag.start_origin.y + (doc.y - drag.start_doc.y),
                );
            }
            RulerDragMode::RotateResize { side, anchor } => {
                self.ruler
                    .aim_handle_from(anchor, side, doc, shift.then_some(5.0));
            }
        }
        self.area.queue_draw();
        self.refresh_chrome();
    }

    fn measurement_label(&self) -> Option<String> {
        if self.draw.is_active() {
            if let Some(label) = self.draw.measurement_label() {
                return Some(label);
            }
        }
        if self.select.is_active() {
            if let Some(label) = self.select.measurement_label() {
                return Some(label);
            }
        }
        None
    }

    fn refresh_subbar(&mut self) {
        let text_active = self.text_session.is_some();
        let ruler_active = self.ruler.visible && !text_active;
        self.chrome.format_bar.set_visible(text_active);
        self.chrome.ruler_bar.set_visible(ruler_active);
        self.chrome
            .style_bar
            .set_visible(!text_active && !ruler_active);
        self.syncing_tools = true;
        if self.chrome.ruler_toggle.is_active() != self.ruler.visible {
            self.chrome.ruler_toggle.set_active(self.ruler.visible);
        }
        if self.chrome.grid_toggle.is_active() != self.grid.visible {
            self.chrome.grid_toggle.set_active(self.grid.visible);
        }
        if (self.chrome.ruler_angle.value() - self.ruler.angle_deg).abs() > 1e-6 {
            self.chrome.ruler_angle.set_value(self.ruler.angle_deg);
        }
        if self.chrome.ruler_snap.is_active() != self.ruler.snap_enabled {
            self.chrome.ruler_snap.set_active(self.ruler.snap_enabled);
        }
        let selected = self.editor.selected_objects();
        let line = (selected.len() == 1)
            .then(|| {
                selected
                    .into_iter()
                    .find(|object| matches!(object, Object::Line(_) | Object::Arrow(_)))
            })
            .flatten();
        if let Some(Object::Line(line) | Object::Arrow(line)) = line {
            let (length_cm, angle_deg) = line_length_angle(&line);
            self.chrome.line_box.set_visible(true);
            if (self.chrome.line_length.value() - length_cm).abs() > 1e-4 {
                self.chrome.line_length.set_value(length_cm);
            }
            if (self.chrome.line_angle.value() - angle_deg).abs() > 1e-4 {
                self.chrome.line_angle.set_value(angle_deg);
            }
        } else {
            self.chrome.line_box.set_visible(false);
        }
        self.syncing_tools = false;
    }

    fn rebuild_layout(&mut self) -> Result<(), String> {
        self.layout = PageLayout::from_document(&self.editor.project.document)
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    fn active_page_index_inner(&self) -> Option<usize> {
        let page_id = self.editor.active_page_id()?;
        self.layout
            .pages()
            .iter()
            .position(|page| page.id == page_id)
    }

    fn focus_page_inner(&mut self, index: usize) {
        if self.text_session.is_some() {
            self.commit_text_session_inner();
        }
        let Some(page) = self.layout.page(index) else {
            return;
        };
        let page_id = page.id.clone();
        let origin = page.origin;
        let size = page.size_pt;
        let width = f64::from(self.area.width().max(1));
        let height = f64::from(self.area.height().max(1));
        self.viewport.pan = Point::new(
            width / 2.0 - (origin.x + size.0 / 2.0) * self.viewport.zoom,
            height / 2.0 - (origin.y + size.1 / 2.0) * self.viewport.zoom,
        );
        self.clamp_view(width, height);
        self.editor.set_active_page(&page_id);
        self.area.queue_draw();
        self.refresh_chrome();
    }

    fn execute_and_refresh(&mut self, command: commands::Command) -> Result<bool, String> {
        self.execute_and_refresh_keyed(command, None)
    }

    fn execute_and_refresh_keyed(
        &mut self,
        command: commands::Command,
        coalesce_key: Option<&str>,
    ) -> Result<bool, String> {
        let changed = self
            .editor
            .execute_command(command, coalesce_key)
            .map_err(|error| error.to_string())?;
        if changed {
            self.after_mutation();
        }
        Ok(changed)
    }

    fn background_layer_for<'a>(&self, page: &'a Page) -> Option<BackgroundLayer<'a>> {
        if page.background.kind != "pdf" {
            return None;
        }
        let sha = page.background.asset.as_ref()?;
        let source_page = page.background.source_page.max(0) as usize;
        let source_size_pt = self
            .pdf_sizes
            .get(sha)
            .and_then(|sizes| sizes.get(source_page))
            .copied()?;
        Some(BackgroundLayer {
            asset_sha: sha,
            source_page,
            source_size_pt,
            render_annotations: true,
        })
    }

    fn sync_asset_state(&mut self) {
        self.asset_bytes = Arc::new(
            self.editor
                .project
                .assets
                .iter()
                .map(|(sha, asset)| (sha.clone(), Arc::new(asset.data.clone())))
                .collect(),
        );
        let provider_assets = Arc::clone(&self.asset_bytes);
        self.cache
            .images_mut()
            .set_provider(Box::new(move |sha| provider_assets.get(sha).cloned()));
        self.pdf_sizes = collect_pdf_sizes(&self.editor.project);
    }

    fn import_image_inner(
        &mut self,
        target_page: Option<&str>,
        bytes: &[u8],
        extension: &str,
        hint: Point,
    ) -> Result<String, String> {
        if self.text_session.is_some() {
            self.commit_text_session_inner();
        }
        let page_id = match target_page {
            Some(page_id) => {
                if !self.editor.project.document.pages.contains_key(page_id) {
                    return Err(format!("target page {page_id} is missing"));
                }
                self.editor.set_active_page(page_id);
                page_id.to_string()
            }
            None => self
                .editor
                .active_page_id()
                .ok_or_else(|| "no active page".to_string())?,
        };
        let page_size = self
            .editor
            .project
            .document
            .pages
            .get(&page_id)
            .map(Page::size_pt)
            .ok_or_else(|| "active page is missing".to_string())?;
        let (command, object_id) = crate::image_import::import_image_bytes(
            &mut self.editor.project,
            &page_id,
            page_size,
            bytes,
            extension,
            hint,
        )
        .map_err(|error| error.to_string())?;
        self.sync_asset_state();
        self.execute_and_refresh(command)?;
        self.editor.set_selection(&page_id, vec![object_id.clone()]);
        self.editor.active_tool = ToolKind::Select;
        self.refresh_chrome();
        self.area.queue_draw();
        Ok(object_id)
    }

    fn import_pdf_inner(&mut self, bytes: &[u8]) -> Result<usize, String> {
        if self.text_session.is_some() {
            self.commit_text_session_inner();
        }
        let active_index = self.active_page_index_inner().unwrap_or(0);
        let (command, first_index) =
            crate::pdf_import::import_pdf_bytes(&mut self.editor.project, bytes, active_index)
                .map_err(|error| error.to_string())?;
        self.execute_and_refresh(command)?;
        self.editor.dirty = true;
        self.sync_asset_state();
        self.refresh_title();
        if let Some(page_id) = self
            .editor
            .project
            .document
            .page_order
            .get(first_index)
            .cloned()
        {
            self.editor.set_active_page(&page_id);
        }
        self.focus_page_inner(first_index);
        self.refresh_chrome();
        self.area.queue_draw();
        Ok(first_index)
    }

    fn apply_page_extension_inner(
        &mut self,
        page_id: &str,
        extra_width_mm: f64,
        extra_height_mm: f64,
    ) -> Result<bool, String> {
        let command = crate::page_extension_dialog::extend_page_command(
            &self.editor.project.document,
            page_id,
            extra_width_mm,
            extra_height_mm,
        )?;
        let changed = self.execute_and_refresh(command)?;
        if changed {
            if let Some(index) = self
                .layout
                .pages()
                .iter()
                .position(|page| page.id == page_id)
            {
                self.focus_page_inner(index);
            }
        }
        Ok(changed)
    }
}

fn ruler_draw_mode(
    ruler: &skrivelio_render::RulerState,
    tool: ToolKind,
    doc: Point,
    zoom: f64,
) -> DrawRulerMode {
    if !ruler.visible || !ruler.snap_enabled {
        return DrawRulerMode::Free;
    }
    let zoom = zoom.max(1e-6);
    // Starting in the edge band always wins: once a gesture grabs the hypotenuse it must stay
    // there. The protractor origin mode only applies away from that band.
    if matches!(tool, ToolKind::Line | ToolKind::Arrow | ToolKind::Pen)
        && ruler.snap_point(doc, RULER_SNAP_PX / zoom, false).is_some()
    {
        return DrawRulerMode::EdgeLocked;
    }
    if tool == ToolKind::Line && ruler.protractor_contains(doc, PROTRACTOR_START_TOL_PX / zoom) {
        return DrawRulerMode::FromOrigin;
    }
    DrawRulerMode::Free
}

/// Shift is consumed by millimetre snapping while edge-locked; it must not also rotate the
/// already-projected endpoint away from the hypotenuse.
fn draw_controller_modifiers(mode: DrawRulerMode, modifiers: Modifiers) -> Modifiers {
    if mode == DrawRulerMode::EdgeLocked {
        Modifiers {
            shift: false,
            ..modifiers
        }
    } else {
        modifiers
    }
}

/// Map a document-space point into an unrotated text-box local coordinate.
fn text_session_local_point(
    doc_point: Point,
    page_origin: Point,
    rect: Rect,
    rotation: f64,
) -> Point {
    let page_point = Point::new(doc_point.x - page_origin.x, doc_point.y - page_origin.y);
    let local = if rotation.abs() > 1e-9 {
        rotate_point(page_point, rect.center(), -rotation)
    } else {
        page_point
    };
    Point::new(local.x - rect.x, local.y - rect.y)
}

/// Build per-asset PDF page sizes, falling back to the project page's own visual size when a PDF
/// cannot be inspected so PDFium still gets a chance to rasterize the background.
fn collect_pdf_sizes(project: &Project) -> HashMap<String, Vec<(f64, f64)>> {
    let mut sizes: HashMap<String, Vec<(f64, f64)>> = HashMap::new();
    for asset in project.assets.values() {
        if asset.kind != "pdf" {
            continue;
        }
        match skrivelio_pdf::inspect_pdf_bytes(&asset.data) {
            Ok(info) => {
                sizes.insert(
                    asset.sha256.clone(),
                    info.pages
                        .iter()
                        .map(skrivelio_pdf::PdfPageInfo::visible_size_pt)
                        .collect(),
                );
            }
            Err(error) => {
                eprintln!(
                    "cannot inspect PDF asset {} ({} bytes): {error}",
                    asset.sha256,
                    asset.data.len()
                );
            }
        }
    }
    for page in project.document.pages.values() {
        if page.background.kind != "pdf" {
            continue;
        }
        let Some(sha) = page.background.asset.as_ref() else {
            continue;
        };
        let index = page.background.source_page.max(0) as usize;
        if sizes.get(sha).and_then(|pages| pages.get(index)).is_some() {
            continue;
        }
        let entry = sizes.entry(sha.clone()).or_default();
        if entry.len() <= index {
            entry.resize(index + 1, page.size_pt());
        }
        entry[index] = page.size_pt();
    }
    sizes
}

fn install_blank(state: &Rc<RefCell<Canvas>>) {
    let mut canvas = state.borrow_mut();
    let project = Project::new((210.0, 297.0));
    if let Err(error) = canvas.install_project(project, "Untitled".to_string()) {
        eprintln!("cannot install blank document: {error}");
    }
}

/// Load a document path into an existing canvas.
///
/// Normal documents (`.skrivelio`, `.techdoc` and extensionless projects) keep their on-disk path
/// so `Ctrl+S` saves directly in place. Only `.bak` backups are detached so opening one cannot
/// accidentally overwrite the backup.
pub fn load_path(state: &Rc<RefCell<Canvas>>, path: &Path) -> Result<(), String> {
    let mut project = Project::load(path)
        .map_err(|error| format!("could not open {}: {error}", path.display()))?;
    let name = path.file_name().map_or_else(
        || "Untitled".to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if extension == "bak" {
        project.path = None;
    }
    let mut canvas = state.borrow_mut();
    let result = canvas.install_project(project, name);
    if result.is_ok() {
        canvas.record_recent(path);
    }
    result
}

/// Install a project loaded by another path (used by autosave recovery).
pub fn set_project(
    state: &Rc<RefCell<Canvas>>,
    project: Project,
    display_name: String,
) -> Result<(), String> {
    let record_path = project.path.clone();
    let mut canvas = state.borrow_mut();
    let result = canvas.install_project(project, display_name);
    if result.is_ok() {
        if let Some(path) = record_path {
            canvas.record_recent(&path);
        }
    }
    result
}

/// Start a fresh untitled A4 project.
pub fn new_project(state: &Rc<RefCell<Canvas>>) {
    let mut canvas = state.borrow_mut();
    if let Err(error) = canvas.install_project(Project::new((210.0, 297.0)), "Untitled".to_string())
    {
        eprintln!("cannot create new project: {error}");
    }
}

/// Saved project path, if any.
#[must_use]
pub fn project_path(state: &Rc<RefCell<Canvas>>) -> Option<PathBuf> {
    state.borrow().editor.project.path.clone()
}

/// Display name used in the window title.
#[must_use]
pub fn display_name(state: &Rc<RefCell<Canvas>>) -> String {
    state.borrow().display_name.clone()
}

/// Clone the current project for background export.
#[must_use]
pub fn project_snapshot(state: &Rc<RefCell<Canvas>>) -> Project {
    state.borrow().editor.project.clone()
}

/// Active zero-based page index.
#[must_use]
pub fn active_page_index(state: &Rc<RefCell<Canvas>>) -> usize {
    page_summaries(state).1
}

/// Selection and active-page snapshot for the Properties panel.
#[must_use]
pub fn properties_snapshot(state: &Rc<RefCell<Canvas>>) -> PropertiesSnapshot {
    let canvas = state.borrow();
    let active_page_index = canvas.active_page_index_inner().unwrap_or(0);
    let page = canvas
        .editor
        .active_page_id()
        .and_then(|id| canvas.editor.project.document.pages.get(&id));
    let selected = canvas.editor.selected_objects();
    let selection_locked = !selected.is_empty()
        && selected
            .iter()
            .all(|object| canvas.editor.is_locked(object.id()));
    PropertiesSnapshot {
        selected,
        active_page_index,
        page_count: canvas.editor.project.document.page_order.len(),
        page_size_mm: page.map_or((210.0, 297.0), |page| page.size_mm),
        page_is_pdf: page.is_some_and(|page| page.background.kind == "pdf"),
        locked_count: canvas.editor.locked_count(),
        selection_locked,
    }
}

/// Apply geometry spinbox values as one `edit_object` command.
pub fn apply_object_geometry(
    state: &Rc<RefCell<Canvas>>,
    object_id: &str,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    rotation: f64,
) -> Result<bool, String> {
    let mut canvas = state.borrow_mut();
    let command = crate::properties_panel::geometry_command(
        &canvas.editor.project.document,
        object_id,
        x,
        y,
        w,
        h,
        rotation,
    )?;
    canvas.execute_and_refresh(command)
}

/// Apply opacity as one `edit_object` command.
pub fn apply_object_opacity(
    state: &Rc<RefCell<Canvas>>,
    object_id: &str,
    opacity: f64,
) -> Result<bool, String> {
    let mut canvas = state.borrow_mut();
    let command = crate::properties_panel::opacity_command(
        &canvas.editor.project.document,
        object_id,
        opacity,
    )?;
    canvas.execute_and_refresh(command)
}

/// Whether the document has unsaved edits.
#[must_use]
pub fn is_dirty(state: &Rc<RefCell<Canvas>>) -> bool {
    state.borrow().editor.dirty
}

/// True while a pointer gesture (drag, draw, pan or ruler move) is in progress.
#[must_use]
pub fn is_gesture_active(state: &Rc<RefCell<Canvas>>) -> bool {
    let canvas = state.borrow();
    canvas.left_button_down
        || canvas.middle_button_down
        || canvas.tool_pressed
        || canvas.ruler_drag.is_some()
        || canvas.ruler_placement.is_some()
}

/// Commit an active canvas text-edit session before saving/navigating.
pub fn commit_text_edit(state: &Rc<RefCell<Canvas>>) {
    let mut canvas = state.borrow_mut();
    canvas.commit_text_session_inner();
}

/// Show or hide the precision set square, centering it the first time it is shown.
pub fn set_ruler_visible(state: &Rc<RefCell<Canvas>>, visible: bool) {
    let mut canvas = state.borrow_mut();
    if visible && !canvas.ruler.visible {
        let width = f64::from(canvas.area.width().max(1));
        let height = f64::from(canvas.area.height().max(1));
        let center = canvas
            .viewport
            .px_to_doc(Point::new(width / 2.0, height / 2.0));
        canvas.ruler.center_on(center);
    }
    canvas.ruler.visible = visible;
    canvas.ruler_drag = None;
    canvas.draw_ruler_mode = DrawRulerMode::Free;
    canvas.refresh_chrome();
    canvas.area.queue_draw();
}

/// Toggle the ruler.
pub fn toggle_ruler(state: &Rc<RefCell<Canvas>>) -> bool {
    let visible = !state.borrow().ruler.visible;
    set_ruler_visible(state, visible);
    visible
}

/// Arm the one-shot set-square placement gesture, or cancel it when already armed.
pub fn arm_ruler_draw(state: &Rc<RefCell<Canvas>>) {
    let mut canvas = state.borrow_mut();
    if canvas.ruler_armed {
        canvas.ruler_armed = false;
        canvas.ruler_placement = None;
        canvas.refresh_chrome();
        canvas.area.queue_draw();
        return;
    }
    canvas.draw.cancel();
    canvas.ruler_drag = None;
    canvas.ruler_armed = true;
    canvas.ruler_placement = None;
    canvas.tool_pressed = false;
    canvas.draw_ruler_mode = DrawRulerMode::Free;
    canvas.refresh_chrome();
    canvas.area.queue_draw();
}

/// Set the ruler angle in degrees.
pub fn set_ruler_angle(state: &Rc<RefCell<Canvas>>, angle_deg: f64) {
    let mut canvas = state.borrow_mut();
    canvas.ruler.set_angle(angle_deg);
    canvas.refresh_chrome();
    canvas.area.queue_draw();
}

/// Enable or disable ruler edge snapping.
pub fn set_ruler_snap(state: &Rc<RefCell<Canvas>>, enabled: bool) {
    let mut canvas = state.borrow_mut();
    canvas.ruler.snap_enabled = enabled;
    canvas.refresh_chrome();
    canvas.area.queue_draw();
}

/// Whether the ruler is visible.
#[must_use]
#[allow(dead_code)]
pub fn ruler_visible(state: &Rc<RefCell<Canvas>>) -> bool {
    state.borrow().ruler.visible
}

/// Current ruler angle in degrees.
#[must_use]
#[allow(dead_code)]
pub fn ruler_angle(state: &Rc<RefCell<Canvas>>) -> f64 {
    state.borrow().ruler.angle_deg
}

/// Whether ruler snapping is enabled.
#[must_use]
#[allow(dead_code)]
pub fn ruler_snap(state: &Rc<RefCell<Canvas>>) -> bool {
    state.borrow().ruler.snap_enabled
}

/// Show or hide the 5 mm graph-paper grid overlay.
pub fn set_grid_visible(state: &Rc<RefCell<Canvas>>, visible: bool) {
    let mut canvas = state.borrow_mut();
    canvas.grid.visible = visible;
    canvas.refresh_chrome();
    canvas.area.queue_draw();
}

/// Toggle the graph-paper grid overlay.
pub fn toggle_grid(state: &Rc<RefCell<Canvas>>) -> bool {
    let visible = !state.borrow().grid.visible;
    set_grid_visible(state, visible);
    visible
}

/// Whether the graph-paper grid is visible.
#[must_use]
#[allow(dead_code)]
pub fn grid_visible(state: &Rc<RefCell<Canvas>>) -> bool {
    state.borrow().grid.visible
}

/// Lock or unlock the current selection.
pub fn toggle_lock_selection(state: &Rc<RefCell<Canvas>>) -> bool {
    let mut canvas = state.borrow_mut();
    let changed = canvas.editor.toggle_lock_selection();
    if changed {
        canvas.refresh_chrome();
        canvas.area.queue_draw();
    }
    changed
}

/// Remove every object lock.
pub fn unlock_all_locked(state: &Rc<RefCell<Canvas>>) -> bool {
    let mut canvas = state.borrow_mut();
    let changed = canvas.editor.unlock_all();
    if changed {
        canvas.refresh_chrome();
        canvas.area.queue_draw();
    }
    changed
}

/// Move the selected objects behind everything else on the current page.
pub fn send_selection_to_back(state: &Rc<RefCell<Canvas>>) -> bool {
    let mut canvas = state.borrow_mut();
    canvas.commit_active_text_session();
    match canvas.editor.send_selection_to_back() {
        Ok(true) => {
            canvas.after_mutation();
            true
        }
        Ok(false) => false,
        Err(error) => {
            eprintln!("send to back failed: {error}");
            false
        }
    }
}

/// Move the selected objects in front of everything else on the current page.
pub fn bring_selection_to_front(state: &Rc<RefCell<Canvas>>) -> bool {
    let mut canvas = state.borrow_mut();
    canvas.commit_active_text_session();
    match canvas.editor.bring_selection_to_front() {
        Ok(true) => {
            canvas.after_mutation();
            true
        }
        Ok(false) => false,
        Err(error) => {
            eprintln!("bring to front failed: {error}");
            false
        }
    }
}

/// Length in centimetres and angle in degrees for a line/arrow.
#[must_use]
pub fn line_length_angle(line: &skrivelio_core::model::LineObject) -> (f64, f64) {
    let dx = line.p2.x - line.p1.x;
    let dy = line.p2.y - line.p1.y;
    let length = dx.hypot(dy);
    (
        skrivelio_render::pt_to_cm(length),
        (-dy).atan2(dx).to_degrees().rem_euclid(360.0),
    )
}

/// Current selected line length in centimetres.
#[must_use]
pub fn selected_line_length_cm(state: &Rc<RefCell<Canvas>>) -> Option<f64> {
    let canvas = state.borrow();
    canvas
        .editor
        .selected_objects()
        .into_iter()
        .find_map(|object| match object {
            Object::Line(line) | Object::Arrow(line) => Some(line_length_angle(&line).0),
            _ => None,
        })
}

/// Current selected line angle in degrees.
#[must_use]
pub fn selected_line_angle(state: &Rc<RefCell<Canvas>>) -> Option<f64> {
    let canvas = state.borrow();
    canvas
        .editor
        .selected_objects()
        .into_iter()
        .find_map(|object| match object {
            Object::Line(line) | Object::Arrow(line) => Some(line_length_angle(&line).1),
            _ => None,
        })
}

/// Update the selected line/arrow to an exact physical length and angle.
pub fn apply_selected_line_geometry(
    state: &Rc<RefCell<Canvas>>,
    length_cm: f64,
    angle_deg: f64,
) -> Result<bool, String> {
    let mut canvas = state.borrow_mut();
    let object_id = canvas
        .editor
        .selected_objects()
        .into_iter()
        .find(|object| matches!(object, Object::Line(_) | Object::Arrow(_)))
        .map(|object| object.id().to_string())
        .ok_or_else(|| "select one line or arrow first".to_string())?;
    let command = crate::properties_panel::line_geometry_command(
        &canvas.editor.project.document,
        &object_id,
        length_cm,
        angle_deg,
    )?;
    canvas.execute_and_refresh_keyed(command, Some("line-geometry"))
}

/// Save to `target` (or the current path) atomically and clear the dirty flag.
pub fn save_project(state: &Rc<RefCell<Canvas>>, target: Option<&Path>) -> Result<PathBuf, String> {
    let mut canvas = state.borrow_mut();
    let old_path = canvas.editor.project.path.clone();
    let target_path = target
        .map(Path::to_path_buf)
        .or_else(|| canvas.editor.project.path.clone())
        .ok_or_else(|| "save needs a file name".to_string())?;
    let written = crate::file_ops::save_project_atomic(&mut canvas.editor.project, &target_path)
        .map_err(|error| error.to_string())?;
    if let Some(old_path) = old_path {
        if old_path != written {
            crate::file_ops::clear_autosave(Some(&old_path));
        }
    }
    canvas.editor.dirty = false;
    canvas.record_recent(&written);
    canvas.display_name = written.file_name().map_or_else(
        || "Untitled".to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    canvas.refresh_title();
    canvas.refresh_chrome();
    canvas.area.queue_draw();
    Ok(written)
}

/// Write a periodic autosave sidecar when dirty; returns the sidecar path.
///
/// An active dirty [`TextEditSession`] is overlaid onto a cloned project snapshot so unsaved
/// typing survives a crash without mutating the live document or closing the editor.
pub fn autosave_now(state: &Rc<RefCell<Canvas>>) -> Option<PathBuf> {
    let canvas = state.borrow();
    let snapshot = autosave_snapshot(
        &canvas.editor.project,
        canvas.text_session.as_ref(),
        canvas.editor.dirty,
    )?;
    crate::file_ops::write_autosave(&snapshot, canvas.editor.project.path.as_deref()).ok()
}

/// Clone the project and overlay any dirty active text session for autosave.
fn autosave_snapshot(
    project: &Project,
    session: Option<&TextEditSession>,
    editor_dirty: bool,
) -> Option<Project> {
    let session_dirty = session.is_some_and(|session| session.dirty);
    if !editor_dirty && !session_dirty {
        return None;
    }
    let mut snapshot = project.clone();
    if let Some(session) = session {
        if session.dirty {
            if let Some(page) = snapshot.document.pages.get_mut(&session.page_id) {
                let working = session.working.clone();
                if let Some(existing) = page
                    .objects
                    .iter_mut()
                    .find(|object| object.id() == working.id)
                {
                    *existing = Object::TextBox(working);
                } else if session.is_new && !working.content.plain_text().trim().is_empty() {
                    page.objects.push(Object::TextBox(working));
                }
            }
        }
    }
    Some(snapshot)
}

/// Set the project dirty flag (used after crash recovery).
pub fn set_dirty(state: &Rc<RefCell<Canvas>>, dirty: bool) {
    let mut canvas = state.borrow_mut();
    canvas.editor.dirty = dirty;
    canvas.refresh_title();
}

/// Install the callback used when a project archive is dropped onto the canvas.
pub fn set_project_open_handler(state: &Rc<RefCell<Canvas>>, handler: ProjectOpenHandler) {
    state.borrow_mut().project_open_handler = Some(handler);
}

/// Render a math preview through the canvas's warm persistent [`MathClient`].
pub fn render_math_preview(
    state: &Rc<RefCell<Canvas>>,
    tex: &str,
    display: bool,
) -> Result<skrivelio_math::MathExpression, String> {
    let mut canvas = state.borrow_mut();
    canvas
        .cache
        .math_mut()
        .expression(tex, display)
        .map_err(|error| error.to_string())
}

/// Lay out an equation-block preview through the canvas's warm persistent [`MathClient`].
pub fn layout_equation_preview(
    state: &Rc<RefCell<Canvas>>,
    block: &skrivelio_core::model::EquationBlockObject,
) -> Result<skrivelio_render::equation_render::EquationLayout, String> {
    let mut canvas = state.borrow_mut();
    skrivelio_render::equation_render::layout_equation(block, canvas.cache.math_mut())
        .map_err(|error| error.to_string())
}

/// Page summaries for the thumbnail sidebar, plus the active index.
#[must_use]
pub fn page_summaries(state: &Rc<RefCell<Canvas>>) -> (Vec<PageSummary>, usize) {
    let canvas = state.borrow();
    let active_id = canvas.editor.active_page_id();
    let mut active_index = 0;
    let mut summaries = Vec::with_capacity(canvas.editor.project.document.page_order.len());
    for (index, page_id) in canvas.editor.project.document.page_order.iter().enumerate() {
        let Some(page) = canvas.editor.project.document.pages.get(page_id) else {
            continue;
        };
        let active = active_id.as_deref() == Some(page_id.as_str());
        if active {
            active_index = index;
        }
        summaries.push(PageSummary {
            id: page_id.clone(),
            size_mm: page.size_mm,
            is_pdf: page.background.kind == "pdf",
            revision: canvas.editor.page_revision(page_id),
            active,
        });
    }
    let active_index = if summaries.is_empty() {
        0
    } else {
        active_index.min(summaries.len() - 1)
    };
    (summaries, active_index)
}

/// Centre the viewport on a page and make it active.
pub fn go_to_page(state: &Rc<RefCell<Canvas>>, index: usize) {
    let mut canvas = state.borrow_mut();
    canvas.focus_page_inner(index);
}

/// Add a blank page after the active page, matching its size.
pub fn add_page_after_active(state: &Rc<RefCell<Canvas>>) -> bool {
    let mut canvas = state.borrow_mut();
    canvas.commit_text_session_inner();
    let Some(active_id) = canvas.editor.active_page_id() else {
        return false;
    };
    let Some(index) = canvas
        .editor
        .project
        .document
        .page_order
        .iter()
        .position(|id| id == &active_id)
    else {
        return false;
    };
    let size_mm = canvas
        .editor
        .project
        .document
        .pages
        .get(&active_id)
        .map_or((210.0, 297.0), |page| page.size_mm);
    let page = Page::new(size_mm);
    let page_id = page.id.clone();
    let Ok(command) = commands::add_page(&canvas.editor.project.document, page, Some(index + 1))
    else {
        return false;
    };
    let changed = canvas.execute_and_refresh(command).unwrap_or(false);
    if changed {
        if let Some(new_index) = canvas
            .layout
            .pages()
            .iter()
            .position(|page| page.id == page_id)
        {
            canvas.focus_page_inner(new_index);
        }
    }
    changed
}

/// Duplicate the active page after itself.
pub fn duplicate_active_page(state: &Rc<RefCell<Canvas>>) -> bool {
    let mut canvas = state.borrow_mut();
    canvas.commit_text_session_inner();
    let Some(page_id) = canvas.editor.active_page_id() else {
        return false;
    };
    let Ok((command, clone)) =
        commands::duplicate_page(&canvas.editor.project.document, &page_id, None)
    else {
        return false;
    };
    let changed = canvas.execute_and_refresh(command).unwrap_or(false);
    if changed {
        if let Some(index) = canvas
            .layout
            .pages()
            .iter()
            .position(|page| page.id == clone.id)
        {
            canvas.focus_page_inner(index);
        }
    }
    changed
}

/// Delete the active page (never the last one).
pub fn delete_active_page(state: &Rc<RefCell<Canvas>>) -> bool {
    let mut canvas = state.borrow_mut();
    canvas.commit_text_session_inner();
    let Some(page_id) = canvas.editor.active_page_id() else {
        return false;
    };
    let Some(index) = canvas
        .editor
        .project
        .document
        .page_order
        .iter()
        .position(|id| id == &page_id)
    else {
        return false;
    };
    let Ok(command) = commands::delete_page(&canvas.editor.project.document, &page_id) else {
        return false;
    };
    let changed = canvas.execute_and_refresh(command).unwrap_or(false);
    if changed {
        let target = index.min(canvas.layout.len().saturating_sub(1));
        canvas.focus_page_inner(target);
    }
    changed
}

/// Move the active page up (`-1`) or down (`+1`).
pub fn move_active_page(state: &Rc<RefCell<Canvas>>, delta: i32) -> bool {
    let mut canvas = state.borrow_mut();
    canvas.commit_text_session_inner();
    let Some(page_id) = canvas.editor.active_page_id() else {
        return false;
    };
    let Some(index) = canvas
        .editor
        .project
        .document
        .page_order
        .iter()
        .position(|id| id == &page_id)
    else {
        return false;
    };
    let target = index as i32 + delta;
    if target < 0 || target as usize >= canvas.editor.project.document.page_order.len() {
        return false;
    }
    let Ok(command) =
        commands::move_page(&canvas.editor.project.document, &page_id, target as usize)
    else {
        return false;
    };
    let changed = canvas.execute_and_refresh(command).unwrap_or(false);
    if changed {
        canvas.focus_page_inner(target as usize);
    }
    changed
}

/// Extend a specific page by blank space (one `edit_page` command).
pub fn extend_page(
    state: &Rc<RefCell<Canvas>>,
    page_id: &str,
    extra_width_mm: f64,
    extra_height_mm: f64,
) -> bool {
    let mut canvas = state.borrow_mut();
    canvas.commit_text_session_inner();
    canvas
        .apply_page_extension_inner(page_id, extra_width_mm, extra_height_mm)
        .unwrap_or(false)
}

/// `(page_id, current_size_mm, imported_pdf_size_mm)` for the page-extension dialog.
pub type PageExtensionInfo = (String, (f64, f64), Option<(f64, f64)>);

/// Current size, PDF source size and id for the page-extension dialog.
#[must_use]
pub fn active_page_extension_info(state: &Rc<RefCell<Canvas>>) -> Option<PageExtensionInfo> {
    let canvas = state.borrow();
    let page_id = canvas.editor.active_page_id()?;
    let page = canvas.editor.project.document.pages.get(&page_id)?;
    let source = if page.background.kind == "pdf" {
        let sha = page.background.asset.as_ref()?;
        let index = page.background.source_page.max(0) as usize;
        canvas.pdf_sizes.get(sha).and_then(|sizes| {
            sizes.get(index).map(|(width, height)| {
                (
                    skrivelio_core::units::pt_to_mm(*width),
                    skrivelio_core::units::pt_to_mm(*height),
                )
            })
        })
    } else {
        None
    };
    Some((page_id, page.size_mm, source))
}

fn active_page_hint(canvas: &Canvas, hint: Option<Point>) -> Point {
    if let Some(hint) = hint {
        return hint;
    }
    let page_size = canvas
        .editor
        .active_page_id()
        .and_then(|id| canvas.editor.project.document.pages.get(&id))
        .map_or((595.0, 842.0), Page::size_pt);
    Point::new(page_size.0 / 2.0, page_size.1 / 2.0)
}

/// Import an image file into the active page.
pub fn import_image_path(
    state: &Rc<RefCell<Canvas>>,
    path: &Path,
    hint: Option<Point>,
) -> Result<String, String> {
    import_image_path_on_page(state, path, None, hint)
}

/// Import an image file onto a specific page (or the active page when `target_page` is `None`).
pub fn import_image_path_on_page(
    state: &Rc<RefCell<Canvas>>,
    path: &Path,
    target_page: Option<&str>,
    hint: Option<Point>,
) -> Result<String, String> {
    let extension = crate::image_import::extension_for_path(path).map_err(|e| e.to_string())?;
    let bytes =
        std::fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let point = {
        let canvas = state.borrow();
        active_page_hint(&canvas, hint)
    };
    let mut canvas = state.borrow_mut();
    canvas.import_image_inner(target_page, &bytes, &extension, point)
}

/// Paste already-encoded image bytes at the pointer when it is over a page.
///
/// The page under the pointer becomes active and the image is centred on the cursor, clamped
/// inside that page. When the pointer is outside every page the active page centre is used.
pub fn import_image_bytes_at_pointer(
    state: &Rc<RefCell<Canvas>>,
    bytes: &[u8],
    extension: &str,
) -> Result<String, String> {
    let (target_page, hint) = {
        let canvas = state.borrow();
        match canvas.page_local_at(canvas.pointer.x, canvas.pointer.y) {
            Some((page_id, local)) => (Some(page_id), local),
            None => (None, active_page_hint(&canvas, None)),
        }
    };
    let mut canvas = state.borrow_mut();
    canvas.import_image_inner(target_page.as_deref(), bytes, extension, hint)
}

/// Import a PDF file after the active page.
pub fn import_pdf_path(state: &Rc<RefCell<Canvas>>, path: &Path) -> Result<usize, String> {
    let bytes =
        std::fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let mut canvas = state.borrow_mut();
    canvas.import_pdf_inner(&bytes)
}

/// Import a dropped image/PDF file according to its extension.
///
/// Project archives are intentionally not opened here: the window installs a
/// `project_open_handler` so drops go through the same unsaved-changes and autosave recovery flow
/// as `File → Open…`.
pub fn import_path_at(
    state: &Rc<RefCell<Canvas>>,
    path: &Path,
    target_page: Option<&str>,
    hint: Option<Point>,
) -> Result<(), String> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if crate::image_import::normalize_extension(&extension).is_ok() {
        import_image_path_on_page(state, path, target_page, hint).map(|_| ())
    } else if extension == "pdf" {
        import_pdf_path(state, path).map(|_| ())
    } else {
        Err(format!("unsupported dropped file type: {extension}"))
    }
}

/// Selected image object on the active page.
#[must_use]
pub fn selected_image(state: &Rc<RefCell<Canvas>>) -> Option<skrivelio_core::model::ImageObject> {
    let canvas = state.borrow();
    let objects = canvas.editor.selected_objects();
    if objects.len() != 1 {
        return None;
    }
    match &objects[0] {
        Object::Image(image) => Some(image.clone()),
        _ => None,
    }
}

/// Apply validated crop fractions to an image object (one `edit_object` command).
pub fn apply_image_crop(
    state: &Rc<RefCell<Canvas>>,
    object_id: &str,
    crop: [f64; 4],
) -> Result<bool, String> {
    let mut canvas = state.borrow_mut();
    let command =
        crate::image_import::crop_command(&canvas.editor.project.document, object_id, crop)
            .map_err(|error| error.to_string())?;
    canvas.execute_and_refresh(command)
}

/// Render a page thumbnail and report whether its PDF background is still pending.
#[must_use]
pub fn thumbnail_png_status(
    state: &Rc<RefCell<Canvas>>,
    page_id: &str,
    target_width_px: u32,
) -> Option<(Vec<u8>, bool)> {
    let (page, revision) = {
        let canvas = state.borrow();
        let page = canvas.editor.project.document.pages.get(page_id)?.clone();
        (page, canvas.editor.page_revision(page_id))
    };
    let (png, needs_poll, pending_pdf) = {
        let mut canvas = state.borrow_mut();
        let background = canvas.background_layer_for(&page);
        let mut needs_poll = false;
        if let Some(layer) = &background {
            let (page_w, _) = page.size_pt();
            let zoom = f64::from(target_width_px.max(1)) / page_w.max(1.0);
            if !canvas.cache.has_pdf_raster(layer, zoom, 1.0) {
                let (width_px, height_px) = layer.target_size(zoom, 1.0);
                needs_poll = canvas.request_pdf_for(layer.key(), width_px, height_px);
            }
        }
        let render = canvas
            .cache
            .render_thumbnail(&page, revision, target_width_px, background.as_ref())
            .ok()?;
        let mut png = Vec::new();
        render.surface.write_to_png(&mut png).ok()?;
        (png, needs_poll, render.pending_pdf)
    };
    if needs_poll {
        ensure_poll(state);
    }
    Some((png, pending_pdf))
}

/// Convert GDK surface/window coordinates from a legacy event into `area`-local widget pixels.
///
/// `EventControllerLegacy` delivers positions relative to the toplevel GDK surface, so they must be
/// offset by the native surface transform and mapped through `compute_point` before they can be
/// compared with widget-local pointer/motion coordinates.
fn surface_to_widget_coords(area: &impl IsA<gtk4::Widget>, sx: f64, sy: f64) -> Option<(f64, f64)> {
    let native = area.native()?;
    let (nx, ny) = native.surface_transform();
    let root_pt = gtk4::graphene::Point::new((sx - nx) as f32, (sy - ny) as f32);
    let local = native.compute_point(area, &root_pt)?;
    Some((f64::from(local.x()), f64::from(local.y())))
}

fn event_to_widget_coords(area: &impl IsA<gtk4::Widget>, event: &gdk::Event) -> Option<(f64, f64)> {
    let (sx, sy) = event.position()?;
    surface_to_widget_coords(area, sx, sy)
}

fn connect(state: &Rc<RefCell<Canvas>>) {
    let draw_state = Rc::clone(state);
    state
        .borrow()
        .area
        .set_snapshot_func(move |_area, snapshot, width, height| {
            snapshot_canvas(&draw_state, snapshot, width, height);
        });

    let motion_state = Rc::clone(state);
    let motion = gtk4::EventControllerMotion::new();
    motion.connect_motion(move |_controller, x, y| {
        let mut canvas = motion_state.borrow_mut();
        canvas.pointer = Point::new(x, y);
        if canvas.left_button_down || canvas.middle_button_down {
            return;
        }
        let now = Instant::now();
        if now.duration_since(canvas.last_cursor_status) < Duration::from_millis(50) {
            return;
        }
        canvas.last_cursor_status = now;
        let doc_point = canvas.viewport.px_to_doc(canvas.pointer);
        let text = if let Some((index, local)) = canvas.layout.page_at_doc_point(doc_point) {
            format!("{:.1}, {:.1} pt  ·  page {}", local.x, local.y, index + 1)
        } else {
            format!("{:.1}, {:.1} pt", doc_point.x, doc_point.y)
        };
        canvas.chrome.cursor_status.set_text(&text);
    });
    state.borrow().area.add_controller(motion);

    let scroll_state = Rc::clone(state);
    let scroll = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::BOTH_AXES);
    let scroll_for_modifiers = scroll.clone();
    scroll.connect_scroll(move |_controller, dx, dy| {
        let modifiers = scroll_for_modifiers.current_event_state();
        let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
        let ctrl = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
        let alt = modifiers.contains(gdk::ModifierType::ALT_MASK);
        if alt {
            let mut changed = false;
            {
                let mut canvas = scroll_state.borrow_mut();
                let doc = canvas.viewport.px_to_doc(canvas.pointer);
                let zoom = canvas.viewport.zoom.max(1e-6);
                if canvas.ruler.visible && canvas.ruler.hit_test_body(doc, 8.0 / zoom) {
                    let step = if shift { 5.0 } else { 1.0 };
                    let direction = if dy > 0.0 {
                        1.0
                    } else if dy < 0.0 {
                        -1.0
                    } else {
                        0.0
                    };
                    if direction != 0.0 {
                        let angle = canvas.ruler.angle_deg + direction * step;
                        canvas.ruler.set_angle(angle);
                        canvas.refresh_chrome();
                        canvas.area.queue_draw();
                        changed = true;
                    }
                }
            }
            if changed {
                return glib::Propagation::Stop;
            }
        }
        let mut settle = false;
        {
            let mut canvas = scroll_state.borrow_mut();
            let width = canvas.area.width() as f64;
            let height = canvas.area.height() as f64;
            if ctrl {
                let anchor = canvas.pointer;
                let factor = 1.15_f64.powf(-dy);
                let zoom = canvas.viewport.zoom * factor;
                canvas.viewport.zoom_around_widget_point(anchor, zoom);
                canvas.clamp_view(width, height);
                canvas.settled = false;
                canvas.drag_surface = None;
                canvas.cache.clear_excluded_base();
                canvas.refresh_chrome();
                // Repaint immediately with the cached/bucketed raster so the zoom follows the
                // wheel without waiting for the settle timer. The timer still re-renders a crisp
                // surface at the final exact zoom once the gesture stops.
                canvas.area.queue_draw();
                settle = true;
            } else {
                if shift {
                    canvas.viewport.pan.x -= dy * 60.0;
                } else {
                    canvas.viewport.pan.x -= dx * 60.0;
                    canvas.viewport.pan.y -= dy * 60.0;
                }
                canvas.clamp_view(width, height);
                canvas.area.queue_draw();
            }
        }
        if settle {
            schedule_settle(&scroll_state);
        }
        glib::Propagation::Stop
    });
    state.borrow().area.add_controller(scroll);

    // One legacy controller handles primary/middle presses, drags and releases. Using a single
    // controller avoids click-vs-drag gesture arbitration swallowing simple selection clicks.
    let pointer_state = Rc::clone(state);
    let pointer_area = state.borrow().area.clone();
    let pointer = gtk4::EventControllerLegacy::new();
    pointer.connect_event(move |_controller, event| {
        let Some((x, y)) = event_to_widget_coords(&pointer_area, event) else {
            return glib::Propagation::Proceed;
        };
        let modifiers = event.modifier_state();
        match event.event_type() {
            gdk::EventType::ButtonPress => {
                let Some(button) = event.downcast_ref::<gdk::ButtonEvent>() else {
                    return glib::Propagation::Proceed;
                };
                match button.button() {
                    1 => {
                        let click_count =
                            pointer_state.borrow_mut().register_click(Point::new(x, y));
                        pointer_state.borrow_mut().left_button_down = true;
                        begin_primary(&pointer_state, x, y, modifiers, click_count);
                        glib::Propagation::Stop
                    }
                    2 => {
                        let mut canvas = pointer_state.borrow_mut();
                        canvas.middle_button_down = true;
                        canvas.drag_start_view = Point::new(x, y);
                        canvas.pan_start = Some(canvas.viewport.pan);
                        glib::Propagation::Stop
                    }
                    _ => glib::Propagation::Proceed,
                }
            }
            gdk::EventType::ButtonRelease => {
                let Some(button) = event.downcast_ref::<gdk::ButtonEvent>() else {
                    return glib::Propagation::Proceed;
                };
                match button.button() {
                    1 => {
                        let left_down = pointer_state.borrow().left_button_down;
                        if left_down {
                            pointer_state.borrow_mut().left_button_down = false;
                            end_primary(&pointer_state, x, y, modifiers);
                        }
                        glib::Propagation::Stop
                    }
                    2 => {
                        let mut canvas = pointer_state.borrow_mut();
                        canvas.middle_button_down = false;
                        canvas.pan_start = None;
                        glib::Propagation::Stop
                    }
                    _ => glib::Propagation::Proceed,
                }
            }
            gdk::EventType::MotionNotify => {
                let (left, middle, start_view, start_pan) = {
                    let canvas = pointer_state.borrow();
                    (
                        canvas.left_button_down,
                        canvas.middle_button_down,
                        canvas.drag_start_view,
                        canvas.pan_start.is_some(),
                    )
                };
                if middle || start_pan {
                    drag_pan(&pointer_state, x - start_view.x, y - start_view.y);
                } else if left {
                    let pen_history = {
                        let canvas = pointer_state.borrow();
                        if canvas.editor.active_tool == ToolKind::Pen && canvas.tool_pressed {
                            event.history()
                        } else {
                            Vec::new()
                        }
                    };
                    for coord in pen_history {
                        if !coord
                            .flags()
                            .contains(gdk::AxisFlags::X | gdk::AxisFlags::Y)
                        {
                            continue;
                        }
                        let axes = coord.axes();
                        // GdkTimeCoord.axes is indexed by GdkAxisUse: 0 = Ignore, 1 = X, 2 = Y.
                        let (sx, sy) = (axes[1], axes[2]);
                        if !sx.is_finite() || !sy.is_finite() {
                            continue;
                        }
                        if let Some((hx, hy)) = surface_to_widget_coords(&pointer_area, sx, sy) {
                            feed_pen_history_point(&pointer_state, Point::new(hx, hy), modifiers);
                        }
                    }
                    update_primary(
                        &pointer_state,
                        x - start_view.x,
                        y - start_view.y,
                        modifiers,
                    );
                }
                glib::Propagation::Proceed
            }
            _ => glib::Propagation::Proceed,
        }
    });
    state.borrow().area.add_controller(pointer);
    install_drop_target(state);
}

/// Accept image, PDF and project files dropped onto the canvas.
fn install_drop_target(state: &Rc<RefCell<Canvas>>) {
    let area = state.borrow().area.clone();
    let target = gtk4::DropTarget::new(gio::File::static_type(), gdk::DragAction::COPY);
    let drop_state = Rc::clone(state);
    target.connect_drop(move |_target, value, x, y| {
        let Ok(file) = value.get::<gio::File>() else {
            return false;
        };
        let Some(path) = file.path() else {
            return false;
        };
        let (target_page, hint) = {
            let canvas = drop_state.borrow();
            match canvas.page_local_at(x, y) {
                Some((page_id, local)) => (Some(page_id), Some(local)),
                None => (None, None),
            }
        };
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if matches!(extension.as_str(), "skrivelio" | "techdoc" | "bak") {
            let handler = drop_state.borrow().project_open_handler.clone();
            if let Some(handler) = handler {
                handler(&path);
                return true;
            }
            eprintln!("no project open handler is installed for dropped archives");
            return false;
        }
        match import_path_at(&drop_state, &path, target_page.as_deref(), hint) {
            Ok(()) => true,
            Err(error) => {
                eprintln!("drop import failed: {error}");
                false
            }
        }
    });
    area.add_controller(target);
}

fn modifiers_from(event_state: gdk::ModifierType) -> Modifiers {
    Modifiers {
        shift: event_state.contains(gdk::ModifierType::SHIFT_MASK),
        alt: event_state.contains(gdk::ModifierType::ALT_MASK),
        ctrl: event_state.contains(gdk::ModifierType::CONTROL_MASK),
    }
}

fn begin_primary(
    state: &Rc<RefCell<Canvas>>,
    x: f64,
    y: f64,
    event_state: gdk::ModifierType,
    click_count: u32,
) {
    // Drop the RefCell borrow before grabbing focus: taking focus away from a SpinButton
    // synchronously commits its value and emits `value_changed`, which borrows `state` mutably.
    let area = state.borrow().area.clone();
    area.grab_focus();
    let mut pending_equation: Option<EquationEditorState> = None;
    let mut pending_math: Option<(usize, usize)> = None;
    let mut started_text = false;
    let mut start_math = false;
    let mut handled_inside_text = false;
    let mut committed_text_click = false;
    {
        let mut canvas = state.borrow_mut();
        canvas.draw_ruler_mode = DrawRulerMode::Free;
        canvas.pointer = Point::new(x, y);
        canvas.drag_start_view = canvas.pointer;
        if canvas.space_down {
            canvas.pan_start = Some(canvas.viewport.pan);
            canvas.tool_pressed = false;
            return;
        }
        if canvas.ruler_armed {
            let start_doc = canvas.viewport.px_to_doc(canvas.pointer);
            canvas.ruler_placement = Some(RulerPlacement { start_doc });
            canvas.ruler.origin_pt = start_doc;
            canvas.ruler.set_length_cm(0.0);
            canvas.ruler.visible = true;
            canvas.tool_pressed = false;
            canvas.refresh_chrome();
            canvas.area.queue_draw();
            return;
        }
        let shift = event_state.contains(gdk::ModifierType::SHIFT_MASK);
        let zoom = canvas.viewport.zoom;
        let doc = canvas.viewport.px_to_doc(canvas.pointer);
        let draw_mode = ruler_draw_mode(&canvas.ruler, canvas.editor.active_tool, doc, zoom);
        if canvas.ruler.visible {
            if let Some(side) = canvas.ruler.hit_test_handle(doc, zoom) {
                // Keep the opposite end fixed while the dragged knob rotates/resizes.
                let anchor = match side {
                    RulerHandle::Left => canvas.ruler.rotate_handle(),
                    RulerHandle::Right => canvas.ruler.origin_pt,
                };
                canvas.ruler_drag = Some(RulerDrag {
                    mode: RulerDragMode::RotateResize { side, anchor },
                    start_doc: doc,
                    start_origin: canvas.ruler.origin_pt,
                });
                canvas.tool_pressed = false;
                canvas.area.queue_draw();
                return;
            }
            if canvas.ruler.hit_test_body(doc, 8.0 / zoom.max(1e-6)) {
                let near_edge = canvas
                    .ruler
                    .snap_point(doc, RULER_SNAP_PX / zoom.max(1e-6), false)
                    .is_some();
                let starts_on_protractor = draw_mode == DrawRulerMode::FromOrigin;
                if !((near_edge || starts_on_protractor) && canvas.editor.active_tool.is_draw()) {
                    canvas.ruler_drag = Some(RulerDrag {
                        mode: RulerDragMode::Move,
                        start_doc: doc,
                        start_origin: canvas.ruler.origin_pt,
                    });
                    canvas.tool_pressed = false;
                    canvas.area.queue_draw();
                    return;
                }
            }
        }

        if canvas.text_session.is_some() {
            let session_rect = canvas
                .text_session
                .as_ref()
                .map(|session| session.working.geometry.rect);
            let session_local = canvas.session_local_at(Point::new(x, y));
            let inside = match (session_rect, session_local) {
                (Some(rect), Some(local)) => {
                    local.x >= -4.0
                        && local.y >= -4.0
                        && local.x <= rect.w + 4.0
                        && local.y <= rect.h + 4.0
                }
                _ => false,
            };
            if inside {
                if let (Some(session), Some(local)) = (canvas.text_session.as_mut(), session_local)
                {
                    if let Some(PointerAction::EditMath(block, run)) =
                        session.pointer_down(local, shift, click_count as usize)
                    {
                        pending_math = Some((block, run));
                    }
                }
                canvas.caret_visible = true;
                canvas.tool_pressed = false;
                handled_inside_text = true;
                canvas.area.queue_draw();
            } else {
                canvas.commit_text_session_inner();
                canvas.tool_pressed = false;
                canvas.left_button_down = false;
                committed_text_click = true;
            }
        }

        // Clicking outside a text box commits it and consumes the whole click/release cycle.
        // Without this early return a tiny pointer motion before ButtonRelease would be fed to a
        // stale Select gesture and could move or deselect the text box we just committed.
        if committed_text_click {
            canvas.area.queue_draw();
            return;
        }

        if !handled_inside_text && pending_math.is_none() {
            let Some((page_id, local)) = canvas.page_local_at(x, y) else {
                canvas.editor.clear_selection();
                canvas.area.queue_draw();
                canvas.tool_pressed = false;
                return;
            };
            if canvas.editor.selection.page_id.as_deref() != Some(&page_id) {
                canvas.editor.set_active_page(&page_id);
            }
            let modifiers = modifiers_from(event_state);
            let zoom = canvas.viewport.zoom;
            let page_objects: Vec<skrivelio_core::model::Object> = canvas
                .editor
                .active_page()
                .map(|page| page.objects.clone())
                .unwrap_or_default()
                .into_iter()
                .filter(|object| !canvas.editor.is_locked(object.id()))
                .collect();
            let hit = hit_test(&page_objects, local, 6.0 / zoom.max(1e-6))
                .map(|object| object.id().to_string());

            if click_count >= 2 && canvas.editor.active_tool == ToolKind::Select {
                if let Some(hit_id) = &hit {
                    if let Some(index) =
                        page_objects.iter().position(|object| object.id() == hit_id)
                    {
                        match page_objects[index].clone() {
                            Object::TextBox(text) => {
                                canvas.start_text_existing(page_id.clone(), index, text);
                                started_text = true;
                            }
                            Object::EquationBlock(block) => {
                                pending_equation = Some(EquationEditorState::from_block(
                                    page_id.clone(),
                                    index,
                                    block,
                                ));
                            }
                            _ => {}
                        }
                    }
                }
            }

            if pending_equation.is_none() && !started_text {
                match canvas.editor.active_tool {
                    ToolKind::Select => {
                        let Canvas { select, editor, .. } = &mut *canvas;
                        if modifiers.ctrl {
                            select.press_marquee(editor, local, Point::new(x, y), zoom, modifiers);
                        } else {
                            select.press(editor, local, Point::new(x, y), zoom, modifiers);
                        }
                        canvas.tool_pressed = true;
                    }
                    ToolKind::BoxSelect => {
                        let Canvas { select, editor, .. } = &mut *canvas;
                        select.press_marquee(editor, local, Point::new(x, y), zoom, modifiers);
                        canvas.tool_pressed = true;
                    }
                    ToolKind::Text => {
                        let page_width = canvas
                            .layout
                            .pages()
                            .iter()
                            .find(|page| page.id == page_id)
                            .map_or(595.0, |page| page.size_pt.0);
                        canvas.start_text_new(page_id.clone(), local, page_width);
                        started_text = true;
                    }
                    ToolKind::Math => {
                        let page_width = canvas
                            .layout
                            .pages()
                            .iter()
                            .find(|page| page.id == page_id)
                            .map_or(595.0, |page| page.size_pt.0);
                        canvas.start_text_new(page_id.clone(), local, page_width);
                        started_text = true;
                        start_math = true;
                    }
                    ToolKind::Equation => {
                        let page_width = canvas
                            .layout
                            .pages()
                            .iter()
                            .find(|page| page.id == page_id)
                            .map_or(595.0, |page| page.size_pt.0);
                        let page_object_count = canvas
                            .editor
                            .project
                            .document
                            .pages
                            .get(&page_id)
                            .map_or(0, |page| page.objects.len());
                        let width = (page_width - local.x - 12.0).clamp(120.0, 440.0);
                        let rect = Rect::new(local.x.max(0.0), local.y.max(0.0), width, 100.0);
                        pending_equation = Some(EquationEditorState::new_box(
                            page_id,
                            rect,
                            page_object_count,
                        ));
                        canvas.tool_pressed = false;
                    }
                    _ => {
                        let page_origin = canvas
                            .layout
                            .pages()
                            .iter()
                            .find(|page| page.id == page_id)
                            .map_or(Point::default(), |page| page.origin);
                        let draw_local =
                            canvas.begin_draw_snap_local(page_origin, local, modifiers);
                        let draw_mode = canvas.draw_ruler_mode;
                        let Canvas { draw, editor, .. } = &mut *canvas;
                        draw.press(editor, draw_local, modifiers);
                        if draw_mode == DrawRulerMode::FromOrigin {
                            // A click on the scale should already show the line from the 0 mark
                            // to the cursor; dragging then extends it.
                            draw.move_to(local, draw_controller_modifiers(draw_mode, modifiers));
                        }
                        canvas.tool_pressed = true;
                    }
                }
                canvas.area.queue_draw();
            }
        }
    }
    if let Some(draft) = pending_equation {
        let window = state.borrow().window.clone();
        equation_dialog::open(&window, state, draft);
    }
    if let Some((block, run)) = pending_math {
        text_open_math_replace(state, block, run);
    }
    if start_math {
        text_open_math(state);
    }
    if started_text || text_session_active(state) {
        ensure_caret_blink(state);
    }
}

fn feed_pen_history_point(
    state: &Rc<RefCell<Canvas>>,
    view: Point,
    event_state: gdk::ModifierType,
) {
    let mut canvas = state.borrow_mut();
    if canvas.pan_start.is_some()
        || canvas.ruler_drag.is_some()
        || canvas.text_session.is_some()
        || canvas.editor.active_tool != ToolKind::Pen
    {
        return;
    }
    let Some(local) = canvas
        .page_local_at(view.x, view.y)
        .map(|(_, local)| local)
        .or_else(|| canvas.active_page_local(view.x, view.y))
    else {
        return;
    };
    let modifiers = modifiers_from(event_state);
    let page_origin = canvas
        .editor
        .active_page_id()
        .and_then(|id| {
            canvas
                .layout
                .pages()
                .iter()
                .find(|page| page.id == id)
                .map(|page| page.origin)
        })
        .unwrap_or_default();
    let draw_local = canvas.draw_pointer_local(page_origin, local, modifiers);
    let draw_modifiers = draw_controller_modifiers(canvas.draw_ruler_mode, modifiers);
    canvas.draw.move_to(draw_local, draw_modifiers);
}

fn update_primary(
    state: &Rc<RefCell<Canvas>>,
    offset_x: f64,
    offset_y: f64,
    event_state: gdk::ModifierType,
) {
    let mut canvas = state.borrow_mut();
    if canvas.pan_start.is_some() {
        drop(canvas);
        drag_pan(state, offset_x, offset_y);
        return;
    }
    let view = Point::new(
        canvas.drag_start_view.x + offset_x,
        canvas.drag_start_view.y + offset_y,
    );
    canvas.pointer = view;
    if let Some(placement) = canvas.ruler_placement {
        let doc = canvas.viewport.px_to_doc(view);
        let shift = event_state.contains(gdk::ModifierType::SHIFT_MASK);
        canvas.update_ruler_placement_inner(placement.start_doc, doc, shift);
        return;
    }
    if canvas.ruler_drag.is_some() {
        let doc = canvas.viewport.px_to_doc(view);
        let shift = event_state.contains(gdk::ModifierType::SHIFT_MASK);
        canvas.update_ruler_drag_inner(doc, shift);
        return;
    }
    if canvas.text_session.is_some() {
        if let Some(local) = canvas.session_local_at(view) {
            if let Some(session) = canvas.text_session.as_mut() {
                session.pointer_drag(local);
            }
            canvas.caret_visible = true;
            canvas.area.queue_draw();
        }
        return;
    }
    if !canvas.tool_pressed {
        return;
    }
    let Some(local) = canvas
        .page_local_at(view.x, view.y)
        .map(|(_, local)| local)
        .or_else(|| canvas.active_page_local(view.x, view.y))
    else {
        return;
    };
    let modifiers = modifiers_from(event_state);
    let zoom = canvas.viewport.zoom;
    let page_origin = canvas
        .editor
        .active_page_id()
        .and_then(|id| {
            canvas
                .layout
                .pages()
                .iter()
                .find(|page| page.id == id)
                .map(|page| page.origin)
        })
        .unwrap_or_default();
    match canvas.editor.active_tool {
        ToolKind::Select | ToolKind::BoxSelect => canvas.select.move_to(local, zoom, modifiers),
        tool if tool.is_draw() => {
            let draw_local = canvas.draw_pointer_local(page_origin, local, modifiers);
            let draw_modifiers = draw_controller_modifiers(canvas.draw_ruler_mode, modifiers);
            canvas.draw.move_to(draw_local, draw_modifiers);
        }
        _ => {}
    }
    canvas.area.queue_draw();
}

fn end_primary(state: &Rc<RefCell<Canvas>>, x: f64, y: f64, event_state: gdk::ModifierType) {
    let mut canvas = state.borrow_mut();
    canvas.drag_surface = None;
    canvas.cache.clear_excluded_base();
    canvas.pointer = Point::new(x, y);
    if let Some(placement) = canvas.ruler_placement.take() {
        let doc = canvas.viewport.px_to_doc(canvas.pointer);
        let shift = event_state.contains(gdk::ModifierType::SHIFT_MASK);
        canvas.update_ruler_placement_inner(placement.start_doc, doc, shift);
        canvas.finish_ruler_placement_inner();
        return;
    }
    if canvas.ruler_drag.take().is_some() {
        canvas.area.queue_draw();
        return;
    }
    if canvas.pan_start.is_some() {
        canvas.pan_start = None;
        return;
    }
    if canvas.text_session.is_some() {
        return;
    }
    if !canvas.tool_pressed {
        return;
    }
    canvas.tool_pressed = false;
    let Some(local) = canvas
        .page_local_at(x, y)
        .map(|(_, local)| local)
        .or_else(|| canvas.active_page_local(x, y))
    else {
        return;
    };
    let modifiers = modifiers_from(event_state);
    let zoom = canvas.viewport.zoom;
    let page_origin = canvas
        .editor
        .active_page_id()
        .and_then(|id| {
            canvas
                .layout
                .pages()
                .iter()
                .find(|page| page.id == id)
                .map(|page| page.origin)
        })
        .unwrap_or_default();
    let was_box_select = canvas.editor.active_tool == ToolKind::BoxSelect;
    let result = match canvas.editor.active_tool {
        ToolKind::Select | ToolKind::BoxSelect => {
            let Canvas { select, editor, .. } = &mut *canvas;
            select.release(editor, local, zoom, modifiers)
        }
        tool if tool.is_draw() => {
            let draw_local = canvas.draw_pointer_local(page_origin, local, modifiers);
            let draw_modifiers = draw_controller_modifiers(canvas.draw_ruler_mode, modifiers);
            let Canvas { draw, editor, .. } = &mut *canvas;
            draw.release(editor, draw_local, draw_modifiers)
        }
        _ => Ok(false),
    };
    canvas.draw_ruler_mode = DrawRulerMode::Free;
    match result {
        Ok(true) => canvas.after_mutation(),
        Ok(false) => {
            if was_box_select {
                canvas.refresh_chrome();
            }
            canvas.area.queue_draw();
        }
        Err(error) => {
            eprintln!("tool release failed: {error}");
            canvas.area.queue_draw();
        }
    }
}

fn drag_pan(state: &Rc<RefCell<Canvas>>, offset_x: f64, offset_y: f64) {
    let mut canvas = state.borrow_mut();
    let Some(start) = canvas.pan_start else {
        return;
    };
    canvas.viewport.pan = Point::new(start.x + offset_x, start.y + offset_y);
    let width = canvas.area.width() as f64;
    let height = canvas.area.height() as f64;
    canvas.clamp_view(width, height);
    canvas.area.queue_draw();
}

/// Set the Space key state used by Space + left-drag panning.
pub fn set_space_down(state: &Rc<RefCell<Canvas>>, down: bool) {
    state.borrow_mut().space_down = down;
}

/// Switch the active tool.
pub fn set_tool(state: &Rc<RefCell<Canvas>>, tool: ToolKind) {
    let mut canvas = state.borrow_mut();
    canvas.drag_surface = None;
    canvas.cache.clear_excluded_base();
    let was_ruler_armed = canvas.ruler_armed || canvas.ruler_placement.is_some();
    if was_ruler_armed {
        canvas.ruler_armed = false;
        canvas.ruler_placement = None;
    }
    if canvas.text_session.is_some() {
        canvas.commit_text_session_inner();
    }
    if canvas.editor.active_tool == tool {
        if was_ruler_armed {
            canvas.refresh_chrome();
            canvas.area.queue_draw();
        }
        return;
    }
    if canvas.select.is_active() {
        let Canvas { select, editor, .. } = &mut *canvas;
        select.cancel(editor);
    }
    canvas.draw.cancel();
    canvas.draw_ruler_mode = DrawRulerMode::Free;
    canvas.draw.set_tool(tool);
    canvas.editor.active_tool = tool;
    canvas.refresh_chrome();
    canvas.area.queue_draw();
}

/// Zoom in/out around the view centre.
pub fn zoom_by(state: &Rc<RefCell<Canvas>>, factor: f64) {
    let mut canvas = state.borrow_mut();
    canvas.drag_surface = None;
    canvas.cache.clear_excluded_base();
    let anchor = Point::new(
        f64::from(canvas.area.width()) / 2.0,
        f64::from(canvas.area.height()) / 2.0,
    );
    let zoom = canvas.viewport.zoom * factor;
    canvas.viewport.zoom_around_widget_point(anchor, zoom);
    let width = canvas.area.width() as f64;
    let height = canvas.area.height() as f64;
    canvas.clamp_view(width, height);
    canvas.settled = false;
    canvas.refresh_chrome();
    canvas.area.queue_draw();
    drop(canvas);
    schedule_settle(state);
}

/// Reset zoom to 100% around the view centre.
pub fn reset_zoom(state: &Rc<RefCell<Canvas>>) {
    let mut canvas = state.borrow_mut();
    canvas.drag_surface = None;
    canvas.cache.clear_excluded_base();
    let anchor = Point::new(
        f64::from(canvas.area.width()) / 2.0,
        f64::from(canvas.area.height()) / 2.0,
    );
    canvas.viewport.zoom_around_widget_point(anchor, 1.0);
    let width = canvas.area.width() as f64;
    let height = canvas.area.height() as f64;
    canvas.clamp_view(width, height);
    canvas.settled = true;
    canvas.refresh_chrome();
    canvas.area.queue_draw();
}

/// Fit the document width into the canvas.
pub fn fit_width(state: &Rc<RefCell<Canvas>>) {
    let mut canvas = state.borrow_mut();
    canvas.drag_surface = None;
    canvas.cache.clear_excluded_base();
    let width = f64::from(canvas.area.width());
    canvas.fit_width_inner(width);
    canvas.settled = true;
    canvas.refresh_chrome();
    canvas.area.queue_draw();
}

fn schedule_settle(state: &Rc<RefCell<Canvas>>) {
    let (generation, settled) = {
        let mut canvas = state.borrow_mut();
        canvas.settle_generation = canvas.settle_generation.wrapping_add(1);
        (canvas.settle_generation, canvas.settled)
    };
    if settled {
        return;
    }
    let clone = Rc::clone(state);
    glib::timeout_add_local_once(Duration::from_millis(150), move || {
        let mut canvas = clone.borrow_mut();
        if canvas.settle_generation == generation {
            canvas.settled = true;
            canvas.area.queue_draw();
        }
    });
}

fn ensure_poll(state: &Rc<RefCell<Canvas>>) {
    {
        let mut canvas = state.borrow_mut();
        if canvas.polling {
            return;
        }
        canvas.polling = true;
    }
    let clone = Rc::clone(state);
    glib::timeout_add_local_once(Duration::from_millis(16), move || poll_pdf(&clone));
}

fn poll_pdf(state: &Rc<RefCell<Canvas>>) {
    let mut redraw = false;
    let reschedule;
    {
        let mut canvas = state.borrow_mut();
        while let Some(result) = canvas.worker.try_recv() {
            canvas.requested_pdf.remove(&result.key);
            if let Some(error) = result.error {
                eprintln!(
                    "PDF background failed for {} page {}: {error}",
                    result.key.asset_sha, result.key.source_page
                );
                canvas.chrome.pdf_status.set_text(&format!(
                    "PDF background unavailable (asset {} page {}): {error}",
                    result.key.asset_sha,
                    result.key.source_page + 1
                ));
                canvas.failed_pdf.insert(result.key);
            } else if let Err(error) = canvas.cache.insert_pdf_result(
                &result.key,
                result.width_px,
                result.height_px,
                &result.rgba,
            ) {
                eprintln!("cannot cache PDF background raster: {error}");
                canvas
                    .chrome
                    .pdf_status
                    .set_text(&format!("Cannot cache PDF background: {error}"));
            } else {
                redraw = true;
            }
        }
        if redraw && canvas.requested_pdf.is_empty() {
            canvas.chrome.pdf_status.set_text("");
        }
        // Keep the poll alive while any request is still tracked, even if the worker has already
        // drained its queue (the result may be in flight or the worker may need a retry).
        reschedule = canvas.worker.has_pending() || !canvas.requested_pdf.is_empty();
        if !reschedule {
            canvas.polling = false;
        }
        if redraw {
            canvas.area.queue_draw();
        }
    }
    if reschedule {
        let clone = Rc::clone(state);
        glib::timeout_add_local_once(Duration::from_millis(16), move || poll_pdf(&clone));
    }
}

fn texture_from_cairo_surface(surface: &cairo::ImageSurface) -> Result<gdk::Texture, String> {
    surface.flush();
    let width = surface.width();
    let height = surface.height();
    let stride = surface.stride() as usize;
    if width <= 0 || height <= 0 {
        return Err("empty surface".to_string());
    }
    let mut bytes: Option<glib::Bytes> = None;
    surface
        .with_data(|data| {
            bytes = Some(glib::Bytes::from(data));
        })
        .map_err(|error| error.to_string())?;
    let bytes = bytes.ok_or_else(|| "surface data unavailable".to_string())?;
    let texture = gdk::MemoryTexture::new(
        width,
        height,
        gdk::MemoryFormat::B8g8r8a8Premultiplied,
        &bytes,
        stride,
    );
    Ok(texture.upcast())
}

fn intersect_rect(a: Rect, b: Rect) -> Option<Rect> {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.w).min(b.x + b.w);
    let y1 = (a.y + a.h).min(b.y + b.h);
    (x1 > x0 && y1 > y0).then_some(Rect::new(x0, y0, x1 - x0, y1 - y0))
}

/// Append a tight Cairo node clipped to the viewport and draw in widget coordinates.
fn append_cairo_in(
    snapshot: &gtk4::Snapshot,
    rect: Rect,
    viewport: Rect,
    draw: impl FnOnce(&cairo::Context),
) {
    let Some(clipped) = intersect_rect(rect, viewport) else {
        return;
    };
    let bounds = gtk4::graphene::Rect::new(
        clipped.x as f32,
        clipped.y as f32,
        clipped.w as f32,
        clipped.h as f32,
    );
    let cr = snapshot.append_cairo(&bounds);
    draw(&cr);
}

fn page_local_to_screen(page_px: Point, rect: Rect, zoom: f64, margin: f64) -> Rect {
    Rect::new(
        page_px.x + rect.x * zoom - margin,
        page_px.y + rect.y * zoom - margin,
        rect.w * zoom + margin * 2.0,
        rect.h * zoom + margin * 2.0,
    )
}

fn object_bounds(objects: &[Object]) -> Option<Rect> {
    let mut bounds: Option<Rect> = None;
    for object in objects {
        let next = object.bounds();
        bounds = Some(match bounds {
            None => next,
            Some(current) => {
                let x0 = current.x.min(next.x);
                let y0 = current.y.min(next.y);
                let x1 = (current.x + current.w).max(next.x + next.w);
                let y1 = (current.y + current.h).max(next.y + next.h);
                Rect::new(x0, y0, x1 - x0, y1 - y0)
            }
        });
    }
    bounds
}

fn snapshot_canvas(
    state: &Rc<RefCell<Canvas>>,
    snapshot: &gtk4::Snapshot,
    width: f32,
    height: f32,
) {
    let mut needs_poll = false;
    let mut fit_applied = false;
    let mut pending_page_status: Option<String> = None;
    {
        let mut canvas = state.borrow_mut();
        let canvas = &mut *canvas;
        let width = f64::from(width.max(1.0));
        let height = f64::from(height.max(1.0));
        if canvas.fit_pending && width > 2.0 * VIEW_MARGIN_PX {
            canvas.fit_width_inner(width);
            canvas.fit_pending = false;
            fit_applied = true;
        }
        snapshot.append_color(
            &gdk::RGBA::new(DESK_RED as f32, DESK_GREEN as f32, DESK_BLUE as f32, 1.0),
            &gtk4::graphene::Rect::new(0.0, 0.0, width as f32, height as f32),
        );
        if canvas.layout.is_empty() {
            return;
        }
        let zoom = canvas.viewport.zoom;
        let dpr = canvas.dpr();
        let render_zoom = if canvas.settled {
            zoom
        } else {
            zoom_bucket_for(zoom)
        };
        let active_page_id = canvas.editor.active_page_id();
        let active_page_index = active_page_id.as_ref().and_then(|page_id| {
            canvas
                .layout
                .pages()
                .iter()
                .position(|page| &page.id == page_id)
        });
        let preview_objects: Vec<Object> = if canvas.select.is_active() {
            canvas.select.preview_objects().to_vec()
        } else {
            Vec::new()
        };
        let drag_move = canvas
            .select
            .move_preview()
            .map(|(bounds, delta, originals)| (bounds, delta, originals.to_vec()));
        let preview_ids: HashSet<String> = preview_objects
            .iter()
            .map(|obj| obj.id().to_string())
            .collect();
        let text_session_page = canvas
            .text_session
            .as_ref()
            .map(|session| session.page_id.clone());
        let text_session_id = canvas
            .text_session
            .as_ref()
            .map(|session| session.object_id.clone());
        let draft_object = canvas.draw.draft_object().cloned();
        let overlay_objects = canvas.select.overlay_objects(&canvas.editor);
        let overlay_bounds = canvas.select.overlay_bounds(&canvas.editor);
        let marquee = canvas.select.marquee();

        let viewport_px = Rect::new(0.0, 0.0, width, height);
        let visible = canvas.layout.visible_pages(viewport_px, &canvas.viewport);
        for index in visible {
            let Some(page_box) = canvas.layout.page(index) else {
                continue;
            };
            let page_id = page_box.id.clone();
            let origin = page_box.origin;
            let page_size_pt = page_box.size_pt;
            let page_px = canvas.viewport.page_to_px(origin, Point::default());
            let page_w = page_size_pt.0 * zoom;
            let page_h = page_size_pt.1 * zoom;
            let page_rect = gtk4::graphene::Rect::new(
                page_px.x as f32,
                page_px.y as f32,
                page_w as f32,
                page_h as f32,
            );
            snapshot.append_color(
                &gdk::RGBA::new(0.0, 0.0, 0.0, 0.12),
                &gtk4::graphene::Rect::new(
                    (page_px.x + 2.0) as f32,
                    (page_px.y + 3.0) as f32,
                    page_w as f32,
                    page_h as f32,
                ),
            );

            let is_active_page = active_page_index == Some(index);
            let (render_result, request_info) = {
                let Some(page) = canvas.editor.project.document.pages.get(&page_id) else {
                    continue;
                };
                let background_data = if page.background.kind == "pdf" {
                    page.background.asset.as_ref().and_then(|sha| {
                        let source_page = page.background.source_page.max(0) as usize;
                        canvas
                            .pdf_sizes
                            .get(sha)
                            .and_then(|sizes| sizes.get(source_page))
                            .copied()
                            .map(|size| (sha.clone(), source_page, size))
                    })
                } else {
                    None
                };
                let background =
                    background_data
                        .as_ref()
                        .map(|(sha, source_page, size)| BackgroundLayer {
                            asset_sha: sha,
                            source_page: *source_page,
                            source_size_pt: *size,
                            render_annotations: true,
                        });
                let request_info = background.as_ref().map(|layer| {
                    let (target_w, target_h) = layer.target_size(render_zoom, dpr);
                    (layer.key(), target_w, target_h)
                });
                let revision = canvas.editor.page_revision(&page_id);
                let mut exclude: HashSet<String> = if is_active_page {
                    preview_ids.clone()
                } else {
                    HashSet::new()
                };
                if text_session_page.as_deref() == Some(&page_id) {
                    if let Some(object_id) = &text_session_id {
                        exclude.insert(object_id.clone());
                    }
                }
                let result = if exclude.is_empty() {
                    canvas
                        .cache
                        .page_surface(page, revision, render_zoom, dpr, background.as_ref())
                } else {
                    canvas.cache.page_surface_excluding(
                        page,
                        revision,
                        render_zoom,
                        dpr,
                        background.as_ref(),
                        &exclude,
                    )
                };
                (result, request_info)
            };

            match render_result {
                Ok(render) => {
                    let surface_scale = zoom / (render_zoom * dpr);
                    let settled_one_to_one = (surface_scale - 1.0 / dpr).abs() < 1e-3;
                    let active_gesture = !canvas.settled
                        || canvas.left_button_down
                        || canvas.middle_button_down
                        || canvas.pan_start.is_some()
                        || canvas.select.is_active()
                        || canvas.draw.is_active()
                        || canvas.text_session.is_some();
                    let snap = settled_one_to_one || active_gesture;
                    let texture = if let Some(texture) =
                        canvas.page_textures.get(&render.surface_id).cloned()
                    {
                        Some(texture)
                    } else {
                        match texture_from_cairo_surface(&render.surface) {
                            Ok(texture) => {
                                if canvas.page_textures.len() >= 24 {
                                    canvas.page_textures.clear();
                                }
                                canvas
                                    .page_textures
                                    .insert(render.surface_id, texture.clone());
                                Some(texture)
                            }
                            Err(error) => {
                                eprintln!("cannot upload page texture {index}: {error}");
                                None
                            }
                        }
                    };
                    if let Some(texture) = texture {
                        let filter = if surface_scale < 0.95 {
                            gtk4::gsk::ScalingFilter::Trilinear
                        } else {
                            gtk4::gsk::ScalingFilter::Linear
                        };
                        let translate_x = if snap { page_px.x.round() } else { page_px.x };
                        let translate_y = if snap { page_px.y.round() } else { page_px.y };
                        snapshot.append_scaled_texture(
                            &texture,
                            filter,
                            &gtk4::graphene::Rect::new(
                                translate_x as f32,
                                translate_y as f32,
                                page_w as f32,
                                page_h as f32,
                            ),
                        );
                    }
                    if render.pending_pdf {
                        if let Some((key, target_w, target_h)) = request_info {
                            if canvas.request_pdf_for(key, target_w, target_h) {
                                needs_poll = true;
                            }
                        }
                    }
                }
                Err(error) => eprintln!("cannot render page {index}: {error}"),
            }

            if canvas.grid.visible {
                append_cairo_in(snapshot, page_rect_to_rect(page_rect), viewport_px, |cr| {
                    skrivelio_render::paint_grid(
                        cr,
                        &canvas.viewport,
                        origin,
                        page_size_pt,
                        &canvas.grid,
                    );
                });
            }

            let border = gtk4::gsk::RoundedRect::from_rect(
                gtk4::graphene::Rect::new(
                    (page_px.x - 0.5) as f32,
                    (page_px.y - 0.5) as f32,
                    (page_w + 1.0) as f32,
                    (page_h + 1.0) as f32,
                ),
                0.0,
            );
            snapshot.append_border(
                &border,
                &[1.0, 1.0, 1.0, 1.0],
                &[gdk::RGBA::new(0.0, 0.0, 0.0, 0.22); 4],
            );
        }

        // Live previews, drafts, handles and marquee above the page rasters.
        if let (Some(index), Some(origin)) = (
            active_page_index,
            active_page_index.and_then(|index| canvas.layout.page_origin(index)),
        ) {
            let Some(page_box) = canvas.layout.page(index) else {
                return;
            };
            let page_px = canvas.viewport.page_to_px(origin, Point::default());
            let page_w = page_box.size_pt.0 * zoom;
            let page_h = page_box.size_pt.1 * zoom;

            if drag_move.is_some() {
                let scale = zoom * dpr;
                if let Some((start_bounds, delta, originals)) = &drag_move {
                    let bounds_pt = skrivelio_render::selection_surface_bounds(*start_bounds);
                    let needs_render = canvas.drag_surface.as_ref().is_none_or(|cache| {
                        cache.page_id != page_box.id
                            || (cache.scale - scale).abs() > 1e-9
                            || cache.bounds_pt != bounds_pt
                    });
                    if needs_render {
                        canvas.drag_surface = None;
                        let rendered = {
                            let (math, images) = canvas.cache.parts_mut();
                            skrivelio_render::render_objects_surface(
                                originals,
                                *start_bounds,
                                scale,
                                math,
                                images,
                            )
                        };
                        if let Ok(surface) = rendered {
                            if let Ok(texture) = texture_from_cairo_surface(&surface) {
                                canvas.drag_surface = Some(DragSurfaceCache {
                                    page_id: page_box.id.clone(),
                                    scale,
                                    bounds_pt,
                                    texture,
                                });
                            }
                        }
                    }
                    if let Some(cache) = &canvas.drag_surface {
                        let destination = Point::new(bounds_pt.x + delta.x, bounds_pt.y + delta.y);
                        let destination_px = canvas.viewport.page_to_px(origin, destination);
                        snapshot.append_scaled_texture(
                            &cache.texture,
                            gtk4::gsk::ScalingFilter::Linear,
                            &gtk4::graphene::Rect::new(
                                destination_px.x.round() as f32,
                                destination_px.y.round() as f32,
                                (bounds_pt.w * zoom) as f32,
                                (bounds_pt.h * zoom) as f32,
                            ),
                        );
                    } else {
                        if let Some(bounds) = object_bounds(&preview_objects) {
                            let overlay = page_local_to_screen(page_px, bounds, zoom, 24.0);
                            append_cairo_in(snapshot, overlay, viewport_px, |cr| {
                                let (math, images) = canvas.cache.parts_mut();
                                for obj in &preview_objects {
                                    let _ = skrivelio_render::paint_draft_object_with_filter(
                                        cr,
                                        &canvas.viewport,
                                        origin,
                                        obj,
                                        math,
                                        images,
                                        true,
                                    );
                                }
                            });
                        }
                    }
                }
            } else if !preview_objects.is_empty() {
                if let Some(bounds) = object_bounds(&preview_objects) {
                    let overlay = page_local_to_screen(page_px, bounds, zoom, 24.0);
                    append_cairo_in(snapshot, overlay, viewport_px, |cr| {
                        let (math, images) = canvas.cache.parts_mut();
                        for obj in &preview_objects {
                            let _ = skrivelio_render::paint_draft_object_with_filter(
                                cr,
                                &canvas.viewport,
                                origin,
                                obj,
                                math,
                                images,
                                true,
                            );
                        }
                    });
                }
            }
            if let Some(draft) = &draft_object {
                let overlay = page_local_to_screen(page_px, draft.bounds(), zoom, 24.0);
                append_cairo_in(snapshot, overlay, viewport_px, |cr| {
                    let (math, images) = canvas.cache.parts_mut();
                    let _ = skrivelio_render::paint_draft_object_with_filter(
                        cr,
                        &canvas.viewport,
                        origin,
                        draft,
                        math,
                        images,
                        true,
                    );
                });
            }
            if let Some(session) = &canvas.text_session {
                if session.page_id == page_box.id {
                    if let Some(layout) = session.layout() {
                        let rect = session.working.geometry.rect;
                        let rotation = session.working.geometry.rotation;
                        let bounds = skrivelio_core::geometry::rotated_bounds(&rect, rotation);
                        let overlay = page_local_to_screen(page_px, bounds, zoom, 24.0);
                        append_cairo_in(snapshot, overlay, viewport_px, |cr| {
                            let page_px = canvas.viewport.page_to_px(origin, Point::default());
                            let zoom = canvas.viewport.zoom.max(1e-6);
                            let _ = cr.save();
                            cr.translate(page_px.x, page_px.y);
                            cr.scale(zoom, zoom);
                            if rotation % 360.0 != 0.0 {
                                let center = rect.center();
                                cr.translate(center.x, center.y);
                                cr.rotate(rotation.to_radians());
                                cr.translate(-center.x, -center.y);
                            }
                            let clip_height = rect.h.max(layout.content_height_pt()) + 3.0;
                            cr.rectangle(rect.x, rect.y, rect.w, clip_height);
                            cr.clip();
                            cr.translate(rect.x, rect.y);
                            skrivelio_render::paint_textbox(cr, layout, zoom * canvas.dpr());
                            let _ = cr.restore();
                            skrivelio_render::paint_text_edit_overlay(
                                cr,
                                &canvas.viewport,
                                origin,
                                rect,
                                rotation,
                                layout,
                                session.cursor,
                                session.selection(),
                                canvas.caret_visible,
                            );
                        });
                    }
                }
            } else {
                let bounds = overlay_bounds.or_else(|| object_bounds(&overlay_objects));
                if let Some(bounds) = bounds {
                    let overlay = page_local_to_screen(page_px, bounds, zoom, 40.0);
                    append_cairo_in(snapshot, overlay, viewport_px, |cr| {
                        skrivelio_render::paint_selection_overlay(
                            cr,
                            &canvas.viewport,
                            origin,
                            &overlay_objects,
                            overlay_bounds,
                        );
                    });
                }
            }
            if let Some(marquee) = marquee {
                let screen = Rect::new(
                    page_px.x + marquee.x * zoom,
                    page_px.y + marquee.y * zoom,
                    marquee.w * zoom,
                    marquee.h * zoom,
                );
                if let Some(clipped) = intersect_rect(screen, viewport_px) {
                    let rect = gtk4::graphene::Rect::new(
                        clipped.x as f32,
                        clipped.y as f32,
                        clipped.w as f32,
                        clipped.h as f32,
                    );
                    snapshot.append_color(&gdk::RGBA::new(0.10, 0.45, 0.91, 0.12), &rect);
                    let outline = gtk4::gsk::RoundedRect::from_rect(rect, 0.0);
                    snapshot.append_border(
                        &outline,
                        &[1.0, 1.0, 1.0, 1.0],
                        &[gdk::RGBA::new(0.10, 0.45, 0.91, 0.9); 4],
                    );
                }
            }
            let _ = (page_w, page_h);
        }

        if canvas.ruler.visible {
            // The Cairo node is clipped to its bounds. Use the ruler's own painted extent (body,
            // protractor, labels, pill and handle) instead of only the straightedge line, or the
            // lower part of the body is cut off and the page shows through like a white bar.
            let bounds = canvas.ruler.screen_bounds(&canvas.viewport);
            append_cairo_in(snapshot, bounds, viewport_px, |cr| {
                skrivelio_render::paint_ruler(cr, &canvas.viewport, &canvas.ruler);
            });
        }
        if let Some(label) = canvas.measurement_label() {
            let hud = Rect::new(canvas.pointer.x - 8.0, canvas.pointer.y - 56.0, 240.0, 64.0);
            append_cairo_in(snapshot, hud, viewport_px, |cr| {
                skrivelio_render::paint_measurement_hud(cr, canvas.pointer, &label);
            });
        }
        let next_status = canvas.page_status_text(width, height);
        if canvas.chrome.page_status.text().as_str() != next_status {
            pending_page_status = Some(next_status);
        }
    }
    if fit_applied || pending_page_status.is_some() {
        let deferred_state = Rc::clone(state);
        glib::idle_add_local_once(move || {
            let mut canvas = deferred_state.borrow_mut();
            if let Some(text) = pending_page_status {
                canvas.chrome.page_status.set_text(&text);
            }
            if fit_applied {
                canvas.refresh_chrome();
            }
        });
    }
    if needs_poll {
        ensure_poll(state);
    }
}

fn page_rect_to_rect(rect: gtk4::graphene::Rect) -> Rect {
    Rect::new(
        f64::from(rect.x()),
        f64::from(rect.y()),
        f64::from(rect.width()),
        f64::from(rect.height()),
    )
}

/// Undo the last command and invalidate changed page caches.
pub fn undo(state: &Rc<RefCell<Canvas>>) {
    let mut canvas = state.borrow_mut();
    canvas.commit_active_text_session();
    match canvas.editor.undo() {
        Ok(true) => canvas.after_mutation(),
        Ok(false) => canvas.area.queue_draw(),
        Err(error) => eprintln!("undo failed: {error}"),
    }
}

/// Redo the last undone command and invalidate changed page caches.
pub fn redo(state: &Rc<RefCell<Canvas>>) {
    let mut canvas = state.borrow_mut();
    canvas.commit_active_text_session();
    match canvas.editor.redo() {
        Ok(true) => canvas.after_mutation(),
        Ok(false) => canvas.area.queue_draw(),
        Err(error) => eprintln!("redo failed: {error}"),
    }
}

/// Delete the selected objects.
pub fn delete_selection(state: &Rc<RefCell<Canvas>>) -> bool {
    let mut canvas = state.borrow_mut();
    canvas.commit_active_text_session();
    let Canvas { select, editor, .. } = &mut *canvas;
    match select.delete_selected(editor) {
        Ok(true) => {
            canvas.after_mutation();
            true
        }
        Ok(false) => false,
        Err(error) => {
            eprintln!("delete failed: {error}");
            false
        }
    }
}

/// Nudge the selected objects.
pub fn nudge_selection(state: &Rc<RefCell<Canvas>>, dx: f64, dy: f64) -> bool {
    let mut canvas = state.borrow_mut();
    match canvas.editor.selected_objects() {
        objects if objects.is_empty() => false,
        _ => {
            let Canvas { select, editor, .. } = &mut *canvas;
            let result = select.nudge(editor, dx, dy);
            match result {
                Ok(true) => {
                    canvas.after_mutation();
                    true
                }
                Ok(false) => false,
                Err(error) => {
                    eprintln!("nudge failed: {error}");
                    false
                }
            }
        }
    }
}

/// Bring the selection forward (or to the end).
pub fn reorder_selection(state: &Rc<RefCell<Canvas>>, direction: i32, to_end: bool) -> bool {
    let mut canvas = state.borrow_mut();
    canvas.commit_active_text_session();
    let Canvas { select, editor, .. } = &mut *canvas;
    let result = select.change_z_order(editor, direction, to_end);
    match result {
        Ok(true) => {
            canvas.after_mutation();
            true
        }
        Ok(false) => false,
        Err(error) => {
            eprintln!("reorder failed: {error}");
            false
        }
    }
}

/// Duplicate the selected objects.
pub fn duplicate_selection(state: &Rc<RefCell<Canvas>>) -> bool {
    let mut canvas = state.borrow_mut();
    canvas.commit_active_text_session();
    let Canvas { select, editor, .. } = &mut *canvas;
    match select.duplicate_selected(editor) {
        Ok(true) => {
            canvas.after_mutation();
            true
        }
        Ok(false) => false,
        Err(error) => {
            eprintln!("duplicate failed: {error}");
            false
        }
    }
}

/// Copy the selection to the GTK clipboard and the internal fallback buffer.
pub fn copy_selection(state: &Rc<RefCell<Canvas>>) {
    let mut canvas = state.borrow_mut();
    let payload = match canvas.editor.copy_selected() {
        Ok(Some(payload)) => payload,
        Ok(None) => return,
        Err(error) => {
            eprintln!("copy failed: {error}");
            return;
        }
    };
    let clipboard = canvas.area.clipboard();
    let text = String::from_utf8_lossy(&payload).into_owned();
    let text_provider = gdk::ContentProvider::for_value(&text.to_value());
    let bytes = glib::Bytes::from_owned(payload);
    let legacy_provider =
        gdk::ContentProvider::for_bytes(skrivelio_core::object_clipboard::MIME_TYPE, &bytes);
    let skrivelio_provider =
        gdk::ContentProvider::for_bytes("application/x-skrivelio-objects+json", &bytes);
    let provider =
        gdk::ContentProvider::new_union(&[text_provider, legacy_provider, skrivelio_provider]);
    if let Err(error) = clipboard.set_content(Some(&provider)) {
        eprintln!("clipboard copy failed: {error}");
    }
}

/// Cut the selection to the GTK clipboard and the internal fallback buffer.
pub fn cut_selection(state: &Rc<RefCell<Canvas>>) {
    let mut canvas = state.borrow_mut();
    let payload = match canvas.editor.cut_selected() {
        Ok(Some(payload)) => payload,
        Ok(None) => return,
        Err(error) => {
            eprintln!("cut failed: {error}");
            return;
        }
    };
    let clipboard = canvas.area.clipboard();
    let text = String::from_utf8_lossy(&payload).into_owned();
    let text_provider = gdk::ContentProvider::for_value(&text.to_value());
    let bytes = glib::Bytes::from_owned(payload);
    let legacy_provider =
        gdk::ContentProvider::for_bytes(skrivelio_core::object_clipboard::MIME_TYPE, &bytes);
    let skrivelio_provider =
        gdk::ContentProvider::for_bytes("application/x-skrivelio-objects+json", &bytes);
    let provider =
        gdk::ContentProvider::new_union(&[text_provider, legacy_provider, skrivelio_provider]);
    if let Err(error) = clipboard.set_content(Some(&provider)) {
        eprintln!("clipboard cut failed: {error}");
    }
    canvas.after_mutation();
}

/// Paste a Skrivelio object, clipboard image, or local internal fallback with correct priority.
///
/// Images win over text/objects whenever the system clipboard advertises raster data without our
/// object MIME. Stale internal objects are only reused while we still own the clipboard.
pub fn paste_clipboard(state: &Rc<RefCell<Canvas>>) {
    let clipboard = {
        let canvas = state.borrow();
        canvas.area.clipboard()
    };
    let formats = clipboard.formats();
    let has_objects = formats.contain_mime_type("application/x-skrivelio-objects+json")
        || formats.contain_mime_type(skrivelio_core::object_clipboard::MIME_TYPE);
    let has_image = formats.contains_type(gdk::Texture::static_type())
        || ["image/png", "image/jpeg", "image/bmp", "image/webp"]
            .iter()
            .any(|mime| formats.contain_mime_type(mime));
    let is_local = clipboard.is_local();

    if has_image && !has_objects {
        let image_state = Rc::clone(state);
        clipboard.read_texture_async(gio::Cancellable::NONE, move |result| match result {
            Ok(Some(texture)) => {
                let bytes = texture.save_to_png_bytes();
                if let Err(error) =
                    import_image_bytes_at_pointer(&image_state, bytes.as_ref(), "png")
                {
                    eprintln!("clipboard image import failed: {error}");
                }
            }
            Ok(None) => {}
            Err(error) => eprintln!("clipboard image read failed: {error}"),
        });
        return;
    }

    let callback_state = Rc::clone(state);
    clipboard.read_text_async(gio::Cancellable::NONE, move |result| {
        let mut canvas = callback_state.borrow_mut();
        let mut pasted = false;
        if let Ok(Some(text)) = result {
            match canvas.editor.paste_payload(text.as_bytes()) {
                Ok(true) => pasted = true,
                Ok(false) => {}
                Err(error) => eprintln!("clipboard text is not Skrivelio objects: {error}"),
            }
        }
        if !pasted && is_local && canvas.editor.has_internal_clipboard() {
            match canvas.editor.paste_internal() {
                Ok(true) => pasted = true,
                Ok(false) => {}
                Err(error) => eprintln!("internal paste failed: {error}"),
            }
        }
        if pasted {
            canvas.after_mutation();
        }
    });
}

/// Cancel an active gesture, or clear the selection.
pub fn escape(state: &Rc<RefCell<Canvas>>) -> bool {
    let mut canvas = state.borrow_mut();
    canvas.drag_surface = None;
    canvas.cache.clear_excluded_base();
    if canvas.ruler_armed || canvas.ruler_placement.is_some() {
        canvas.ruler_armed = false;
        canvas.ruler_placement = None;
        canvas.tool_pressed = false;
        canvas.refresh_chrome();
        canvas.area.queue_draw();
        return true;
    }
    if canvas.select.is_active() {
        let Canvas { select, editor, .. } = &mut *canvas;
        select.cancel(editor);
        canvas.area.queue_draw();
        return true;
    }
    if canvas.draw.is_active() {
        canvas.draw.cancel();
        canvas.draw_ruler_mode = DrawRulerMode::Free;
        canvas.area.queue_draw();
        return true;
    }
    if !canvas.editor.selection.is_empty() {
        canvas.editor.clear_selection();
        canvas.area.queue_draw();
        return true;
    }
    false
}

/// Update the stroke colour and apply it to a compatible selection.
pub fn set_stroke_color(state: &Rc<RefCell<Canvas>>, color: &str) {
    let mut canvas = state.borrow_mut();
    canvas.editor.draw_style.stroke = color.to_string();
    style_changed(&mut canvas, StyleChange::Stroke(color.to_string()));
}

/// Update the fill colour (`None` means no fill) and apply it to a selection.
pub fn set_fill_color(state: &Rc<RefCell<Canvas>>, color: Option<&str>) {
    let mut canvas = state.borrow_mut();
    canvas.editor.draw_style.fill = color.map(ToString::to_string);
    style_changed(
        &mut canvas,
        StyleChange::Fill(color.map(ToString::to_string)),
    );
}

/// Update the stroke width and apply it to a compatible selection.
pub fn set_stroke_width(state: &Rc<RefCell<Canvas>>, width: f64) {
    let mut canvas = state.borrow_mut();
    let width = width.clamp(MIN_STROKE_WIDTH_PT, MAX_STROKE_WIDTH_PT);
    canvas.editor.draw_style.width_pt = width;
    style_changed(&mut canvas, StyleChange::Width(width));
}

/// Update the dash style and apply it to a compatible selection.
pub fn set_dash(state: &Rc<RefCell<Canvas>>, dash: &str) {
    let mut canvas = state.borrow_mut();
    canvas.editor.draw_style.dash = dash.to_string();
    style_changed(&mut canvas, StyleChange::Dash(dash.to_string()));
}

fn style_changed(canvas: &mut Canvas, change: StyleChange) {
    match canvas.editor.apply_style_change(change) {
        Ok(true) => canvas.after_mutation(),
        Ok(false) => canvas.area.queue_draw(),
        Err(error) => eprintln!("style update failed: {error}"),
    }
}

/// Draw style snapshot (for window control initialisation).
#[must_use]
pub fn default_draw_style() -> DrawStyle {
    DrawStyle::default()
}

/// True while tool-button state is being synchronised (used to suppress re-entrant toggles).
#[must_use]
pub fn tools_syncing(state: &Rc<RefCell<Canvas>>) -> bool {
    state
        .try_borrow()
        .map_or(true, |canvas| canvas.syncing_tools)
}

/// True while a canvas-native text session is active.
#[must_use]
pub fn text_session_active(state: &Rc<RefCell<Canvas>>) -> bool {
    state.borrow().text_session.is_some()
}

/// Forward an IM key event to the canvas IM context.
pub fn filter_text_keypress(state: &Rc<RefCell<Canvas>>, event: &gdk::Event) -> bool {
    // Do not hold the RefCell borrow while the IM context runs: a successful commit emits
    // synchronously and re-enters `text_insert`.
    let context = state.borrow().im_context.clone();
    context.filter_keypress(event)
}

/// Clear any pending IME preedit state after direct text commands/navigation.
pub fn reset_text_im(state: &Rc<RefCell<Canvas>>) {
    let context = state.borrow().im_context.clone();
    context.reset();
}

/// Insert committed IME text into the active text session.
pub fn text_insert(state: &Rc<RefCell<Canvas>>, text: &str) {
    let changed = {
        let mut canvas = state.borrow_mut();
        if let Some(session) = canvas.text_session.as_mut() {
            session.insert_text(text);
            canvas.after_text_edit();
            true
        } else {
            false
        }
    };
    if changed {
        ensure_caret_blink(state);
    }
}

/// Plain text of the current rich-text selection.
#[must_use]
pub fn text_selected_plain(state: &Rc<RefCell<Canvas>>) -> Option<String> {
    state
        .borrow()
        .text_session
        .as_ref()
        .and_then(|session| session.copy_selection().map(|(_, plain)| plain))
}

/// TeX source of an inline math run in the active text session.
#[must_use]
pub fn text_math_tex(state: &Rc<RefCell<Canvas>>, block: usize, run: usize) -> Option<String> {
    let canvas = state.borrow();
    let session = canvas.text_session.as_ref()?;
    match session.working.content.blocks.get(block)?.runs.get(run)? {
        Run::Math(math) => Some(math.tex.clone()),
        Run::Text(_) => None,
    }
}

/// Apply the math popup result to the active text session.
pub fn apply_text_math(state: &Rc<RefCell<Canvas>>, mode: &MathEditMode, tex: &str) {
    let applied = {
        let mut canvas = state.borrow_mut();
        let Some(session) = canvas.text_session.as_mut() else {
            return;
        };
        let result = match mode {
            MathEditMode::Insert => session.insert_math(tex, false),
            MathEditMode::Replace { block, run } => session.replace_math(*block, *run, tex, false),
        };
        if result {
            canvas.after_text_edit();
        }
        result
    };
    if applied {
        ensure_caret_blink(state);
    }
}

/// Commit a fully configured equation block through the undo stack.
pub fn commit_equation(state: &Rc<RefCell<Canvas>>, draft: EquationEditorState) {
    let page_id = draft.page_id.clone();
    let object_id = draft.block.id.clone();
    let Some(command) = draft.into_command() else {
        return;
    };
    let mut canvas = state.borrow_mut();
    match canvas.editor.execute_command(command, None) {
        Ok(true) => {
            canvas.after_mutation();
            canvas.editor.set_selection(&page_id, vec![object_id]);
            canvas.refresh_chrome();
            canvas.area.queue_draw();
        }
        Ok(false) => {}
        Err(error) => eprintln!("equation commit failed: {error}"),
    }
}

fn ensure_caret_blink(state: &Rc<RefCell<Canvas>>) {
    let start = {
        let mut canvas = state.borrow_mut();
        if canvas.caret_blink_running || canvas.text_session.is_none() {
            false
        } else {
            canvas.caret_blink_running = true;
            canvas.caret_visible = true;
            true
        }
    };
    if !start {
        return;
    }
    let clone = Rc::clone(state);
    glib::timeout_add_local(Duration::from_millis(530), move || {
        let mut canvas = clone.borrow_mut();
        if canvas.text_session.is_none() {
            canvas.caret_blink_running = false;
            canvas.caret_visible = true;
            return glib::ControlFlow::Break;
        }
        canvas.caret_visible = !canvas.caret_visible;
        canvas.area.queue_draw();
        glib::ControlFlow::Continue
    });
}

fn copy_text(state: &Rc<RefCell<Canvas>>, cut: bool) -> bool {
    let mut canvas = state.borrow_mut();
    let Some(session) = canvas.text_session.as_mut() else {
        return false;
    };
    let copied = if cut {
        session.cut_selection()
    } else {
        session.copy_selection()
    };
    let Some((payload, plain)) = copied else {
        return false;
    };
    canvas.set_text_clipboard(&payload, &plain);
    canvas.last_text_clipboard = Some((payload, plain));
    if cut {
        canvas.after_text_edit();
    }
    true
}

fn paste_text(state: &Rc<RefCell<Canvas>>) {
    let clipboard = {
        let canvas = state.borrow();
        canvas.area.clipboard()
    };
    let callback_state = Rc::clone(state);
    clipboard.read_text_async(gio::Cancellable::NONE, move |result| {
        let pasted = {
            let mut canvas = callback_state.borrow_mut();
            let stored = canvas.last_text_clipboard.clone();
            let Some(session) = canvas.text_session.as_mut() else {
                return;
            };
            let pasted = match result {
                Ok(Some(text)) => {
                    let text = text.to_string();
                    if let Some((payload, plain)) = &stored {
                        if plain == &text {
                            session.paste_canonical(payload)
                        } else if text_clipboard::decode_content(text.as_bytes()).is_ok() {
                            session.paste_canonical(text.as_bytes())
                        } else {
                            session.paste_plain_text(&text)
                        }
                    } else if text_clipboard::decode_content(text.as_bytes()).is_ok() {
                        session.paste_canonical(text.as_bytes())
                    } else {
                        session.paste_plain_text(&text)
                    }
                }
                _ => stored
                    .as_ref()
                    .is_some_and(|(payload, _)| session.paste_canonical(payload)),
            };
            if pasted {
                canvas.after_text_edit();
            }
            pasted
        };
        if pasted {
            ensure_caret_blink(&callback_state);
        }
    });
}

/// Handle a key press while a text session is active. Returns true when consumed.
pub fn text_key(state: &Rc<RefCell<Canvas>>, key: gdk::Key, modifiers: gdk::ModifierType) -> bool {
    let control = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
    let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
    let alt = modifiers.contains(gdk::ModifierType::ALT_MASK);
    let mut action = 0_u8;
    let handled = {
        let mut canvas = state.borrow_mut();
        let Some(session) = canvas.text_session.as_mut() else {
            return false;
        };
        let mut refresh = false;
        let handled = match key {
            gdk::Key::Escape => {
                action = 1;
                true
            }
            gdk::Key::z | gdk::Key::Z if control && !shift => {
                if session.undo() {
                    refresh = true;
                }
                true
            }
            gdk::Key::z | gdk::Key::Z if control && shift => {
                if session.redo() {
                    refresh = true;
                }
                true
            }
            gdk::Key::y | gdk::Key::Y if control => {
                if session.redo() {
                    refresh = true;
                }
                true
            }
            gdk::Key::ISO_Left_Tab => true,
            gdk::Key::Tab | gdk::Key::KP_Tab if !control && !alt => {
                if !shift {
                    session.insert_text("    ");
                    refresh = true;
                }
                true
            }
            gdk::Key::Return | gdk::Key::KP_Enter if control => {
                action = 2;
                true
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                session.insert_newline();
                refresh = true;
                true
            }
            gdk::Key::BackSpace => {
                session.backspace();
                refresh = true;
                true
            }
            gdk::Key::Delete => {
                session.delete();
                refresh = true;
                true
            }
            gdk::Key::Left if control => {
                session.move_word_left(shift);
                refresh = true;
                true
            }
            gdk::Key::Right if control => {
                session.move_word_right(shift);
                refresh = true;
                true
            }
            gdk::Key::Left => {
                session.move_left(shift);
                refresh = true;
                true
            }
            gdk::Key::Right => {
                session.move_right(shift);
                refresh = true;
                true
            }
            gdk::Key::Up => {
                session.move_up(shift);
                refresh = true;
                true
            }
            gdk::Key::Down => {
                session.move_down(shift);
                refresh = true;
                true
            }
            gdk::Key::Home => {
                session.move_home(shift);
                refresh = true;
                true
            }
            gdk::Key::End => {
                session.move_end(shift);
                refresh = true;
                true
            }
            gdk::Key::a | gdk::Key::A if control => {
                session.select_all();
                refresh = true;
                true
            }
            gdk::Key::c | gdk::Key::C if control => {
                action = 3;
                true
            }
            gdk::Key::x | gdk::Key::X if control => {
                action = 4;
                true
            }
            gdk::Key::v | gdk::Key::V if control => {
                action = 5;
                true
            }
            gdk::Key::b | gdk::Key::B if control => {
                session.toggle_bold();
                refresh = true;
                true
            }
            gdk::Key::i | gdk::Key::I if control => {
                session.toggle_italic();
                refresh = true;
                true
            }
            gdk::Key::u | gdk::Key::U if control => {
                session.toggle_underline();
                refresh = true;
                true
            }
            gdk::Key::m | gdk::Key::M if control => {
                action = 6;
                true
            }
            _ => false,
        };
        if refresh {
            canvas.after_text_edit();
        }
        handled
    };
    if !handled {
        return false;
    }
    match action {
        1 => {
            state.borrow_mut().cancel_text_session_inner();
        }
        2 => {
            state.borrow_mut().commit_text_session_inner();
        }
        3 => {
            copy_text(state, false);
        }
        4 => {
            copy_text(state, true);
        }
        5 => {
            paste_text(state);
        }
        6 => {
            let canvas = state.borrow();
            let window = canvas.window.clone();
            drop(canvas);
            math_popup::open(&window, state, MathEditMode::Insert);
        }
        _ => {}
    }
    if text_session_active(state) {
        ensure_caret_blink(state);
    }
    true
}

// -- formatting wrappers used by the rich-text toolbar -------------------------------

/// Toggle bold in the active text session.
pub fn text_toggle_bold(state: &Rc<RefCell<Canvas>>) {
    text_apply(state, |session| session.toggle_bold());
}

/// Toggle italic in the active text session.
pub fn text_toggle_italic(state: &Rc<RefCell<Canvas>>) {
    text_apply(state, |session| session.toggle_italic());
}

/// Toggle underline in the active text session.
pub fn text_toggle_underline(state: &Rc<RefCell<Canvas>>) {
    text_apply(state, |session| session.toggle_underline());
}

/// Set baseline (`normal`, `sub`, `sup`).
pub fn text_set_baseline(state: &Rc<RefCell<Canvas>>, baseline: &str) {
    text_apply(state, |session| session.set_baseline(baseline));
}

/// Set the active font family.
pub fn text_set_font_family(state: &Rc<RefCell<Canvas>>, family: &str) {
    text_apply(state, |session| session.set_font_family(family));
}

/// Set the active font size.
pub fn text_set_font_size(state: &Rc<RefCell<Canvas>>, size_pt: f64) {
    text_apply(state, |session| session.set_font_size(size_pt));
}

/// Set the active text colour.
pub fn text_set_color(state: &Rc<RefCell<Canvas>>, color: &str) {
    text_apply(state, |session| session.set_text_color(color));
}

/// Set paragraph alignment.
pub fn text_set_align(state: &Rc<RefCell<Canvas>>, align: &str) {
    text_apply(state, |session| session.set_block_align(align));
}

fn text_apply(state: &Rc<RefCell<Canvas>>, apply: impl FnOnce(&mut TextEditSession)) {
    let applied = {
        let mut canvas = state.borrow_mut();
        let Some(session) = canvas.text_session.as_mut() else {
            return;
        };
        apply(session);
        canvas.after_text_edit();
        true
    };
    if applied {
        ensure_caret_blink(state);
    }
}

/// Open the inline math popup for the active text selection.
///
/// With no active text session, this first creates an auto-sizing text box at the last canvas
/// pointer position and enters editing, so the equation becomes a `Run::Math` inside a regular text
/// field (never a standalone `EquationBlock`).
pub fn text_open_math(state: &Rc<RefCell<Canvas>>) {
    {
        let mut canvas = state.borrow_mut();
        if canvas.text_session.is_none() && !canvas.create_text_box_at_pointer() {
            return;
        }
    }
    ensure_caret_blink(state);
    let window = state.borrow().window.clone();
    math_popup::open(&window, state, MathEditMode::Insert);
}

/// Open the inline math popup for an existing atom.
pub fn text_open_math_replace(state: &Rc<RefCell<Canvas>>, block: usize, run: usize) {
    let canvas = state.borrow();
    let window = canvas.window.clone();
    drop(canvas);
    math_popup::open(&window, state, MathEditMode::Replace { block, run });
}

#[cfg(test)]
mod tests {
    use super::*;
    use skrivelio_core::text_model::TextBoxContent;
    use skrivelio_render::text_layout::{paint_text_edit_overlay, Caret};

    fn approx(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-6,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn stroke_width_slider_is_non_linear_with_1_5_pt_in_the_middle() {
        approx(stroke_width_from_slider(0.0), MIN_STROKE_WIDTH_PT);
        approx(
            stroke_width_from_slider(0.5),
            STROKE_WIDTH_SLIDER_MIDPOINT_PT,
        );
        approx(stroke_width_from_slider(1.0), MAX_STROKE_WIDTH_PT);
        assert!(
            stroke_width_from_slider(0.25) < 1.0,
            "the lower half must stay focused on small widths"
        );

        for width in [0.1, 0.25, 0.75, 1.5, 2.4, 5.0, 10.0] {
            approx(
                stroke_width_from_slider(stroke_width_to_slider(width)),
                width,
            );
        }

        approx(stroke_width_from_slider(-1.0), MIN_STROKE_WIDTH_PT);
        approx(stroke_width_from_slider(2.0), MAX_STROKE_WIDTH_PT);
    }

    #[test]
    fn autosave_snapshot_overlays_dirty_text_session_without_mutating_live_document() {
        let mut project = Project::new((210.0, 297.0));
        let page_id = project.document.page_order[0].clone();
        let object = TextBoxObject::new(
            "text",
            Rect::new(20.0, 20.0, 120.0, 40.0),
            TextBoxContent::default().with_text("original"),
        );
        project
            .document
            .pages
            .get_mut(&page_id)
            .unwrap()
            .objects
            .push(Object::TextBox(object.clone()));

        let mut session = TextEditSession::from_object(page_id.clone(), 0, object);
        session.dirty = true;
        session.insert_text("!");

        let snapshot = autosave_snapshot(&project, Some(&session), false)
            .expect("a dirty text session must trigger autosave");
        let saved = match &snapshot.document.pages[&page_id].objects[0] {
            Object::TextBox(text) => text.content.plain_text(),
            _ => panic!("expected text box"),
        };
        assert!(saved.contains('!'), "autosave must include typed text");
        assert_ne!(saved, "original");

        let live = match &project.document.pages[&page_id].objects[0] {
            Object::TextBox(text) => text.content.plain_text(),
            _ => panic!("expected text box"),
        };
        assert_eq!(live, "original", "the live document must stay untouched");
        assert!(autosave_snapshot(&project, Some(&session), false).is_some());
    }

    #[test]
    fn rotated_text_session_local_mapping_round_trips_with_overlay() {
        let rect = Rect::new(80.0, 100.0, 180.0, 60.0);
        let rotation = 30.0;
        let page_origin = Point::new(10.0, 20.0);
        let viewport = ViewportTransform::new(1.5, Point::new(23.0, -7.0), 1.0);
        let local = Point::new(37.5, 18.25);

        let page_point = rotate_point(
            Point::new(rect.x + local.x, rect.y + local.y),
            rect.center(),
            rotation,
        );
        let view = viewport.page_to_px(page_origin, page_point);
        let doc = viewport.px_to_doc(view);
        let mapped = text_session_local_point(doc, page_origin, rect, rotation);
        approx(mapped.x, local.x);
        approx(mapped.y, local.y);

        let content = TextBoxContent::default().with_text("Rotated caret");
        let laid_out =
            skrivelio_render::layout_textbox(&content, rect.w - 8.0, &mut MathClient::new())
                .unwrap();
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 400, 300).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.paint().unwrap();
        paint_text_edit_overlay(
            &cr,
            &viewport,
            page_origin,
            rect,
            rotation,
            &laid_out,
            Caret {
                block: 0,
                run: 0,
                offset: 0,
            },
            None,
            true,
        );
        drop(cr);
        surface.flush();
        let data = surface.data().unwrap();
        let painted = data
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| !(pixel[0] > 245 && pixel[1] > 245 && pixel[2] > 245))
            .count();
        assert!(
            painted > 10,
            "rotated edit overlay should paint an outline/caret, got {painted} pixels"
        );
    }

    #[test]
    fn draw_ruler_mode_prefers_protractor_start_then_edge_lock() {
        let ruler = skrivelio_render::RulerState {
            visible: true,
            origin_pt: Point::new(100.0, 100.0),
            ..skrivelio_render::RulerState::default()
        };
        let center = ruler.protractor_center();
        // Deep inside the half-disc, away from the ever-priority edge band.
        let protractor_start = Point::new(center.x, center.y + 40.0);
        assert_eq!(
            ruler_draw_mode(&ruler, ToolKind::Line, protractor_start, 1.0),
            DrawRulerMode::FromOrigin
        );
        let near_edge = Point::new(
            ruler.origin_pt.x + skrivelio_render::cm_to_pt(13.5),
            ruler.origin_pt.y + 10.0,
        );
        assert_eq!(
            ruler_draw_mode(&ruler, ToolKind::Line, near_edge, 1.0),
            DrawRulerMode::EdgeLocked
        );
        assert_eq!(
            ruler_draw_mode(&ruler, ToolKind::Arrow, near_edge, 1.0),
            DrawRulerMode::EdgeLocked
        );
        assert_eq!(
            ruler_draw_mode(&ruler, ToolKind::Pen, near_edge, 1.0),
            DrawRulerMode::EdgeLocked
        );
        assert_eq!(
            ruler_draw_mode(&ruler, ToolKind::Rect, near_edge, 1.0),
            DrawRulerMode::Free
        );
        let far = Point::new(ruler.origin_pt.x, ruler.origin_pt.y + 200.0);
        assert_eq!(
            ruler_draw_mode(&ruler, ToolKind::Line, far, 1.0),
            DrawRulerMode::Free
        );
        // A point inside both the protractor and the enlarged edge band must stay edge-locked.
        let overlap = Point::new(
            ruler.origin_pt.x + skrivelio_render::cm_to_pt(9.0),
            ruler.origin_pt.y + 29.0,
        );
        assert_eq!(
            ruler_draw_mode(&ruler, ToolKind::Line, overlap, 1.0),
            DrawRulerMode::EdgeLocked
        );
    }

    #[test]
    fn from_origin_starts_at_the_centre_zero_mark() {
        let ruler = skrivelio_render::RulerState {
            visible: true,
            origin_pt: Point::new(100.0, 100.0),
            ..skrivelio_render::RulerState::default()
        };
        let zero = ruler.zero_pt();
        assert!((zero.x - (100.0 + ruler.length_pt() / 2.0)).abs() < 1e-9);
        assert!((zero.y - 100.0).abs() < 1e-9);
    }

    #[test]
    fn edge_locked_gestures_ignore_shift_angle_constraints() {
        let modifiers = Modifiers {
            shift: true,
            alt: false,
            ctrl: false,
        };
        assert!(!draw_controller_modifiers(DrawRulerMode::EdgeLocked, modifiers).shift);
        assert!(draw_controller_modifiers(DrawRulerMode::FromOrigin, modifiers).shift);
    }

    #[test]
    fn texture_upload_works_for_shared_cached_surface() {
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 32, 24).unwrap();
        let _shared_clone = surface.clone();
        let texture = texture_from_cairo_surface(&surface).expect("shared surface must upload");
        assert_eq!(texture.width(), 32);
        assert_eq!(texture.height(), 24);
    }
}
