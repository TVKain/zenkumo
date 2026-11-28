//! A boxed message: a problem, a warning, or something done.
//!
//! It looks like gpui-kit's `Alert`. Unlike `Alert`, a screen reader reads it
//! as a single labelled node (#137). `Alert` doesn't expose its text, so it is
//! read as an alert with no name. Its words are in the foreground colour, so
//! they keep 4.5:1 contrast; the icon, border and tint carry the colour.

use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme, Colorize, Icon, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, ElementId, Hsla, IntoElement, ParentElement, Role, SharedString, Styled,
    TestSupportExt, div, prelude::*, px, transparent_white,
};

/// What a notice tells.
#[derive(Clone, Copy)]
pub enum Kind {
    /// Something the user asked for is done.
    Done,
    /// Something needs the user's attention.
    Warning,
    /// Something failed.
    Problem,
}

impl Kind {
    fn colour(self, cx: &App) -> Hsla {
        match self {
            Self::Done => cx.theme().success,
            Self::Warning => cx.theme().warning,
            Self::Problem => cx.theme().danger,
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Done => IconName::CircleCheck,
            Self::Warning => IconName::TriangleAlert,
            Self::Problem => IconName::CircleX,
        }
    }

    /// Something done is announced politely; the others interrupt.
    fn role(self) -> Role {
        match self {
            Self::Done => Role::Status,
            Self::Warning | Self::Problem => Role::Alert,
        }
    }
}

/// A notice saying `message`, read by a screen reader as `message`.
pub fn notice(
    id: impl Into<ElementId>,
    kind: Kind,
    message: impl Into<SharedString>,
    cx: &App,
) -> AnyElement {
    titled(id, kind, None, message, cx)
}

/// A notice with a bold `title` over `message`, read as "title. message".
pub fn titled(
    id: impl Into<ElementId>,
    kind: Kind,
    title: Option<SharedString>,
    message: impl Into<SharedString>,
    cx: &App,
) -> AnyElement {
    let message = message.into();
    let colour = kind.colour(cx);
    let label = match &title {
        Some(title) => SharedString::from(format!("{title}. {message}")),
        None => message.clone(),
    };
    let mut text = v_flex().flex_1().min_w_0().gap_1();
    if let Some(title) = title {
        text = text.child(
            div()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .child(title),
        );
    }
    h_flex()
        .id(id)
        .role(kind.role())
        .test_support()
        .aria_label(label)
        .w_full()
        .items_start()
        .gap_3()
        .px_4()
        .py(px(10.))
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(colour.mix_oklab(transparent_white(), 0.3))
        .bg(colour.mix_oklab(transparent_white(), 0.04))
        .text_sm()
        .text_color(cx.theme().foreground)
        .child(
            div()
                .mt(px(2.))
                .text_color(colour)
                .child(Icon::new(kind.icon())),
        )
        .child(text.child(message))
        .into_any_element()
}
