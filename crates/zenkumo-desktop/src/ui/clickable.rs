//! The pointing hand over what can be clicked, and the arrow back while
//! it can't be (#205). gpui-kit gives its buttons the arrow, so the app's
//! buttons are all made here; clippy.toml turns away `Button::new`,
//! `.disabled` and `.loading`, so none is made or turned off another way.

#![allow(clippy::disallowed_methods)]

use gpui_kit::component::Disableable;
use gpui_kit::component::button::Button;
use gpui_kit::{ElementId, Styled, prelude::FluentBuilder};

/// A button with the pointing hand.
pub fn button(id: impl Into<ElementId>) -> Button {
    Button::new(id).cursor_pointer()
}

/// Turning a clickable thing off, which gives it back the arrow.
pub trait Clickable: Styled + Disableable + FluentBuilder + Sized {
    /// Turned off while `off`, with the arrow.
    #[must_use]
    fn off_when(self, off: bool) -> Self {
        self.disabled(off).when(off, Styled::cursor_default)
    }
}

impl<T: Styled + Disableable + FluentBuilder> Clickable for T {}

/// A button that is busy while `busy`: it spins, can't be clicked, and
/// shows the arrow.
pub trait Busy {
    /// Busy while `busy`.
    #[must_use]
    fn busy_when(self, busy: bool) -> Self;
}

impl Busy for Button {
    fn busy_when(self, busy: bool) -> Self {
        self.loading(busy).when(busy, Styled::cursor_default)
    }
}
