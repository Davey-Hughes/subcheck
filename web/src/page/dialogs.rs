//! What opens over the page: the settings, the records, the fixes just saved, and the keys.

mod fixed;
mod records;
mod settings;
mod shortcuts;

use leptos::prelude::*;
use web_sys::MouseEvent;

use super::dropdown::OpenList;
use super::link::{Asked, Link};
use crate::msg::Imported;
use fixed::FixedBox;
use records::{LeftOutBox, RecordsBox, ReplaceBox};
use settings::SettingsBox;
use shortcuts::KeysBox;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dialog {
    Settings,
    Records,
    Fixed,
    Keys,
    /// A scan or an import would replace decisions.
    Replace(Asked),
    /// An import left records out.
    LeftOut(Imported),
}

#[component]
pub fn Dialogs() -> impl IntoView {
    let link = expect_context::<Link>();
    move || {
        link.dialog.get().map(|dialog| match dialog {
            Dialog::Settings => view! { <SettingsBox/> }.into_any(),
            Dialog::Records => view! { <RecordsBox/> }.into_any(),
            Dialog::Fixed => view! { <FixedBox/> }.into_any(),
            Dialog::Keys => view! { <KeysBox/> }.into_any(),
            Dialog::Replace(asked) => view! { <ReplaceBox asked/> }.into_any(),
            Dialog::LeftOut(imported) => view! { <LeftOutBox imported/> }.into_any(),
        })
    }
}

/// A box over the page, closed by its button, Esc or a click beside it; by that last only while
/// `lets_go` says so. `about` has the IDs of what is read out with its title when it opens: the focus
/// goes past them, to a button.
#[component]
fn Frame(
    title: &'static str,
    #[prop(optional)] about: Option<&'static str>,
    #[prop(default = true.into(), into)] lets_go: Signal<bool>,
    children: Children,
) -> impl IntoView {
    let link = expect_context::<Link>();
    let node = NodeRef::<leptos::html::Dialog>::new();
    // What is beside the box is its backdrop, whose events are the box's own, as those of the room at
    // its edges are.
    let is_beside = move |event: &MouseEvent| {
        node.get_untracked().is_some_and(|node| {
            let at = node.get_bounding_client_rect();
            let (x, y) = (f64::from(event.client_x()), f64::from(event.client_y()));
            x < at.left() || x >= at.right() || y < at.top() || y >= at.bottom()
        })
    };
    // The last press was beside the box. A sweep over a field's text can end there, and its click with
    // it.
    let pressed = StoredValue::new(false);
    let list = OpenList::new();
    provide_context(list);
    Effect::new(move |_| {
        if let Some(node) = node.get() {
            // It fails only for a box that is open already.
            let _ = node.show_modal();
        }
    });
    view! {
        <dialog
            node_ref=node
            aria-label=title
            aria-describedby=about
            // Escape closes the native dialog before it delivers the `close` event.
            on:cancel=move |_: web_sys::Event| link.cancel_settings_draft()
            on:close=move |_| link.dialog.set(None)
            // One that closes a list closes that alone, wherever it is.
            on:mousedown=move |event| {
                pressed.set_value(!list.left_by(event.target()) && is_beside(&event));
            }
            on:click=move |event| {
                // A key's click is a button's, and need not have the place of one.
                let on_box = event.target() == event.current_target();
                if on_box && pressed.get_value() && is_beside(&event) && lets_go.get_untracked() {
                    link.dialog.set(None);
                }
            }
        >
            <h2>{title}</h2>
            <button
                class="close"
                aria-label="Close"
                on:click=move |_| link.dialog.set(None)
            >
                "×"
            </button>
            {children()}
        </dialog>
    }
}
