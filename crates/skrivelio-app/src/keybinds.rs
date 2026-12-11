//! Pure-Rust key binding model and JSON persistence (no GTK dependency).
//!
//! The application owns a [`KeybindMap`] behind `Rc<RefCell<_>>` so the keybind editor can change
//! shortcuts immediately without restarting. Persistence deliberately stores only explicit
//! overrides: actions missing from the file keep their defaults, which lets future releases add
//! new actions without invalidating old configuration files.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::env;
use std::path::{Path, PathBuf};

/// Grouping used by the keybind editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Category {
    /// Canvas tools.
    Tools,
    /// File and project actions.
    File,
    /// Editing and clipboard actions.
    Edit,
    /// View and panel actions.
    View,
}

impl Category {
    /// Human-readable category name.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Category::Tools => "Tools",
            Category::File => "File",
            Category::Edit => "Edit",
            Category::View => "View",
        }
    }

    /// Categories in display order.
    #[must_use]
    pub fn all() -> [Category; 4] {
        [
            Category::Tools,
            Category::File,
            Category::Edit,
            Category::View,
        ]
    }
}

/// Every action whose shortcut can be customised.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ActionId {
    /// Select tool.
    ToolSelect,
    /// Box-select / smart marquee tool.
    ToolBoxSelect,
    /// Text tool.
    ToolText,
    /// Inline math tool.
    ToolMath,
    /// Freehand pen tool.
    ToolPen,
    /// Straight line tool.
    ToolLine,
    /// Arrow tool.
    ToolArrow,
    /// Rectangle tool.
    ToolRect,
    /// Ellipse tool.
    ToolEllipse,
    /// Equation table tool.
    ToolEqTable,
    /// Show/hide the precision set square.
    ToggleRuler,
    /// One-shot placement of the precision set square by drawing between its end knobs.
    RulerDraw,
    /// New document.
    FileNew,
    /// Open document.
    FileOpen,
    /// Save document.
    FileSave,
    /// Save document as.
    FileSaveAs,
    /// Export PDF.
    FileExportPdf,
    /// Insert image.
    InsertImage,
    /// Quit the application.
    AppQuit,
    /// Undo.
    Undo,
    /// Redo.
    Redo,
    /// Copy.
    Copy,
    /// Cut.
    Cut,
    /// Paste.
    Paste,
    /// Duplicate selection.
    Duplicate,
    /// Delete selection.
    Delete,
    /// Bring selection forward in z-order.
    BringForward,
    /// Send selection backward in z-order.
    SendBackward,
    /// Send selection to the back of the page z-order.
    SendToBack,
    /// Bring selection to the front of the page z-order.
    BringToFront,
    /// Lock or unlock the selection against accidental editing.
    ToggleLock,
    /// Insert inline math while editing text.
    InsertInlineMath,
    /// Toggle the graph-paper grid overlay.
    ToggleGrid,
    /// Zoom in.
    ZoomIn,
    /// Zoom out.
    ZoomOut,
    /// Reset zoom to 100%.
    ZoomReset,
    /// Toggle the page sidebar.
    TogglePages,
    /// Toggle the properties panel.
    ToggleProperties,
}

