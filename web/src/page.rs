//! The page: what the worker says, shown, and what the person does, sent to it.

mod dialogs;
mod findings;
mod link;

use leptos::prelude::*;
use wasm_bindgen_futures::spawn_local;
use web_sys::{HtmlInputElement, KeyboardEvent};

use crate::msg::{Act, Ask, Replacing, Shown, State};
use dialogs::{Dialog, Dialogs};
use findings::{DetailPane, FilesPane, FindingsPane};
use link::{Link, js};

/// Rows PgUp and PgDn move, as in the terminal.
const PAGE: i32 = 10;

/// Why what would end a wording being written is off.
const WORDING_FIRST: &str = "Accept or cancel your wording first";

pub fn start() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(App);
}

#[component]
fn App() -> impl IntoView {
    let link = Link::start();
    provide_context(link);
    keys(link);
    let any = move || link.summary.with(|s| s.any);
    view! {
        <Bar/>
        <Show when=move || link.stopped.with(Option::is_some)>
            <p class="stopped" role="alert">{move || link.stopped.get()}</p>
        </Show>
        <Show when=move || link.ready.get() && !link.kept.get()>
            <p class="warning">
                "This browser keeps no files for the page, as in a private window: export your \
                 records before you close the tab, or they are gone."
            </p>
        </Show>
        <main class:empty=move || !any()>
            <Show when=any fallback=Welcome>
                <section class="list">
                    <Tabs/>
                    <Show
                        when=move || link.summary.with(|s| s.files)
                        fallback=FindingsPane
                    >
                        <FilesPane/>
                    </Show>
                </section>
                <DetailPane/>
            </Show>
        </main>
        <Foot/>
        <Dialogs/>
    }
}

/// The top bar: what is opened, scanned and taken away.
#[component]
fn Bar() -> impl IntoView {
    let link = expect_context::<Link>();
    let busy = move || link.summary.with(|s| s.busy);
    let ready = move || link.ready.get();
    // Review takes neither a scan nor fixes then, and says nothing.
    let wording = move || link.summary.with(|s| s.edit.is_some());
    view! {
        <header>
            <h1>"subcheck"</h1>
            <Openers/>
            <Show
                when=busy
                fallback=move || {
                    view! {
                        <button
                            class="main"
                            disabled=move || link.opened.get() == 0 || wording()
                            title=move || wording().then_some(WORDING_FIRST)
                            on:click=move |_| scan(link)
                        >
                            {move || match link.opened.get() {
                                0 | 1 => "Scan".to_string(),
                                n => format!("Scan {n} files"),
                            }}
                        </button>
                    }
                }
            >
                <button on:click=move |_| link.act(Act::Cancel)>"Cancel"</button>
            </Show>
            <span class="gap"></span>
            <button
                disabled=move || {
                    !ready() || busy() || wording() || link.summary.with(|s| s.accepted == 0)
                }
                on:click=move |_| link.ask(&Ask::Fixes)
                title=move || if wording() {
                    WORDING_FIRST
                } else {
                    "Copies of the subtitle tracks with the accepted fixes made"
                }
            >
                "Download fixes"
            </button>
            <button
                disabled=move || !ready()
                on:click=move |_| link.dialog.set(Some(Dialog::Records))
            >
                "Records"
            </button>
            <button on:click=move |_| link.dialog.set(Some(Dialog::Settings))>"Settings"</button>
            <button
                on:click=move |_| link.dialog.set(Some(Dialog::Keys))
                aria-label="Keys"
                title="Keys (?)"
            >
                "?"
            </button>
        </header>
    }
}

/// Scans, once the settings say with what.
fn scan(link: Link) {
    if link.settings.with(|s| s.missing().is_some()) {
        link.dialog.set(Some(Dialog::Settings));
    } else {
        // Asked for here, once there is something to keep: Firefox asks the person.
        js::keep_records();
        link.scan(Replacing::Ask);
    }
}

