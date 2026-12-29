//! Opening files: the header's button with its menu, and what is dropped on the page.

use js_sys::Promise;
use leptos::prelude::*;
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{DragEvent, EventTarget, HtmlElement, KeyboardEvent};

use super::link::{Link, js};
use super::sidebar::is_in;

/// The button's element, and its menu's.
const BUTTON: &str = "open-button";
const MENU: &str = "open-menu";

/// Whether the menu is open, which lies over the sidebar and the list.
#[derive(Clone, Copy)]
pub struct OpenMenu(RwSignal<bool>);

impl OpenMenu {
    pub fn new() -> OpenMenu {
        OpenMenu(RwSignal::new(false))
    }

    /// Opens it, with the focus on its first entry.
    fn open(self) {
        self.0.set(true);
        // An element that is not shown yet takes no focus.
        request_animation_frame(|| js::focus_entry(MENU, "Home"));
    }

    pub fn is_open(self) -> bool {
        self.0.get_untracked()
    }

    /// Closes it, and gives the focus back to its button.
    pub fn close(self) {
        js::focus(BUTTON);
        self.leave();
    }

    /// Closes it, with the focus left where it is or goes.
    fn leave(self) {
        if self.is_open() {
            self.0.set(false);
        }
    }

    /// Closes it as a press goes beside it, for as long as its button is there.
    fn watch(self) {
        let press = window_event_listener(leptos::ev::mousedown, move |press| {
            if !is_of_it(press.target()) {
                self.leave();
            }
        });
        on_cleanup(move || press.remove());
    }
}

/// Whether `at` is in the menu, or is its button, which closes it itself.
fn is_of_it(at: Option<EventTarget>) -> bool {
    is_in(at, "#open-menu, #open-button")
}

/// Whether nothing can be opened now. Another file would take the place of the one a scan is to read
/// next, or of the one whose wording is being written.
fn off(link: Link) -> bool {
    !link.ready.get() || link.why_off().is_some()
}

/// Opens what was `found`, if anything was asked for, or says why it could not be read.
fn take(link: Link, found: Result<JsValue, JsValue>) {
    match found {
        Ok(found) if !found.is_null() => link.open(&found),
        Ok(_) => {}
        Err(e) => link.failed(&e),
    }
}

/// The one way to open files by a button. A browser has one box for folders and another for files,
/// and none for both, so a menu asks which.
#[component]
pub fn OpenButton() -> impl IntoView {
    let link = expect_context::<Link>();
    let menu = expect_context::<OpenMenu>();
    Effect::new(move |_| {
        if off(link) {
            menu.leave();
        }
    });
    menu.watch();
    let on_key = move |event: KeyboardEvent| {
        if event.ctrl_key() || event.meta_key() || event.alt_key() {
            return;
        }
        let key = event.key();
        match key.as_str() {
            "ArrowDown" if !menu.is_open() => menu.open(),
            "ArrowDown" | "ArrowUp" | "Home" | "End" if menu.is_open() => {
                js::focus_entry(MENU, &key);
            }
            // Firefox's own find box, which would take the keys from the menu.
            "/" | "'" if menu.is_open() => {}
            // From the button it goes on to what is next in the header.
            "Tab" if menu.is_open() => return menu.close(),
            _ => return,
        }
        event.prevent_default();
    };
    view! {
        <div
            class="opener"
            on:keydown=on_key
            // Left open, it would lie over what has the focus. That goes nowhere as the person turns to
            // another window, and comes back.
            on:focusout=move |left| {
                let to = left.related_target();
                if to.is_some() && !is_of_it(to) {
                    menu.leave();
                }
            }
        >
            <button
                id=BUTTON
                aria-haspopup="menu"
                aria-controls=MENU
                aria-expanded=move || menu.0.get().to_string()
                disabled=move || off(link)
                title=move || link.why_off()
                on:click=move |_| if menu.is_open() { menu.close() } else { menu.open() }
            >
                "Open… "
                <span aria-hidden="true">"▾"</span>
            </button>
            <div
                id=MENU
                class="picks"
                role="menu"
                aria-labelledby=BUTTON
                hidden=move || !menu.0.get()
                // One between the entries would take the focus out, and leave the menu open without it.
                on:mousedown=|press| press.prevent_default()
            >
                <Entries/>
            </div>
        </div>
    }
}