impl ActionId {
    /// Stable identifier used in `keybinds.json`.
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            ActionId::ToolSelect => "tool.select",
            ActionId::ToolBoxSelect => "tool.box_select",
            ActionId::ToolText => "tool.text",
            ActionId::ToolMath => "tool.math",
            ActionId::ToolPen => "tool.pen",
            ActionId::ToolLine => "tool.line",
            ActionId::ToolArrow => "tool.arrow",
            ActionId::ToolRect => "tool.rect",
            ActionId::ToolEllipse => "tool.ellipse",
            ActionId::ToolEqTable => "tool.equation_table",
            ActionId::ToggleRuler => "tool.ruler",
            ActionId::RulerDraw => "tool.ruler_draw",
            ActionId::FileNew => "file.new",
            ActionId::FileOpen => "file.open",
            ActionId::FileSave => "file.save",
            ActionId::FileSaveAs => "file.save_as",
            ActionId::FileExportPdf => "file.export_pdf",
            ActionId::InsertImage => "file.insert_image",
            ActionId::AppQuit => "app.quit",
            ActionId::Undo => "edit.undo",
            ActionId::Redo => "edit.redo",
            ActionId::Copy => "edit.copy",
            ActionId::Cut => "edit.cut",
            ActionId::Paste => "edit.paste",
            ActionId::Duplicate => "edit.duplicate",
            ActionId::Delete => "edit.delete",
            ActionId::BringForward => "edit.bring_forward",
            ActionId::SendBackward => "edit.send_backward",
            ActionId::SendToBack => "edit.send_to_back",
            ActionId::BringToFront => "edit.bring_to_front",
            ActionId::ToggleLock => "edit.toggle_lock",
            ActionId::InsertInlineMath => "edit.insert_inline_math",
            ActionId::ToggleGrid => "view.toggle_grid",
            ActionId::ZoomIn => "view.zoom_in",
            ActionId::ZoomOut => "view.zoom_out",
            ActionId::ZoomReset => "view.zoom_reset",
            ActionId::TogglePages => "view.toggle_pages",
            ActionId::ToggleProperties => "view.toggle_properties",
        }
    }

    /// Parse a stable identifier from `keybinds.json`.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        ActionId::all()
            .iter()
            .copied()
            .find(|action| action.id() == id)
    }

    /// Category containing this action.
    #[must_use]
    pub fn category(self) -> Category {
        match self {
            ActionId::ToolSelect
            | ActionId::ToolBoxSelect
            | ActionId::ToolText
            | ActionId::ToolMath
            | ActionId::ToolPen
            | ActionId::ToolLine
            | ActionId::ToolArrow
            | ActionId::ToolRect
            | ActionId::ToolEllipse
            | ActionId::ToolEqTable
            | ActionId::ToggleRuler
            | ActionId::RulerDraw => Category::Tools,
            ActionId::FileNew
            | ActionId::FileOpen
            | ActionId::FileSave
            | ActionId::FileSaveAs
            | ActionId::FileExportPdf
            | ActionId::InsertImage
            | ActionId::AppQuit => Category::File,
            ActionId::Undo
            | ActionId::Redo
            | ActionId::Copy
            | ActionId::Cut
            | ActionId::Paste
            | ActionId::Duplicate
            | ActionId::Delete
            | ActionId::BringForward
            | ActionId::SendBackward
            | ActionId::SendToBack
            | ActionId::BringToFront
            | ActionId::ToggleLock
            | ActionId::InsertInlineMath => Category::Edit,
            ActionId::ToggleGrid
            | ActionId::ZoomIn
            | ActionId::ZoomOut
            | ActionId::ZoomReset
            | ActionId::TogglePages
            | ActionId::ToggleProperties => Category::View,
        }
    }

    /// Human-readable action name used by the keybind editor.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            ActionId::ToolSelect => "Select",
            ActionId::ToolBoxSelect => "Box Select",
            ActionId::ToolText => "Text",
            ActionId::ToolMath => "Math",
            ActionId::ToolPen => "Pen",
            ActionId::ToolLine => "Line",
            ActionId::ToolArrow => "Arrow",
            ActionId::ToolRect => "Rectangle",
            ActionId::ToolEllipse => "Ellipse",
            ActionId::ToolEqTable => "Equation Table",
            ActionId::ToggleRuler => "Toggle Set Square",
            ActionId::RulerDraw => "Draw Set Square Once",
            ActionId::FileNew => "New Document",
            ActionId::FileOpen => "Open Document",
            ActionId::FileSave => "Save",
            ActionId::FileSaveAs => "Save As",
            ActionId::FileExportPdf => "Export PDF",
            ActionId::InsertImage => "Insert Image",
            ActionId::AppQuit => "Quit",
            ActionId::Undo => "Undo",
            ActionId::Redo => "Redo",
            ActionId::Copy => "Copy",
            ActionId::Cut => "Cut",
            ActionId::Paste => "Paste",
            ActionId::Duplicate => "Duplicate",
            ActionId::Delete => "Delete",
            ActionId::BringForward => "Bring Forward",
            ActionId::SendBackward => "Send Backward",
            ActionId::SendToBack => "Send to Back",
            ActionId::BringToFront => "Bring to Front",
            ActionId::ToggleLock => "Lock / Unlock Selection",
            ActionId::InsertInlineMath => "Insert Inline Math",
            ActionId::ToggleGrid => "Toggle Grid",
            ActionId::ZoomIn => "Zoom In",
            ActionId::ZoomOut => "Zoom Out",
            ActionId::ZoomReset => "Reset Zoom",
            ActionId::TogglePages => "Toggle Pages",
            ActionId::ToggleProperties => "Toggle Properties",
        }
    }

    /// The factory default binding for this action.
    #[must_use]
    pub fn default_binding(self) -> KeyBinding {
        match self {
            ActionId::ToolSelect => KeyBinding::new("V", false, false, false),
            ActionId::ToolBoxSelect => KeyBinding::new("B", false, false, false),
            ActionId::ToolText => KeyBinding::new("T", false, false, false),
            ActionId::ToolMath => KeyBinding::new("M", false, false, false),
            ActionId::ToolPen => KeyBinding::new("P", false, false, false),
            ActionId::ToolLine => KeyBinding::new("L", false, false, false),
            ActionId::ToolArrow => KeyBinding::new("A", false, false, false),
            ActionId::ToolRect => KeyBinding::new("R", false, false, false),
            ActionId::ToolEllipse => KeyBinding::new("E", false, false, false),
            ActionId::ToolEqTable => KeyBinding::new("Q", false, false, false),
            ActionId::ToggleRuler => KeyBinding::new("G", false, false, false),
            ActionId::RulerDraw => KeyBinding::new("G", true, false, false),
            ActionId::FileNew => KeyBinding::new("N", true, false, false),
            ActionId::FileOpen => KeyBinding::new("O", true, false, false),
            ActionId::FileSave => KeyBinding::new("S", true, false, false),
            ActionId::FileSaveAs => KeyBinding::new("S", true, true, false),
            ActionId::FileExportPdf => KeyBinding::new("E", true, false, false),
            ActionId::InsertImage => KeyBinding::new("I", true, true, false),
            ActionId::AppQuit => KeyBinding::new("Q", true, false, false),
            ActionId::Undo => KeyBinding::new("Z", true, false, false),
            ActionId::Redo => KeyBinding::new("Z", true, true, false),
            ActionId::Copy => KeyBinding::new("C", true, false, false),
            ActionId::Cut => KeyBinding::new("X", true, false, false),
            ActionId::Paste => KeyBinding::new("V", true, false, false),
            ActionId::Duplicate => KeyBinding::new("D", true, false, false),
            ActionId::Delete => KeyBinding::new("Delete", false, false, false),
            ActionId::BringForward => KeyBinding::new("]", true, false, false),
            ActionId::SendBackward => KeyBinding::new("[", true, false, false),
            ActionId::SendToBack => KeyBinding::new("[", true, true, false),
            ActionId::BringToFront => KeyBinding::new("]", true, true, false),
            ActionId::ToggleLock => KeyBinding::new("L", true, true, false),
            ActionId::InsertInlineMath => KeyBinding::new("M", true, false, false),
            ActionId::ToggleGrid => KeyBinding::new("G", false, true, false),
            ActionId::ZoomIn => KeyBinding::new("=", true, false, false),
            ActionId::ZoomOut => KeyBinding::new("-", true, false, false),
            ActionId::ZoomReset => KeyBinding::new("0", true, false, false),
            ActionId::TogglePages => KeyBinding::new("F9", false, false, false),
            ActionId::ToggleProperties => KeyBinding::new("F10", false, false, false),
        }
    }

    /// All actions in declaration/display order.
    #[must_use]
    pub fn all() -> &'static [ActionId] {
        &[
            ActionId::ToolSelect,
            ActionId::ToolBoxSelect,
            ActionId::ToolText,
            ActionId::ToolMath,
            ActionId::ToolPen,
            ActionId::ToolLine,
            ActionId::ToolArrow,
            ActionId::ToolRect,
            ActionId::ToolEllipse,
            ActionId::ToolEqTable,
            ActionId::ToggleRuler,
            ActionId::RulerDraw,
            ActionId::FileNew,
            ActionId::FileOpen,
            ActionId::FileSave,
            ActionId::FileSaveAs,
            ActionId::FileExportPdf,
            ActionId::InsertImage,
            ActionId::AppQuit,
            ActionId::Undo,
            ActionId::Redo,
            ActionId::Copy,
            ActionId::Cut,
            ActionId::Paste,
            ActionId::Duplicate,
            ActionId::Delete,
            ActionId::BringForward,
            ActionId::SendBackward,
            ActionId::SendToBack,
            ActionId::BringToFront,
            ActionId::ToggleLock,
            ActionId::InsertInlineMath,
            ActionId::ToggleGrid,
            ActionId::ZoomIn,
            ActionId::ZoomOut,
            ActionId::ZoomReset,
            ActionId::TogglePages,
            ActionId::ToggleProperties,
        ]
    }
}