/// The ways to open files: a folder, one opened before, or files alone.
#[component]
fn Openers() -> impl IntoView {
    let link = expect_context::<Link>();
    // Another file would take the place of the one a scan is to read next, or of the one whose
    // wording is being written.
    let busy = move || link.summary.with(|s| s.busy);
    let wording = move || link.summary.with(|s| s.edit.is_some());
    let off = move || !link.ready.get() || busy() || wording();
    let why = move || {
        if busy() {
            Some("Wait for the scan to end, or cancel it, first")
        } else {
            wording().then_some(WORDING_FIRST)
        }
    };
    let folder = NodeRef::<leptos::html::Input>::new();
    let files = NodeRef::<leptos::html::Input>::new();
    let chosen = move |input: NodeRef<leptos::html::Input>| {
        if let Some(input) = input.get() {
            link.open(&js::files_of_input(&input));
        }
    };
    view! {
        <button
            disabled=off
            title=why
            on:click=move |_| {
                if js::remembers_folders() {
                    spawn_local(async move {
                        match js::pick_folder().await {
                            Ok(found) if !found.is_null() => link.open(&found),
                            Ok(_) => {}
                            Err(e) => link.failed(&e),
                        }
                        link.remembered.set(js::remembered().await);
                    });
                } else if let Some(input) = folder.get() {
                    input.click();
                }
            }
        >
            "Open folder"
        </button>
        <button
            disabled=off
            title=why
            on:click=move |_| {
                if let Some(input) = files.get() {
                    input.click();
                }
            }
        >
            "Open files"
        </button>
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
        <Show when=move || link.opened.get() == 0>
            <For each=move || link.remembered.get() key=Clone::clone let:name>
                <button
                    disabled=off
                    on:click={
                        let name = name.clone();
                        move |_| {
                            let name = name.clone();
                            spawn_local(async move {
                                match js::reopen_folder(&name).await {
                                    Ok(found) if !found.is_null() => link.open(&found),
                                    Ok(_) => {}
                                    Err(e) => link.failed(&e),
                                }
                            });
                        }
                    }
                >
                    {format!("Open {name} again")}
                </button>
            </For>
        </Show>
    }
}

/// What is seen before the first scan.
#[component]
fn Welcome() -> impl IntoView {
    let link = expect_context::<Link>();
    view! {
        <article class="welcome">
            <h2>"Proofread the subtitles in your MKV files"</h2>
            <ol>
                <li>
                    <b>"Choose an LLM"</b>
                    " in Settings, with your own API key, or one that runs on your computer."
                </li>
                <li>
                    <b>"Open a folder"</b>
                    " of episodes. Only their subtitles are read, a few megabytes of each file."
                </li>
                <li>
                    <b>"Scan"</b>
                    ", then accept or reject each fix, and download the fixed subtitles."
                </li>
            </ol>
            <p>
                "Your videos stay on this computer, and so do your records and your key. The \
                 subtitle lines go straight from this browser to the LLM you choose, and nothing \
                 goes to this site."
            </p>
            <p>
                "Used subcheck before? "
                <button
                    class="link"
                    disabled=move || !link.ready.get()
                    on:click=move |_| link.dialog.set(Some(Dialog::Records))
                >
                    "Import its records"
                </button>
            </p>
        </article>
    }
}

/// The view's name, its folders, and which findings it lists.
#[component]
fn Tabs() -> impl IntoView {
    let link = expect_context::<Link>();
    let summary = link.summary;
    let wording = move || summary.with(|s| s.edit.is_some());
    let filter =
        move |shown: Shown, words: &'static str, count: fn(&crate::msg::Summary) -> usize| {
            view! {
                <button
                    aria-pressed=move || summary.with(|s| !s.files && s.shown == shown).to_string()
                    on:click=move |_| {
                        if summary.with_untracked(|s| s.files) {
                            link.act(Act::Files(false));
                        }
                        link.act(Act::Show(shown));
                    }
                >
                    {words} " " <small>{move || summary.with(count)}</small>
                </button>
            }
        };
    view! {
        <div class="title">
            <Show
                when=move || link.folders.with(|f| f.len() > 1)
                fallback=move || view! { <h2>{move || summary.with(|s| s.title.clone())}</h2> }
            >
                <select
                    aria-label="Folder"
                    // Review stays with the folder a scan is of, and another ends a wording.
                    disabled=move || summary.with(|s| s.busy) || wording()
                    title=move || wording().then_some(WORDING_FIRST)
                    on:change=move |event| {
                        let path = event_target_value(&event);
                        if !path.is_empty() {
                            link.act(Act::OpenFolder(path));
                        }
                    }
                >
                    <Show when=move || link.folders.with(|f| !f.iter().any(|f| f.open))>
                        <option value="" selected>{move || summary.with(|s| s.title.clone())}</option>
                    </Show>
                    <For each=move || link.folders.get() key=Clone::clone let:folder>
                        <option value=folder.path.clone() selected=folder.open>
                            {match folder.to_review {
                                0 => folder.name.clone(),
                                n => format!("{} ({n} to review)", folder.name),
                            }}
                        </option>
                    </For>
                </select>
            </Show>
        </div>
        <nav>
            {filter(Shown::All, "All", |s| s.pending + s.accepted + s.rejected)}
            {filter(Shown::Only(State::Pending), "Pending", |s| s.pending)}
            {filter(Shown::Only(State::Accepted), "Accepted", |s| s.accepted)}
            {filter(Shown::Only(State::Rejected), "Rejected", |s| s.rejected)}
            <button
                aria-pressed=move || summary.with(|s| s.files).to_string()
                // The files take the place of the wording's box.
                disabled=wording
                title=move || wording().then_some(WORDING_FIRST)
                on:click=move |_| link.act(Act::Files(true))
            >
                "Files " <small>{move || link.files.with(Vec::len)}</small>
            </button>
        </nav>
        <Finder/>
    }
}

