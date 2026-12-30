//! Opening files: the header's button with its menu, and what is dropped on the page.

use js_sys::Promise;
use leptos::prelude::*;
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{DragEvent, EventTarget};

use super::link::{Link, js};
use super::menu::{Entry, Menu, OpenMenu};

/// Why nothing can be opened now, if nothing can. Another file would take the place of the one a scan is
/// to read next, or of the one whose wording is being written. Of a worker that is not ready there is
/// nothing to say here: it starts, or the page says that it has stopped.
fn off(link: Link) -> Option<&'static str> {
    link.why_off().or((!link.ready.get()).then_some(""))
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
    let off = Signal::derive(move || off(link));
    view! {
        <Menu id="open" words="Open…" off>
            <Entries/>
        </Menu>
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
        <Entry words="Folder…" choose=move |_| pick_folder()/>
        <Entry words="Files…" choose=move |_| press(files)/>
        <For each=move || link.remembered.get() key=Clone::clone let:name>
            <Entry words=format!("Open {name} Again") choose=move |_| reopen(name.clone())/>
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
    let shown = move || {
        over.with(Option::is_some) && off(link).is_none() && link.dialog.with(Option::is_none)
    };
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