/// One keyboard shortcut.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyBinding {
    /// Canonical key name (letters are upper-case, symbols use their printed form).
    pub key: String,
    /// Control modifier.
    #[serde(default)]
    pub ctrl: bool,
    /// Shift modifier.
    #[serde(default)]
    pub shift: bool,
    /// Alt modifier.
    #[serde(default)]
    pub alt: bool,
}

impl KeyBinding {
    /// Build a binding, normalising letter and symbolic key names.
    #[must_use]
    pub fn new(key: impl Into<String>, ctrl: bool, shift: bool, alt: bool) -> Self {
        Self {
            key: normalize_key(&key.into()),
            ctrl,
            shift,
            alt,
        }
    }

    /// True when this binding requires at least one command modifier.
    #[must_use]
    pub fn is_modifier_shortcut(&self) -> bool {
        self.ctrl || self.alt
    }

    /// Human-readable label such as `Ctrl+Shift+S` or `B`.
    #[must_use]
    pub fn display_label(&self) -> String {
        if self.key.is_empty() {
            return "Unassigned".to_string();
        }
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.alt {
            parts.push("Alt");
        }
        parts.push(self.key.as_str());
        parts.join("+")
    }

    /// Whether a raw key/modifier snapshot matches this binding.
    #[must_use]
    pub fn matches(&self, key_name: &str, ctrl: bool, shift: bool, alt: bool) -> bool {
        self.ctrl == ctrl
            && self.shift == shift
            && self.alt == alt
            && self.key == normalize_key(key_name)
    }
}

