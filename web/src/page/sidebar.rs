//! The sidebar, as the Qt app's: the reviews, what the list shows, and the review's episodes.

use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{Element, EventTarget};

use super::WORDING_FIRST;
use super::findings::keys_to_list;
use super::link::{Link, js};
use crate::look;
use crate::msg::{Act, FileRow, Folder, Shown, State};

/// Whether the sidebar is open over the list, in a window too narrow to have it beside that: the
/// style sheet says which are. In a wider one it is always there, and has no button.
#[derive(Clone, Copy)]
pub struct Fold(RwSignal<bool>);

impl Fold {
    pub fn new() -> Fold {
        Fold(RwSignal::new(false))
    }

    /// Opens it, with the focus in it, so that Tab goes to its entries next.
    fn open(self) {
        self.0.set(true);
        // An element that is not shown yet takes no focus and scrolls to nothing.
        request_animation_frame(|| {
            js::focus("sidebar");
        });
        js::show_marked("reviews");
        js::show_marked("episodes");
    }

    /// Whether it lies over the list now: a key can come before a window made wide says that it was.
    pub fn is_open(self) -> bool {
        self.0.get_untracked() && button_shown()
    }

    /// Closes it, and gives the focus back to its button. Whether it was open.
    pub fn close(self) -> bool {
        let open = self.is_open();
        if open {
            js::focus("sidebar-button");
            self.leave();
        }
        open
    }

    /// Closes it, with the focus left where it is or goes.
    fn leave(self) {
        if self.0.get_untracked() {
            self.0.set(false);
        }
    }

    /// Closes it as a press goes beside it, or as its button is no more, for as long as the sidebar is
    /// there.
    fn watch(self) {
        let press = window_event_listener(leptos::ev::mousedown, move |press| {
            if !is_of_it(press.target()) {
                self.leave();
            }
        });
        // Else it would lie over the list, unasked, once the window is narrow again.
        let resize = window_event_listener(leptos::ev::resize, move |_| {
            if !button_shown() {
                self.leave();
            }
        });
        on_cleanup(move || {
            press.remove();
            resize.remove();
        });
    }
}

/// Whether the window is so narrow that the sidebar has its button.
fn button_shown() -> bool {
    let button = document().get_element_by_id("sidebar-button");
    button.is_some_and(|button| button.client_width() > 0)
}

/// Whether `at` is in the sidebar, or is its button, which closes it itself.
fn is_of_it(at: Option<EventTarget>) -> bool {
    is_in(at, "#sidebar, #sidebar-button")
}

/// Whether `at` is an element that `selector` names, or is in one.
pub(super) fn is_in(at: Option<EventTarget>, selector: &str) -> bool {
    let at = at.and_then(|at| at.dyn_into::<Element>().ok());
    at.is_some_and(|at| at.closest(selector).is_ok_and(|of| of.is_some()))
}

/// Opens and closes the sidebar where it is folded away.
#[component]
pub fn SidebarButton() -> impl IntoView {
    let fold = expect_context::<Fold>();
    let link = expect_context::<Link>();
    let wording = move || link.wording();
    view! {
        <button
            id="sidebar-button"
            aria-controls="sidebar"
            aria-expanded=move || fold.0.get().to_string()
            // All in it is off then, and it would lie over the wording and take its keys.
            disabled=wording
            title=move || wording().then_some(WORDING_FIRST)
            on:click=move |_| {
                if !fold.close() {
                    fold.open();
                }
            }
        >
            "Sidebar"
        </button>
    }
}

#[component]
pub fn Sidebar() -> impl IntoView {
    let fold = expect_context::<Fold>();
    let link = expect_context::<Link>();
    let edit = Memo::new(move |_| link.wording());
    Effect::new(move |_| {
        // One asked for before the sidebar was opened can begin after, and its field lie under it.
        if edit.get() {
            fold.leave();
        }
    });
    fold.watch();
    view! {
        <nav
            id="sidebar"
            aria-label="Sidebar"
            class="sidebar"
            class:open=move || fold.0.get()
            tabindex="-1"
            // A wording being written keeps the cursor through a click beside the entries.
            on:mousedown=move |press| {
                if edit.get_untracked() {
                    press.prevent_default();
                }
            }
            on:click=move |click| {
                // An entry has closed it by now: open, it was pressed between them, and lies over the
                // list.
                if !fold.is_open() {
                    keys_to_list(link, &click);
                }
            }
            // Left open, it would hold the list's keys and lie over what has the focus. That goes
            // nowhere as the person turns to another window, and comes back.
            on:focusout=move |left| {
                let to = left.related_target();
                if to.is_some() && !is_of_it(to) {
                    fold.leave();
                }
            }
        >
            <Reviews/>
            <Filters/>
            <Episodes/>
        </nav>
    }
}