/// The menu's entries: a folder, files alone, or a folder opened before.
#[component]
fn Entries() -> impl IntoView {
    let link = expect_context::<Link>();
    let folder = NodeRef::<leptos::html::Input>::new();
    let files = NodeRef::<leptos::html::Input>::new();
    let press = |input: NodeRef<leptos::html::Input>| {
        if let Some(input) = input.get_untracked() {
            input.click();
        }
    };
    let chosen = move |input: NodeRef<leptos::html::Input>| {
        if let Some(input) = input.get_untracked() {
            link.open(&js::files_of_input(&input));
        }
    };
    let pick_folder = move || {
        if !js::remembers_folders() {
            return press(folder);
        }
        spawn_local(async move {
            take(link, js::pick_folder().await);
            link.remembered.set(js::remembered().await);
        });
    };
    let reopen = move |name: String| {
        spawn_local(async move { take(link, js::reopen_folder(&name).await) });
    };
    view! {
        <Entry words="Folder…" choose=pick_folder/>
        <Entry words="Files…" choose=move || press(files)/>
        <For each=move || link.remembered.get() key=Clone::clone let:name>
            <Entry words=format!("Open {name} Again") choose=move || reopen(name.clone())/>
        </For>
        <input
            node_ref=folder
            id="folder"
            type="file"
            multiple
            hidden
            on:change=move |_| chosen(folder)
            // Not an attribute the view knows.
            {..leptos::attr::custom::custom_attribute("webkitdirectory", "")}
        />
        <input
            node_ref=files
            id="files"
            type="file"
            multiple
            hidden
            accept=".mkv"
            on:change=move |_| chosen(files)
        />
    }
}

/// An entry of the menu, which closes that and does what `choose` does.
#[component]
fn Entry(#[prop(into)] words: String, choose: impl Fn() + 'static) -> impl IntoView {
    let menu = expect_context::<OpenMenu>();
    let title = words.clone();
    view! {
        <button
            role="menuitem"
            class="pick"
            tabindex="-1"
            // The keys go on from where the mouse is, and one entry alone is marked. An entry that comes
            // under a mouse at rest, as the menu opens or scrolls, is entered too, but not moved over.
            on:mousemove=move |event| {
                // Failing leaves the focus where it is.
                let _ = event_target::<HtmlElement>(&event).focus();
            }
            // A folder's name can be too long for the menu, which cuts it.
            title=title
            // From the click itself: a browser opens its box for nothing else.
            on:click=move |_| {
                menu.close();
                choose();
            }
        >
            {words}
        </button>
    }
}

/// Opens the folders and files dropped anywhere on the page, and shows that they can be while they are
/// dragged over it.
#[component]
pub fn Drops() -> impl IntoView {
    let link = expect_context::<Link>();
    let menu = expect_context::<OpenMenu>();
    // What the drag is over. It enters the next element before it leaves the last, so leaving any
    // other than this one is no end of it.
    let over: RwSignal<Option<EventTarget>, LocalStorage> = RwSignal::new_local(None);
    let ours = |event: &DragEvent| {
        let ours = js::drops_here(event);
        if ours {
            // Whether it opens anything or not: a browser leaves the page for a file dropped on it,
            // and a wording being written would be gone.
            event.prevent_default();
        }
        ours
    };
    let is_over = move |event: DragEvent| {
        let at = event.target().filter(|_| ours(&event));
        if over.get_untracked() != at {
            over.set(at);
        }
    };
    let enter = window_event_listener(leptos::ev::dragenter, is_over);
    let on = window_event_listener(leptos::ev::dragover, is_over);
    let leave = window_event_listener(leptos::ev::dragleave, move |event| {
        if over.get_untracked() == event.target() {
            over.set(None);
        }
    });
    let drop = window_event_listener(leptos::ev::drop, move |event| {
        over.set(None);
        if ours(&event) {
            // Left open, it would lie over what is opened, or hold the keys as the foot says why not.
            if menu.is_open() {
                menu.close();
            }
            open_dropped(link, &event);
        }
    });
    // The page hears of neither the pointer nor a key while a drag is on, so by then it has ended. It
    // can end unheard: what it was over last may have gone from the page.
    let gone = move || {
        if over.with_untracked(Option::is_some) {
            over.set(None);
        }
    };
    let moved = window_event_listener(leptos::ev::mousemove, move |_| gone());
    let pressed = window_event_listener(leptos::ev::keydown, move |_| gone());
    // They listen for as long as the page is there.
    std::mem::forget((enter, on, leave, drop, moved, pressed));
    let shown =
        move || over.with(Option::is_some) && !off(link) && link.dialog.with(Option::is_none);
    view! {
        <Show when=shown>
            <div class="drop">
                <p>"Drop to open"</p>
            </div>
        </Show>
    }
}

fn open_dropped(link: Link, event: &DragEvent) {
    // While the worker starts there is nothing yet to open with, and Open… is off. Where it has stopped
    // the page says so, and a scan it broke off in would never end.
    if !link.ready.get_untracked() {
        return;
    }
    if let Some(why) = untrack(|| link.why_off()) {
        link.say(why.into());
    } else if link.dialog.with_untracked(Option::is_none) {
        // Called before anything is waited for: what is dropped is gone once the event is over.
        let found: Promise = js::files_of_drop(event);
        spawn_local(async move {
            take(link, JsFuture::from(found).await);
            link.remembered.set(js::remembered().await);
        });
    }
}