/// Canonicalise GTK key names and user-visible key labels.
#[must_use]
pub fn normalize_key(key: &str) -> String {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    let canonical = match lower.as_str() {
        "equal" | "plus" | "kp_add" => "=",
        "minus" | "underscore" | "kp_subtract" => "-",
        "bracketleft" | "braceleft" => "[",
        "bracketright" | "braceright" => "]",
        "space" => "Space",
        "delete" => "Delete",
        "backspace" | "back_space" => "Backspace",
        "return" | "kp_enter" => "Return",
        "escape" => "Escape",
        _ => trimmed,
    };
    if canonical.chars().count() == 1
        && canonical
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_alphabetic())
    {
        canonical.to_ascii_uppercase()
    } else {
        canonical.to_string()
    }
}

/// Complete action-to-binding table.
#[derive(Clone, Debug)]
pub struct KeybindMap {
    bindings: BTreeMap<ActionId, Option<KeyBinding>>,
}

#[derive(Serialize, Deserialize)]
struct SavedKeybinds {
    #[serde(default)]
    bindings: BTreeMap<String, Option<KeyBinding>>,
}

impl Default for KeybindMap {
    fn default() -> Self {
        Self::defaults()
    }
}

impl KeybindMap {
    /// Factory defaults for every action.
    #[must_use]
    pub fn defaults() -> Self {
        let bindings = ActionId::all()
            .iter()
            .map(|action| (*action, Some(action.default_binding())))
            .collect();
        Self { bindings }
    }

    /// Path to `$XDG_CONFIG_HOME/skrivelio/keybinds.json` with a `~/.config` fallback.
    #[must_use]
    pub fn config_path() -> PathBuf {
        if let Some(config_home) = env::var_os("XDG_CONFIG_HOME") {
            if !config_home.is_empty() {
                return PathBuf::from(config_home)
                    .join("skrivelio")
                    .join("keybinds.json");
            }
        }
        if let Some(home) = env::var_os("HOME") {
            if !home.is_empty() {
                return PathBuf::from(home)
                    .join(".config")
                    .join("skrivelio")
                    .join("keybinds.json");
            }
        }
        PathBuf::from(".config")
            .join("skrivelio")
            .join("keybinds.json")
    }

