//! The lists of findings and files, and the selected one's detail.

use leptos::prelude::*;
use web_sys::KeyboardEvent;

use super::link::{Link, js};
use crate::msg::{Act, Changed, Detail, FileRow, Key, Replacing, Row, State, Summary};

/// A line, with what differs of it marked.
fn marked(line: &Changed) -> impl IntoView + use<> {
    let (before, part, after) = line.cut();
    let (before, part, after) = (before.to_string(), part.to_string(), after.to_string());
    view! { {before} <mark>{part}</mark> {after} }
}

fn class_of(state: Option<State>) -> &'static str {
    match state {
        Some(State::Pending) => "pending",
        Some(State::Accepted) => "accepted",
        Some(State::Rejected) => "rejected",
        None => "mixed",
    }
}

/// The mark a row has for its state, which its colour alone does not tell everybody, and the state
/// in words for who hears the page.
fn sign_of(state: Option<State>) -> (&'static str, &'static str) {
    match state {
        Some(State::Pending) => ("", "pending"),
        Some(State::Accepted) => ("✓", "accepted"),
        Some(State::Rejected) => ("✗", "rejected"),
        None => ("◐", "decided in part"),
    }
}

/// The name of a row's element, by which its list says that it is the selected one.
fn id_of(key: &Key) -> String {
    match key {
        Key::Row(ids) => {
            let ids: Vec<String> = ids.iter().map(u64::to_string).collect();
            format!("row-{}", ids.join("-"))
        }
        Key::Member(id) => format!("member-{id}"),
    }
}

/// The same for a file's.
fn id_of_file(path: &str) -> String {
    format!("file-{}", String::from(js_sys::encode_uri_component(path)))
}

#[component]
pub fn FindingsPane() -> impl IntoView {
    let link = expect_context::<Link>();
    let selected = Memo::new(move |_| {
        let at = link.summary.with(|s| s.selected)?;
        link.rows.with(|rows| rows.get(at).map(|r| r.key.clone()))
    });
    Effect::new(move |_| {
        if selected.with(Option::is_some) {
            js::show_selected();
        }
    });
    let is = Selector::new(move || selected.get());
    // The files that failed, of all, where nothing was found for that.
    let failed = Memo::new(move |_| {
        let nothing = link
            .summary
            .with(|s| !s.busy && s.pending + s.accepted + s.rejected == 0);
        let count = |files: &Vec<FileRow>| (files.iter().filter(|f| f.failed).count(), files.len());
        nothing
            .then(|| link.files.with(count))
            .filter(|(failed, _)| *failed > 0)
    });
    // One cut short says nothing of the files it did not come to, whatever became of the others.
    let cut_short = move || {
        let any = |s: &Summary| s.busy || s.pending + s.accepted + s.rejected > 0;
        link.summary.with(|s| s.cut_short && !any(s))
    };
    let none = move || match failed.get() {
        _ if cut_short() => "No findings: the scan did not get to the end.".to_string(),
        Some((1, 1)) => "No findings: the file could not be checked.".to_string(),
        Some((some, all)) if some == all => {
            format!("No findings: none of the {all} files could be checked.")
        }
        Some((some, all)) => {
            format!("No findings, but {some} of {all} files could not be checked.")
        }
        None => link.summary.with(|s| {
            if s.busy {
                "No findings yet."
            } else if s.pending + s.accepted + s.rejected > 0 {
                "None of these findings."
            } else {
                "Nothing was found."
            }
            .to_string()
        }),
    };
    view! {
        <ul
            id="findings"
            class="rows"
            role="listbox"
            aria-label="Findings"
            tabindex="0"
            aria-activedescendant=move || selected.with(|key| key.as_ref().map(id_of))
        >
            <For
                each=move || link.rows.get()
                key=Clone::clone
                children=move |row: Row| {
                    let (is, key) = (is.clone(), Some(row.key.clone()));
                    let now = Signal::derive(move || is.selected(&key));
                    view! { <Line row now/> }
                }
            />
        </ul>
        <Show when=move || link.rows.with(Vec::is_empty)>
            <p class="none">
                {none}
                <Show when=move || failed.with(Option::is_some)>
                    " "
                    <button on:click=move |_| link.act(Act::Files(true))>"See why"</button>
                </Show>
            </p>
        </Show>
    }
}

