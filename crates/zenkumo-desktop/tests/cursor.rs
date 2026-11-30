//! The pointing hand over what can be clicked, and the arrow over what
//! can't (#205). gpui keeps the window's cursor to itself in tests, so
//! these check the style the app gives its buttons.

use gpui_kit::{CursorStyle, Styled};
use zenkumo_desktop::ui::clickable::{Busy, Clickable, button};

#[test]
fn a_button_shows_the_pointing_hand() {
    assert_eq!(
        button("save").style().mouse_cursor,
        Some(CursorStyle::PointingHand)
    );
}

#[test]
fn a_turned_off_or_busy_button_shows_the_arrow() {
    assert_eq!(
        button("save").off_when(true).style().mouse_cursor,
        Some(CursorStyle::Arrow)
    );
    assert_eq!(
        button("save").busy_when(true).style().mouse_cursor,
        Some(CursorStyle::Arrow)
    );
    assert_eq!(
        button("save")
            .off_when(false)
            .busy_when(false)
            .style()
            .mouse_cursor,
        Some(CursorStyle::PointingHand)
    );
}