/// What a click on an entry does: `Act`, and the sidebar is out of the way of what comes of it.
fn chooser() -> impl Fn(Act) + Copy {
    let (link, fold) = (expect_context::<Link>(), expect_context::<Fold>());
    move |act| {
        link.act(act);
        fold.close();
    }
}

/// The reviews there are records of, each with how many of its findings are to review.
#[component]
fn Reviews() -> impl IntoView {
    let link = expect_context::<Link>();
    let choose = chooser();
    // Review stays with the folder a scan is of, and another ends a wording.
    let why = move || link.why_off();
    let open = Memo::new(move |_| {
        let open = |folders: &Vec<Folder>| folders.iter().find(|f| f.open).map(|f| f.path.clone());
        link.folders.with(open)
    });
    Effect::new(move |_| {
        if open.with(Option::is_some) {
            js::show_marked("reviews");
        }
    });
    // By its path, so that a button in use stays as its count changes. So with the episodes.
    let entry = move |at: ReadSignal<usize>, folder: Folder| {
        let left = Memo::new(move |_| {
            let left = link.folders.with(|f| f.get(at.get()).map(|f| f.to_review));
            left.filter(|left| *left > 0)
        });
        let Folder { path, name, .. } = folder;
        let (own, asked, said) = (path.clone(), path.clone(), name.clone());
        view! {
            <button
                class="entry"
                aria-label=move || match left.get() {
                    Some(left) => format!("{said}, {left} to review"),
                    None => said.clone(),
                }
                aria-current=move || open.with(|open| open.as_ref() == Some(&own)).then_some("true")
                disabled=move || why().is_some()
                title=move || why().map_or_else(|| path.clone(), Into::into)
                on:click=move |_| choose(Act::OpenFolder(asked.clone()))
            >
                <span class="name">{name}</span>
                <span class="side">{left}</span>
            </button>
        }
    };
    view! {
        <div class="reviews" role="group" aria-labelledby="reviews-heading">
            <h2 id="reviews-heading">"Reviews"</h2>
            <div class="entries" id="reviews">
                <ForEnumerate
                    each=move || link.folders.get()
                    key=|folder| folder.path.clone()
                    children=entry
                />
            </div>
        </div>
    }
}

/// Which findings the list shows, each with how many there are.
#[component]
fn Filters() -> impl IntoView {
    let link = expect_context::<Link>();
    let wording = move || link.wording();
    let choose = chooser();
    let filter = move |shown: Shown| {
        view! {
            <button
                class="entry"
                aria-pressed=move || link.summary.with(|s| s.shown == shown).to_string()
                disabled=wording
                title=move || wording().then_some(WORDING_FIRST)
                on:click=move |_| choose(Act::Show(shown))
            >
                <span class="name">{look::filter_word(shown)}</span>
                " "
                <span class="side">{move || link.summary.with(|s| s.count(shown))}</span>
            </button>
        }
    };
    view! {
        <div role="group" aria-labelledby="show-heading">
            <h2 id="show-heading">"Show"</h2>
            {filter(Shown::All)}
            {filter(Shown::Only(State::Pending))}
            {filter(Shown::Only(State::Accepted))}
            {filter(Shown::Only(State::Rejected))}
        </div>
    }
}

/// The review's episodes, each with where its check is. The word says why one is greyed.
#[component]
fn Episodes() -> impl IntoView {
    let link = expect_context::<Link>();
    let choose = chooser();
    let wording = move || link.wording();
    let marked = Memo::new(move |_| link.marked());
    Effect::new(move |_| {
        if marked.with(Option::is_some) {
            js::show_marked("episodes");
        }
    });
    let is = Selector::new(move || marked.get());
    let entry = move |at: ReadSignal<usize>, file: FileRow| {
        let now = Memo::new(move |_| link.files.with(|files| files.get(at.get()).cloned()));
        let stage = move || now.with(|now| now.as_ref().map(|file| file.stage.clone()));
        // It grows when another file of the same name turns out to have findings too.
        let label = move || now.with(|now| now.as_ref().map(|file| file.label.clone()));
        let quiet = move || now.with(|now| now.as_ref().is_some_and(|file| file.quiet));
        let (is, own) = (is.clone(), Some(file.path.clone()));
        let asked = file.path.clone();
        view! {
            <button
                class="entry"
                class:quiet=quiet
                aria-current=move || is.selected(&own).then_some("true")
                disabled=wording
                title=move || if wording() { WORDING_FIRST.into() } else { file.path.clone() }
                on:click=move |_| choose(Act::OpenEpisode(asked.clone()))
            >
                <span class="name">{label}</span>
                " "
                <span class="side">{stage}</span>
            </button>
        }
    };
    view! {
        <div class="episodes" role="group" aria-labelledby="episodes-heading">
            <h2 id="episodes-heading">"Episodes"</h2>
            <div class="entries" id="episodes">
                <ForEnumerate
                    each=move || link.files.get()
                    key=|file| file.path.clone()
                    children=entry
                />
            </div>
        </div>
    }
}