#[component]
fn Line(row: Row, now: Signal<bool>) -> impl IntoView {
    let link = expect_context::<Link>();
    let key = row.key.clone();
    let toggled = row.key.clone();
    let (sign, state) = sign_of(row.state);
    let several = row.count.1 > 1;
    let who = match row.count {
        (_, 1) => row.label.clone(),
        (shown, all) if shown == all => format!("×{all}"),
        (shown, all) => format!("×{shown}/{all}"),
    };
    let what = match (&row.track, row.member) {
        (Some(track), _) => view! { <span class="text">{track.clone()}</span> }.into_any(),
        (None, true) => view! { <span class="text">{row.at.clone()}</span> }.into_any(),
        (None, false) => view! {
            <span class="text">
                <del>{marked(&row.original)}</del>
                <ins>{marked(&row.wording)}</ins>
            </span>
        }
        .into_any(),
    };
    let class = format!(
        "row {}{}",
        class_of(row.state),
        if row.member { " member" } else { "" }
    );
    view! {
        <li
            id=id_of(&row.key)
            role="option"
            class=class
            aria-selected=move || now.get().to_string()
            on:click=move |_| link.act(Act::Select(key.clone()))
        >
            <span class="sign" role="img" aria-label=state title=state>{sign}</span>
            <span class="who">
            {several.then(|| view! {
                <button
                    class="fold"
                    tabindex="-1"
                    aria-label="Show each file"
                    aria-expanded=row.expanded.to_string()
                    on:click=move |event| {
                        event.stop_propagation();
                        link.act(Act::Toggle(toggled.clone()));
                    }
                >
                    {if row.expanded { "▾" } else { "▸" }}
                </button>
            })}
            {who}
            </span>
            {what}
            {row.note.map(|note| view! { <small class="note">{note}</small> })}
            {row.mark.map(|mark| view! { <small>{mark}</small> })}
        </li>
    }
}

#[component]
pub fn FilesPane() -> impl IntoView {
    let link = expect_context::<Link>();
    let selected = Memo::new(move |_| {
        let at = link.summary.with(|s| s.file_selected)?;
        link.files
            .with(|files| files.get(at).map(|f| f.path.clone()))
    });
    Effect::new(move |_| {
        if selected.with(Option::is_some) {
            js::show_selected();
        }
    });
    let is = Selector::new(move || selected.get());
    view! {
        <ul
            class="rows"
            role="listbox"
            aria-label="Files"
            tabindex="0"
            aria-activedescendant=move || {
                selected.with(|path| path.as_ref().map(|path| id_of_file(path)))
            }
        >
            <For
                each=move || link.files.get()
                key=Clone::clone
                children=move |file: FileRow| {
                    let path = file.path.clone();
                    let (is, own) = (is.clone(), Some(file.path.clone()));
                    view! {
                        <li
                            id=id_of_file(&file.path)
                            class="row"
                            class:failed=file.failed
                            role="option"
                            title=file.path.clone()
                            aria-selected=move || is.selected(&own).to_string()
                            on:click=move |_| link.act(Act::SelectFile(path.clone()))
                            on:dblclick=move |_| link.act(Act::FileFindings)
                        >
                            <span class="who">{file.label}</span>
                            <span class="text">{file.stage}</span>
                        </li>
                    }
                }
            />
        </ul>
    }
}

/// Beside the list: the selected finding, or the selected file.
#[component]
pub fn DetailPane() -> impl IntoView {
    let link = expect_context::<Link>();
    view! {
        <section class="detail" aria-label="Selected">
            <Show
                when=move || link.summary.with(|s| s.files)
                fallback=move || {
                    view! {
                        <Show when=move || link.detail.with(Option::is_some)>
                            <Finding/>
                        </Show>
                    }
                }
            >
                <FileDetail/>
            </Show>
        </section>
    }
}

#[component]
fn FileDetail() -> impl IntoView {
    let link = expect_context::<Link>();
    let file = move || {
        let at = link.summary.with(|s| s.file_selected)?;
        link.files.with(|files| files.get(at).cloned())
    };
    move || {
        file().map(|file| {
            let path = file.path.clone();
            view! {
                <h3>{file.label}</h3>
                <p class="place">{file.path}</p>
                <p>{file.stage}</p>
                <div class="acts">
                    <button on:click=move |_| link.act(Act::FileFindings)>"Its findings"</button>
                    <button on:click=move |_| link.recheck(path.clone(), Replacing::Ask)>
                        "Check again"
                    </button>
                </div>
                <pre>{move || link.logs.with(|logs| logs.join("\n"))}</pre>
            }
        })
    }
}

