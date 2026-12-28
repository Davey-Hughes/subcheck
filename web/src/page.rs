//! The page: what the worker says, shown, and what the person does, sent to it.

// A `Link` is passed as the handle it is: what the page keeps, as a click's handler, has to own it.
#![allow(clippy::large_types_passed_by_value)]

mod details;
mod dialogs;
mod findings;
mod link;
mod open;
mod sidebar;

use leptos::prelude::*;
use web_sys::{HtmlInputElement, KeyboardEvent};

use crate::look;
use crate::msg::{Act, Ask, Replacing, Shown, State};
use details::DetailPane;
use dialogs::{Dialog, Dialogs};
use findings::FindingsPane;
use link::{Link, js};
use open::{Drops, OpenButton, OpenMenu};
use sidebar::{Fold, Sidebar, SidebarButton};

/// Rows PgUp and PgDn move, as in the terminal.
const PAGE: i32 = 10;

/// Why what would end a wording being written is off.
const WORDING_FIRST: &str = "Accept or cancel your wording first";

/// Why what would take its files or its review from a scan is off.
const SCAN_FIRST: &str = "Wait for the scan to end, or cancel it, first";

pub fn start() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(App);
}

#[component]
fn App() -> impl IntoView {
    let link = Link::start();
    let fold = Fold::new();
    let menu = OpenMenu::new();
    provide_context(link);
    provide_context(fold);
    provide_context(menu);
    keys(link, fold, menu);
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
                <Sidebar/>
                <section class="list">
                    <h2>{move || link.summary.with(look::heading)}</h2>
                    <FindingsPane/>
                </section>
                <DetailPane/>
            </Show>
        </main>
        <Foot/>
        <Dialogs/>
        <Drops/>
    }
}

/// The top bar: what the page is of and how far it is, and what is opened, scanned and taken away.
#[component]
fn Bar() -> impl IntoView {
    let link = expect_context::<Link>();
    let busy = move || link.summary.with(|s| s.busy);
    let ready = move || link.ready.get();
    // Review takes neither a scan nor fixes then, and says nothing.
    let wording = move || link.wording();
    view! {
        <header>
            <Show when=move || link.summary.with(|s| s.any)>
                <SidebarButton/>
            </Show>
            <Title/>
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
                                n => format!("Scan {n} Files"),
                            }}
                        </button>
                    }
                }
            >
                <button on:click=move |_| link.act(Act::Cancel)>"Cancel"</button>
            </Show>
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
                "Download Fixes"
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
                aria-label="Keyboard Shortcuts"
                title="Keyboard Shortcuts (?)"
            >
                "?"
            </button>
            <Finder/>
        </header>
    }
}

/// The review's title, with the button that opens another beside it, over its counts. What runs, or how
/// the last of it ended, comes before those.
#[component]
fn Title() -> impl IntoView {
    let link = expect_context::<Link>();
    let title = Memo::new(move |_| {
        link.summary.with(|s| {
            let title = s.any.then(|| s.title.clone());
            title.unwrap_or_else(|| "subcheck".into())
        })
    });
    let job = Memo::new(move |_| link.summary.with(|s| s.job.clone()));
    let counts = Memo::new(move |_| link.summary.with(look::counts));
    let between = move || {
        let both = job.with(Option::is_some) && counts.with(Option::is_some);
        both.then_some(" · ")
    };
    view! {
        <div class="title">
            // In the name's line alone: the words under it change as a scan runs, and would move it.
            <div class="name">
                // A name too long for the line is cut there, and whole in the title attribute alone.
                <h1 title=title>{title}</h1>
                <OpenButton/>
            </div>
            <p>
                <span aria-live="polite">{job}</span>
                {between}
                {counts}
            </p>
        </div>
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
                    " of episodes, or drop one here. Only their subtitles are read, a few megabytes \
                     of each file."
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
                    "Import Its Records"
                </button>
            </p>
        </article>
    }
}

/// Finds a finding by its words.
#[component]
fn Finder() -> impl IntoView {
    let link = expect_context::<Link>();
    let any = move || link.summary.with(|s| s.any);
    let wording = move || link.wording();
    view! {
        <input
            id="find"
            type="search"
            placeholder="Find (/)"
            aria-label="Find"
            // What it finds takes the place of the wording's finding.
            disabled=move || !any() || wording()
            title=move || wording().then_some(WORDING_FIRST)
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
    }
}

/// The bottom line: a question or a message, how far the scan is, and what its calls used.
#[component]
fn Foot() -> impl IntoView {
    let link = expect_context::<Link>();
    let summary = link.summary;
    let question = Memo::new(move |_| summary.with(|s| s.question.clone()));
    let words = move || {
        let notice = link.notice.get();
        notice.or_else(|| summary.with(|s| s.status.clone()))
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

/// The terminal's keys, for what the page has of it; but its Tab moves through a page's buttons.
fn keys(link: Link, fold: Fold, menu: OpenMenu) {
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
