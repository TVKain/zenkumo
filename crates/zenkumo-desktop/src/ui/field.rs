//! A form's field as every form shows it (#247): its label, the input, and
//! under it a hint, or in its place the field's problem in red, with the
//! input's border red too.

use gpui_kit::component::ActiveTheme;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::v_flex;
use gpui_kit::{
    App, Context, Entity, FontWeight, IntoElement, ParentElement, Role, SharedString, Styled,
    TestSupportExt, Window, div, prelude::*,
};

use crate::form::Checks;

/// A field with no hint.
pub(super) fn field(
    label: impl Into<SharedString>,
    input: Input,
    error: Option<String>,
    error_id: &'static str,
    cx: &App,
) -> impl IntoElement {
    hinted(label, input, None, error, error_id, cx)
}

/// A field with a hint under it, which its problem takes the place of:
/// the hint's text and its element's id.
pub(super) fn hinted(
    label: impl Into<SharedString>,
    input: Input,
    hint: Option<(String, &'static str)>,
    error: Option<String>,
    error_id: &'static str,
    cx: &App,
) -> impl IntoElement {
    let input = if error.is_some() {
        input.border_color(cx.theme().danger)
    } else {
        input
    };
    let column = v_flex()
        .gap_1()
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .child(label.into()),
        )
        .child(input);
    match (error, hint) {
        (Some(error), _) => column.child(
            div()
                .id(error_id)
                .role(Role::Alert)
                .test_support()
                .aria_label(SharedString::from(error.clone()))
                .text_sm()
                .text_color(cx.theme().danger)
                .child(error),
        ),
        (None, Some((hint, hint_id))) => column.child(
            div()
                .id(hint_id)
                .test_support()
                .aria_label(SharedString::from(hint.clone()))
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(hint),
        ),
        (None, None) => column,
    }
}

/// Makes `input` the form's field `field`: Enter submits the form with
/// `submit`, leaving it starts checking it, and typing in it drops what
/// the Instance said about it. `checks` finds the form's [`Checks`] in
/// `T`, while the form is open.
pub(super) fn watch<T: 'static, F: Copy + PartialEq + 'static>(
    input: &Entity<InputState>,
    field: F,
    checks: fn(&mut T) -> Option<&mut Checks<F>>,
    submit: fn(&mut T, &mut Window, &mut Context<T>),
    window: &mut Window,
    cx: &mut Context<T>,
) {
    cx.subscribe_in(
        input,
        window,
        move |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => submit(this, window, cx),
            InputEvent::Blur => {
                if let Some(checks) = checks(this) {
                    checks.left(field);
                }
                cx.notify();
            }
            InputEvent::Change => {
                if let Some(checks) = checks(this) {
                    checks.changed(field);
                }
                cx.notify();
            }
            InputEvent::Focus => {}
        },
    )
    .detach();
}
