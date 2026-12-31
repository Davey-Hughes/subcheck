//! The records: exporting, importing and erasing them, and what a scan or an import asks or says of
//! them.

use leptos::prelude::*;
use web_sys::HtmlInputElement;

use super::Frame;
use crate::look;
use crate::msg::{Ask, Imported, Replacing, Waiting};
use crate::page::link::{Asked, Link};

#[component]
pub(super) fn RecordsBox() -> impl IntoView {
    let link = expect_context::<Link>();
    let input = NodeRef::<leptos::html::Input>::new();
    let sure = RwSignal::new(false);
    let ready = move || link.ready.get();
    let busy = move || link.summary.with(|s| s.busy);
    let wording = move || link.wording();
    view! {
        <Frame title="Records">
            <p>
                "Your scans, their findings and your decisions, in one file that every subcheck \
                 reads: this page in another browser, and the program with "
                <code>"subcheck import"</code>
                ". "
                <code>"subcheck export"</code>
                " writes one for this page."
            </p>
            <div class="acts">
                <button
                    disabled=move || !ready()
                    on:click=move |_| {
                        link.ask(&Ask::Export);
                        link.dialog.set(None);
                    }
                >
                    "Export"
                </button>
                <button
                    disabled=move || !ready() || busy() || wording()
                    on:click=move |_| {
                        if let Some(input) = input.get() {
                            input.click();
                        }
                    }
                >
                    "Import"
                </button>
                <input
                    node_ref=input
                    id="import"
                    type="file"
                    accept=".db"
                    hidden
                    on:change=move |event| {
                        let input: HtmlInputElement = event_target(&event);
                        if let Some(file) = input.files().and_then(|files| files.get(0)) {
                            link.import(file);
                            link.dialog.set(None);
                        }
                    }
                />
            </div>
            <p class="about">
                "An import adds to what is here. Where both have a decision on a finding, the \
                 later one counts. If it would put other findings in the place of ones you have \
                 decided, you are asked first."
            </p>
            <Show when=wording>
                <p class="warning">
                    "You can import once you have accepted or canceled the wording you are writing."
                </p>
            </Show>
            <Show when=busy>
                <p class="warning">
                    "You can import and erase once the scan has ended. To end it now, close this \
                     box and press Cancel."
                </p>
            </Show>
            <Show
                when=move || sure.get()
                fallback=move || view! {
                    <button
                        class="no erase"
                        disabled=move || !ready() || busy()
                        on:click=move |_| sure.set(true)
                    >
                        "Erase Everything"
                    </button>
                }
            >
                <p class="warning">
                    "This forgets every scan and decision, your settings and your API keys in this \
                     browser. Your videos are not touched."
                </p>
                <button
                    class="no erase"
                    disabled=move || !ready() || busy()
                    on:click=move |_| {
                        link.erase();
                        link.dialog.set(None);
                    }
                >
                    "Erase It All"
                </button>
            </Show>
        </Frame>
    }
}

