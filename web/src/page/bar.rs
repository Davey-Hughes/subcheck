//! The top bar: the review's title and counts, the buttons, and the Find box.

use leptos::prelude::*;
use web_sys::{HtmlInputElement, KeyboardEvent};

use super::WORDING_FIRST;
use super::dialogs::Dialog;
use super::link::{Link, js};
use super::open::OpenButton;
use super::sidebar::SidebarButton;
use crate::look;
use crate::msg::{Act, Ask, Replacing};

/// The top bar: what the page is of and how far it is, and what is opened, scanned and taken away.
#[component]
pub(super) fn Bar() -> impl IntoView {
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