/// Finds a finding by its words.
#[component]
fn Finder() -> impl IntoView {
    let link = expect_context::<Link>();
    view! {
        <Show when=move || !link.summary.with(|s| s.files)>
            <input
                id="find"
                type="search"
                placeholder="Find (/)"
                aria-label="Find"
                on:keydown=move |event: KeyboardEvent| {
                    let input: HtmlInputElement = event_target(&event);
                    match event.key().as_str() {
                        "Enter" => {
                            let query = input.value();
                            link.act(Act::Find { query, back: event.shift_key() });
                        }
                        "Escape" => {
                            // Failing leaves the cursor where it is.
                            let _ = input.blur();
                        }
                        _ => {}
                    }
                }
            />
        </Show>
    }
}

/// The bottom line: a question, a message, or how far the scan is.
#[component]
fn Foot() -> impl IntoView {
    let link = expect_context::<Link>();
    let summary = link.summary;
    let question = Memo::new(move |_| summary.with(|s| s.question.clone()));
    let words = move || {
        link.notice
            .get()
            .or_else(|| summary.with(|s| s.status.clone().or_else(|| s.job.clone())))
    };
    view! {
        <footer>
            <Show
                when=move || question.with(Option::is_some)
                fallback=move || {
                    view! {
                        <span role="status" class:failed=move || link.bad.get()>
                            {words}
                        </span>
                        // How far the scan is stays in sight beside a message.
                        <Show when=move || {
                            summary.with(|s| s.busy && s.status.is_some())
                                || (link.notice.with(Option::is_some)
                                    && summary.with(|s| s.busy))
                        }>
                            <span class="job">{move || summary.with(|s| s.job.clone())}</span>
                        </Show>
                        <Show when=move || summary.with(|s| s.busy)>
                            <progress
                                aria-label="Progress"
                                value=move || {
                                    summary.with(|s| s.done.map(|(done, _)| done.to_string()))
                                }
                                max=move || {
                                    summary.with(|s| s.done.map(|(_, all)| all.max(1).to_string()))
                                }
                            ></progress>
                        </Show>
                    }
                }
            >
                <span role="alert">{move || question.get()}</span>
                <button class="main" on:click=move |_| link.act(Act::Answer(true))>"Yes"</button>
                <button on:click=move |_| link.act(Act::Answer(false))>"No"</button>
            </Show>
            <small class="spent">{move || summary.with(|s| s.spent.clone())}</small>
        </footer>
    }
}

/// The terminal's keys, for what the page has of it; but `t` for its Tab, which moves through a
/// page's buttons.
fn keys(link: Link) {
    let handle = window_event_listener(leptos::ev::keydown, move |event| {
        if event.ctrl_key() || event.meta_key() || event.alt_key() || js::is_typing() {
            return;
        }
        let key = event.key();
        if key == "Enter" && js::is_on_button() {
            return;
        }
        let summary = link.summary.get_untracked();
        if key == "?" {
            link.dialog.set(Some(Dialog::Keys));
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
        if key == "c" && summary.files {
            let at = summary.file_selected.unwrap_or(0);
            let path = link
                .files
                .with_untracked(|f| f.get(at).map(|f| f.path.clone()));
            if let Some(path) = path {
                link.recheck(path, Replacing::Ask);
            }
            event.prevent_default();
            return;
        }
        let act = if summary.files {
            file_key(link, &key)
        } else {
            finding_key(link, &key)
        };
        if let Some(act) = act {
            link.act(act);
            event.prevent_default();
        } else if key == "/" && !summary.files {
            js::focus("find");
            event.prevent_default();
        }
    });
    // It listens for as long as the page is there.
    std::mem::forget(handle);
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
        // Off with its button.
        "t" if link.summary.with_untracked(|s| s.edit.is_none()) => Act::Files(true),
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

fn file_key(link: Link, key: &str) -> Option<Act> {
    let at = link
        .summary
        .with_untracked(|s| s.file_selected)
        .unwrap_or(0);
    let path = |i: usize| {
        link.files
            .with_untracked(|f| f.get(i).map(|f| f.path.clone()))
    };
    let last = link.files.with_untracked(Vec::len).saturating_sub(1);
    let page = PAGE.unsigned_abs() as usize;
    Some(match key {
        "ArrowDown" | "j" => Act::SelectFile(path((at + 1).min(last))?),
        "ArrowUp" | "k" => Act::SelectFile(path(at.saturating_sub(1))?),
        "PageDown" => Act::SelectFile(path((at + page).min(last))?),
        "PageUp" => Act::SelectFile(path(at.saturating_sub(page))?),
        "Home" | "g" => Act::SelectFile(path(0)?),
        "End" | "G" => Act::SelectFile(path(last)?),
        "Enter" => Act::FileFindings,
        "u" => Act::Undo,
        "t" => Act::Files(false),
        "Escape" => Act::Dismiss,
        _ => return None,
    })
}