/// The selected finding. It stays as the finding changes, and only what it says is written anew: a
/// wording being typed outlasts a new check of the file, and a button keeps the focus for the next
/// finding.
#[component]
fn Finding() -> impl IntoView {
    fn part<T>(link: Link, read: fn(&Detail) -> T) -> impl Fn() -> Option<T> + Copy + Send + Sync
    where
        T: Send + Sync + 'static,
    {
        move || link.detail.with(|detail| detail.as_ref().map(read))
    }
    fn lines(lines: Option<Vec<String>>) -> impl IntoView {
        let line = |line| view! { <p>{line}</p> };
        lines
            .unwrap_or_default()
            .into_iter()
            .map(line)
            .collect_view()
    }
    let link = expect_context::<Link>();
    let edit = Memo::new(move |_| link.summary.with(|s| s.edit.is_some()));
    let state = move || {
        let state = link.detail.with(|d| d.as_ref().map(|d| d.state));
        format!("state {}", class_of(state))
    };
    let editable = move || part(link, |d| d.editable)() == Some(true);
    let of_line = move || part(link, |d| d.lines.is_empty())() == Some(true);
    view! {
        <h3>
            {part(link, |d| d.label.clone())} " "
            <span class=state>{part(link, |d| d.state_words.clone())}</span>
        </h3>
        <p class="place">{part(link, |d| d.place.clone())}</p>
        {move || part(link, |d| d.group.clone())().flatten().map(|group| view! { <p>{group}</p> })}
        {move || {
            let warnings = part(link, |d| d.warnings.clone())().unwrap_or_default();
            let warning = |warning| view! { <p class="warning">{warning}</p> };
            warnings.into_iter().map(warning).collect_view()
        }}
        <dl>
            <dt>"Now"</dt>
            <dd class="was">{move || part(link, |d| marked(&d.original))()}</dd>
            <dt>"Fixed"</dt>
            <dd class="fixed">
                <Show
                    when=move || edit.get()
                    fallback=move || move || part(link, |d| marked(&d.wording))()
                >
                    <Editor/>
                </Show>
            </dd>
            {move || {
                let reason = part(link, |d| d.reason.clone())().filter(|reason| !reason.is_empty());
                reason.map(|reason| view! { <dt>"Why"</dt> <dd>{reason}</dd> })
            }}
        </dl>
        <Show when=move || !edit.get()>
            // A click leaves the keys to the list, where Enter unfolds a row: a button that kept the
            // focus would take it for a press of its own, on another finding. A press by a key has
            // no clicks to count, and keeps the focus.
            <div
                class="acts"
                on:click=move |event| {
                    if event.detail() > 0 {
                        js::focus("findings");
                    }
                }
            >
                <button class="yes" title="a" on:click=move |_| link.act(Act::Accept)>
                    "Accept"
                </button>
                <button class="no" title="r" on:click=move |_| link.act(Act::Reject)>
                    "Reject"
                </button>
                <button
                    title="e"
                    disabled=move || !editable()
                    on:click=move |_| link.act(Act::Edit)
                >
                    "Reword"
                </button>
                <button title="u" on:click=move |_| link.act(Act::Undo)>"Undo"</button>
            </div>
        </Show>
        <Show when=of_line>
            <div class="around">
                {move || lines(part(link, |d| d.before.clone())())}
                <p class="this">{part(link, |d| d.original.text.clone())}</p>
                {move || lines(part(link, |d| d.after.clone())())}
            </div>
        </Show>
        {move || lines(part(link, |d| d.lines.clone())())}
    }
}

/// The wording being written, from the finding's as it was when the edit began.
#[component]
fn Editor() -> impl IntoView {
    let link = expect_context::<Link>();
    let text = link.summary.with_untracked(|s| s.edit.clone());
    let text = text.map(|(_, text)| text).unwrap_or_default();
    let area = NodeRef::<leptos::html::Textarea>::new();
    Effect::new(move |_| {
        if let Some(area) = area.get() {
            // Failing leaves the cursor where it is.
            let _ = area.focus();
        }
    });
    let done = move || {
        if let Some(area) = area.get_untracked() {
            link.act(Act::Reword(area.value()));
        }
    };
    view! {
        <textarea
            node_ref=area
            aria-label="Your wording"
            rows="3"
            prop:value=text
            on:keydown=move |event: KeyboardEvent| {
                match event.key().as_str() {
                    // It ends the composition of a character, not the wording.
                    "Enter" if event.is_composing() => {}
                    "Enter" => {
                        event.prevent_default();
                        done();
                    }
                    "Escape" => link.act(Act::CancelEdit),
                    _ => {}
                }
            }
        ></textarea>
        <div class="acts">
            <button class="yes" on:click=move |_| done()>"Accept wording"</button>
            <button on:click=move |_| link.act(Act::CancelEdit)>"Cancel"</button>
        </div>
    }
}