/// Asks before a scan or an import replaces decisions.
#[component]
#[allow(clippy::too_many_lines)] // the words of each case, side by side
pub(super) fn ReplaceBox(asked: Asked) -> impl IntoView {
    let link = expect_context::<Link>();
    let Asked { stakes, waiting } = asked;
    let of_files = |n: usize| look::counted(n as u64, "file", "files");
    let files: usize = stakes.iter().map(|s| s.files).sum();
    let several = files > 1;
    let import = waiting == Waiting::Import;
    let (others, scan_revision) = match waiting {
        Waiting::Scan { others, revision } => (others, Some(revision)),
        Waiting::Check { .. } | Waiting::Import => (0, None),
    };
    // The choice that loses nothing has the focus, for an Enter pressed without a look.
    let leave = others > 0;
    link.saved.set(None);
    view! {
        <Frame title="Replace your decisions?" about="stakes-why stakes" lets_go=false>
            <p id="stakes-why">
                {if import {
                    "The file you chose has other findings for videos you scanned here. Importing \
                     it replaces the findings here, with your decisions:"
                } else if several {
                    "These files have the names of files you scanned before, but they are not the \
                     same. Scanning them replaces the findings from before, with your decisions:"
                } else {
                    "This file has the name of one you scanned before, but it is not the same. \
                     Scanning it replaces the findings from before, with your decisions:"
                }}
            </p>
            <ul id="stakes">
                {stakes
                    .into_iter()
                    .map(|stake| {
                        let decisions = look::counted(stake.decisions as u64, "decision", "decisions");
                        let files = of_files(stake.files);
                        view! { <li><b>{stake.name}</b> {format!(": {decisions}, on {files}")}</li> }
                    })
                    .collect_view()}
            </ul>
            <p>"There are two ways this comes about:"</p>
            <ul>
                <li>
                    {if import {
                        "They are of another show, in a folder with the same name. Then you lose \
                         your decisions on the show you scanned here."
                    } else {
                        "It is another show, in a folder with the same name. Then you lose your \
                         decisions on the first show."
                    }}
                </li>
                <li>
                    {if import {
                        "They are of the same video, checked at another time: by another LLM, or \
                         before or after the file was changed. Then you keep the decisions on \
                         lines found in both, and these are the others."
                    } else {
                        "It is the same video, and the file was changed since, as when fixes were \
                         put in it. Then you keep the decisions on lines that are found again."
                    }}
                </li>
            </ul>
            <p>
                "To keep them all, export your records first. To have them back later, open the \
                 folder they are of and import that file. You are asked again if that would replace \
                 others."
            </p>
            <div class="acts">
                <button
                    type="button"
                    on:click=move |_| {
                        link.saved.set(None);
                        link.ask(&Ask::Export);
                    }
                >
                    "Export My Records"
                </button>
                <span role="status">
                    {move || {
                        let failed = link.notice.get().filter(|_| link.bad.get());
                        failed.or_else(|| link.saved.get().map(|name| format!("Saved as {name}.")))
                    }}
                </span>
            </div>
            <div class="acts choice">
                {scan_revision.filter(|_| leave).map(|revision| view! {
                    <button
                        class="main"
                        autofocus
                        on:click=move |_| {
                            link.dialog.set(None);
                            link.scan_open(Replacing::LeaveOut, revision);
                        }
                    >
                        {if several { "Leave Them Out" } else { "Leave It Out" }}
                    </button>
                })}
                <button
                    class="no"
                    on:click=move |_| {
                        link.dialog.set(None);
                        match waiting.clone() {
                            Waiting::Scan { revision, .. } => link.scan_open(Replacing::Replace, revision),
                            Waiting::Check { path, revision } => link.recheck_open(path, Replacing::Replace, revision),
                            Waiting::Import => link.import_and_replace(),
                        }
                    }
                >
                    {if import { "Import and Replace" } else { "Scan and Replace" }}
                </button>
                <button autofocus=!leave on:click=move |_| link.dialog.set(None)>"Cancel"</button>
            </div>
            {leave.then(|| view! {
                <p class="about">
                    {format!(
                        "Left out, {} and the scan checks the other {}.",
                        if several { "they stay as they are" } else { "it stays as it is" },
                        if others == 1 { "file".into() } else { of_files(others) },
                    )}
                </p>
            })}
        </Frame>
    }
}

/// What an import did not take in, and what to do about it.
#[component]
pub(super) fn LeftOutBox(imported: Imported) -> impl IntoView {
    view! {
        <Frame title="Left out of the import">
            <p>{imported.words}</p>
            {(!imported.left_out.is_empty()).then(|| view! {
                <p>"The records of these files did not come in:"</p>
                <ul class="long">
                    {imported
                        .left_out
                        .into_iter()
                        .map(|(path, why)| view! { <li><b>{path}</b> {format!(": {why}.")}</li> })
                        .collect_view()}
                </ul>
            })}
            {(!imported.warnings.is_empty()).then(|| view! {
                <p>"Some of what is open could not be read while looking for the files:"</p>
                <ul class="long">
                    {imported
                        .warnings
                        .into_iter()
                        .map(|warning| view! { <li>{warning}</li> })
                        .collect_view()}
                </ul>
            })}
        </Frame>
    }
}
