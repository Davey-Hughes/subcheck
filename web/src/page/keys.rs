//! The keyboard: what each key does while nothing is typed in.

use leptos::prelude::*;
use web_sys::KeyboardEvent;

use super::dialogs::Dialog;
use super::link::{Link, js};
use super::open::OpenMenu;
use super::sidebar::Fold;
use crate::msg::{Act, Replacing, Shown, State};

/// Rows PgUp and PgDn move, as in the terminal.
const PAGE: i32 = 10;

/// The terminal's keys, for what the page has of it; but its Tab moves through a page's buttons.
pub(super) fn keys(link: Link, fold: Fold, menu: OpenMenu) {
    let handle = window_event_listener(leptos::ev::keydown, move |event| {
        if event.ctrl_key() || event.meta_key() || event.alt_key() || js::is_typing() {
            return;
        }
        let key = event.key();
        // Open, the menu lies over the list, where nothing is decided unseen. It has its other keys
        // itself.
        if menu.is_open() {
            if key == "Escape" {
                menu.close();
                event.prevent_default();
            }
            return;
        }
        if key == "Enter" && js::is_on_button() {
            return;
        }
        let summary = link.summary.get_untracked();
        if key == "?" {
            link.dialog.set(Some(Dialog::Keys));
            event.prevent_default();
            return;
        }
        // Open, the sidebar lies over whatever else Escape would answer or leave.
        if key == "Escape" && fold.close() {
            event.prevent_default();
            return;
        }
        if !summary.any {
            return;
        }
        if summary.question.is_some() {
            if key == "y" || key == "n" || key == "Escape" {
                link.act(Act::Answer(key == "y"));
                event.prevent_default();
            }
            return;
        }
        // The focus can leave a wording being written, and any of these would decide its finding, or
        // leave it, with the words typed gone.
        if key != "Escape" && untrack(|| link.wording()) {
            return;
        }
        // Nor is a finding decided unseen, which the sidebar can lie over.
        if fold.is_open() {
            return;
        }
        // As the buttons for them, which are not there while a log stands in place of the finding.
        let decides = matches!(key.as_str(), "a" | "r" | "x" | "e");
        if decides && link.episode.with_untracked(Option::is_some) {
            return;
        }
        if key == "c" {
            if let Some(path) = untrack(|| link.marked()) {
                link.recheck(path, Replacing::Ask);
            }
            event.prevent_default();
        } else if let Some(act) = finding_key(link, &key) {
            link.act(act);
            event.prevent_default();
        } else if key == "/" {
            js::focus("find");
            event.prevent_default();
        }
    });
    // It listens for as long as the page is there.
    std::mem::forget(handle);
}

/// Whether a key is the input method's, while it composes a character. Safari's Enter that ends that
/// says so by its number alone.
pub(super) fn composes(event: &KeyboardEvent) -> bool {
    event.is_composing() || event.key_code() == 229
}

fn finding_key(link: Link, key: &str) -> Option<Act> {
    let many = || i32::try_from(link.rows.with_untracked(Vec::len)).unwrap_or(i32::MAX);
    Some(match key {
        "ArrowDown" | "j" => Act::Move(1),
        "ArrowUp" | "k" => Act::Move(-1),
        "PageDown" => Act::Move(PAGE),
        "PageUp" => Act::Move(-PAGE),
        "Home" | "g" => Act::Move(-many()),
        "End" | "G" => Act::Move(many()),
        "a" => Act::Accept,
        "r" => Act::Reject,
        "x" => Act::Clear,
        "u" => Act::Undo,
        "e" => Act::Edit,
        "n" => Act::NextFile,
        "p" => Act::PreviousFile,
        "f" => Act::Show(match link.summary.with_untracked(|s| s.shown) {
            Shown::All => Shown::Only(State::Pending),
            Shown::Only(State::Pending) => Shown::Only(State::Accepted),
            Shown::Only(State::Accepted) => Shown::Only(State::Rejected),
            Shown::Only(State::Rejected) => Shown::All,
        }),
        "Enter" => {
            let at = link.summary.with_untracked(|s| s.selected)?;
            Act::Toggle(
                link.rows
                    .with_untracked(|r| r.get(at).map(|r| r.key.clone()))?,
            )
        }
        "Escape" => Act::Dismiss,
        _ => return None,
    })
}
