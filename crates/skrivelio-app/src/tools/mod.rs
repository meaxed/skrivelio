//! Pure-Rust tool state machines for the canvas (no GTK dependency).

mod draw;
mod select;
pub mod text_editor;

pub use draw::DrawController;
pub use select::SelectController;

/// Keyboard/pointer modifier snapshot used by both tools.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    /// Shift is held.
    pub shift: bool,
    /// Alt is held.
    pub alt: bool,
    /// Control is held.
    pub ctrl: bool,
}
