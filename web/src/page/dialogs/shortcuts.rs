//! The list of the page's keys.

use leptos::prelude::*;

use super::Frame;

#[component]
pub(super) fn KeysBox() -> impl IntoView {
    let keys = [
        ("j k ↓ ↑", "next, previous finding"),
        ("n p", "next, previous episode"),
        ("PgDn PgUp", "ten findings down, up"),
        ("g G Home End", "first, last finding"),
        ("Enter", "show or hide each episode of a row"),
        ("a", "accept"),
        ("r", "reject"),
        ("e", "edit wording"),
        ("x", "back to undecided"),
        ("u", "undo"),
        ("f", "all, to review, accepted, rejected"),
        ("/", "find; Shift+Enter finds back"),
        ("c", "check the episode again"),
        ("y n", "yes, no to a question"),
        (
            "Esc",
            "no to a question; leave a wording, the Find box, the sidebar, a menu, a list or a box",
        ),
        ("?", "keyboard shortcuts"),
    ];
    view! {
        <Frame title="Keyboard Shortcuts">
            <dl class="keys">
                {keys
                    .into_iter()
                    .map(|(key, does)| view! { <dt>{key}</dt> <dd>{does}</dd> })
                    .collect_view()}
            </dl>
        </Frame>
    }
}