    /// Load saved overrides on top of the defaults.
    ///
    /// Corrupt or unreadable files degrade gracefully to the defaults.
    #[must_use]
    pub fn load_or_default() -> Self {
        match Self::load_from(&Self::config_path()) {
            Ok(map) => map,
            Err(error) => {
                eprintln!("keybinds: falling back to defaults: {error}");
                Self::defaults()
            }
        }
    }

    /// Merge a saved JSON file over the defaults.
    fn load_from(path: &Path) -> Result<Self, String> {
        let mut map = Self::defaults();
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(map),
            Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
        };
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(map);
        }
        // Accept the versioned wrapper and a bare action-to-binding object.
        let bindings = match serde_json::from_slice::<SavedKeybinds>(&bytes) {
            Ok(saved) => saved.bindings,
            Err(error) => serde_json::from_slice::<BTreeMap<String, Option<KeyBinding>>>(&bytes)
                .map_err(|_| format!("cannot parse {}: {error}", path.display()))?,
        };
        for (id, binding) in bindings {
            if let Some(action) = ActionId::from_id(&id) {
                map.bindings.insert(action, binding);
            }
        }
        Ok(map)
    }

    /// Persist the whole table atomically.
    pub fn save(&self) -> Result<(), String> {
        self.save_to(&Self::config_path())
    }

    fn save_to(&self, path: &Path) -> Result<(), String> {
        let parent = path
            .parent()
            .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
        let saved = SavedKeybinds {
            bindings: self
                .bindings
                .iter()
                .map(|(action, binding)| (action.id().to_string(), binding.clone()))
                .collect(),
        };
        let json = serde_json::to_string_pretty(&saved)
            .map_err(|error| format!("cannot serialise keybinds: {error}"))?;
        let file_name = path.file_name().map_or_else(
            || "keybinds.json".to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        let temporary = parent.join(format!(".{file_name}.tmp.{}", std::process::id()));
        std::fs::write(&temporary, json)
            .map_err(|error| format!("cannot write {}: {error}", temporary.display()))?;
        std::fs::rename(&temporary, path).map_err(|error| {
            let _ = std::fs::remove_file(&temporary);
            format!("cannot replace {}: {error}", path.display())
        })
    }

    /// Restore every action to its factory default.
    pub fn reset_defaults(&mut self) {
        *self = Self::defaults();
    }

    /// Binding currently assigned to an action.
    #[must_use]
    pub fn binding_for(&self, action: ActionId) -> Option<&KeyBinding> {
        self.bindings.get(&action).and_then(Option::as_ref)
    }

    /// Display label for an action's current binding.
    #[must_use]
    pub fn label_for(&self, action: ActionId) -> String {
        self.binding_for(action)
            .map_or_else(|| "Unassigned".to_string(), KeyBinding::display_label)
    }

    /// Assign a binding, clearing any other action that used the same shortcut.
    ///
    /// Returns the displaced action so the UI can tell the user, e.g. `"Reassigned from Pen"`.
    pub fn set_binding(
        &mut self,
        action: ActionId,
        binding: Option<KeyBinding>,
    ) -> Option<ActionId> {
        let mut conflict = None;
        if let Some(new_binding) = &binding {
            for (other, slot) in &mut self.bindings {
                if *other == action {
                    continue;
                }
                if slot.as_ref().is_some_and(|current| current == new_binding) {
                    *slot = None;
                    conflict = Some(*other);
                    break;
                }
            }
        }
        self.bindings.insert(action, binding);
        conflict
    }

    /// Resolve a key press to an action.
    ///
    /// While `text_editing` is true only command-modifier shortcuts are considered, so typing
    /// `l` inserts the letter instead of switching to the Line tool.
    #[must_use]
    pub fn match_action(
        &self,
        key_name: &str,
        ctrl: bool,
        shift: bool,
        alt: bool,
        text_editing: bool,
    ) -> Option<ActionId> {
        let normalized = normalize_key(key_name);
        if normalized.is_empty() {
            return None;
        }
        for (action, slot) in &self.bindings {
            let Some(binding) = slot else {
                continue;
            };
            if text_editing && !binding.is_modifier_shortcut() {
                // Never fire single-letter tool keys while typing. Function keys such as F9/F10
                // remain available and are further filtered by the window's safe-action list.
                let single_letter = binding.key.chars().count() == 1
                    && binding
                        .key
                        .chars()
                        .next()
                        .is_some_and(|character| character.is_ascii_alphabetic());
                if single_letter {
                    continue;
                }
            }
            if binding.matches(&normalized, ctrl, shift, alt) {
                return Some(*action);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_bindings_have_no_conflicts() {
        let map = KeybindMap::defaults();
        let mut seen: Vec<(KeyBinding, ActionId)> = Vec::new();
        for action in ActionId::all() {
            let binding = map
                .binding_for(*action)
                .unwrap_or_else(|| panic!("{} has no default binding", action.id()))
                .clone();
            if let Some((_, other)) = seen.iter().find(|(existing, _)| *existing == binding) {
                panic!(
                    "{} and {} share {}",
                    action.id(),
                    other.id(),
                    binding.display_label()
                );
            }
            seen.push((binding, *action));
        }
        assert_eq!(seen.len(), ActionId::all().len());
    }

    #[test]
    fn one_shot_ruler_draw_defaults_to_ctrl_g() {
        let binding = ActionId::RulerDraw.default_binding();
        assert!(binding.matches("g", true, false, false));
        assert!(!binding.matches("g", false, false, false));
    }

    #[test]
    fn set_binding_detects_and_clears_conflicts() {
        let mut map = KeybindMap::defaults();
        let new_binding = KeyBinding::new("P", false, false, false);
        let displaced = map.set_binding(ActionId::ToolSelect, Some(new_binding.clone()));
        assert_eq!(displaced, Some(ActionId::ToolPen));
        assert_eq!(map.binding_for(ActionId::ToolSelect), Some(&new_binding));
        assert_eq!(map.binding_for(ActionId::ToolPen), None);
        assert_eq!(map.label_for(ActionId::ToolPen), "Unassigned");
    }

    #[test]
    fn json_save_load_round_trip_preserves_custom_and_fills_defaults() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("keybinds.json");
        let mut map = KeybindMap::defaults();
        let custom = KeyBinding::new("k", true, true, false);
        map.set_binding(ActionId::ToolPen, Some(custom.clone()));
        map.save_to(&path).unwrap();

        // Simulate a future/older file that lacks one action; it must regain its default.
        let mut saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        saved["bindings"]
            .as_object_mut()
            .unwrap()
            .remove(ActionId::ToolLine.id());
        std::fs::write(&path, serde_json::to_vec_pretty(&saved).unwrap()).unwrap();

        let loaded = KeybindMap::load_from(&path).unwrap();
        assert_eq!(
            loaded.binding_for(ActionId::ToolPen),
            Some(&custom),
            "custom binding must survive the round trip"
        );
        assert_eq!(
            loaded.binding_for(ActionId::ToolLine),
            Some(&ActionId::ToolLine.default_binding()),
            "missing actions keep their defaults"
        );
    }

    #[test]
    fn match_action_respects_text_editing() {
        let map = KeybindMap::defaults();
        assert_eq!(
            map.match_action("l", false, false, false, false),
            Some(ActionId::ToolLine)
        );
        assert_eq!(map.match_action("l", false, false, false, true), None);
        assert_eq!(
            map.match_action("s", true, false, false, true),
            Some(ActionId::FileSave)
        );
        assert_eq!(
            map.match_action("m", true, false, false, true),
            Some(ActionId::InsertInlineMath)
        );
    }

    #[test]
    fn cleared_binding_is_persisted_as_unassigned() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("keybinds.json");
        let mut map = KeybindMap::defaults();
        map.set_binding(ActionId::ToolPen, None);
        map.save_to(&path).unwrap();
        let loaded = KeybindMap::load_from(&path).unwrap();
        assert_eq!(loaded.binding_for(ActionId::ToolPen), None);
    }
}
