//! What opens over the page: the settings, the records, the fixes just saved, and the keys.

mod fixed;
mod records;
mod settings;
mod shortcuts;

use leptos::prelude::*;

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

/// A box over the page, closed by its button or Esc. `about` has the IDs of what is read out with its
/// title when it opens: the focus goes past them, to a button.
#[component]
fn Frame(
    title: &'static str,
    #[prop(optional)] about: Option<&'static str>,
    children: Children,
) -> impl IntoView {
    let link = expect_context::<Link>();
    let node = NodeRef::<leptos::html::Dialog>::new();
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
            on:close=move |_| link.dialog.set(None)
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
