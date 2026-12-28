//! The list of findings.

use super::link::{Link, js};
use crate::look;
use crate::msg::{Act, FileRow, Key, Row, RowLine, Shown, Sort, State};
use leptos::prelude::*;
use web_sys::MouseEvent;

/// The badge of what a finding is of.
pub(super) fn badge(sort: Sort) -> impl IntoView {
    let class = match sort {
        Sort::Typo => "badge typo",
        Sort::Timing | Sort::Retime => "badge timing",
    };
    view! { <span class=class>{look::sort_word(sort)}</span> }
}

pub(super) fn class_of(state: Option<State>) -> &'static str {
    match state {
        Some(State::Pending) => "pending",
        Some(State::Accepted) => "accepted",
        Some(State::Rejected) => "rejected",
        None => "mixed",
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

/// Leaves the keys to the list after a click, where Enter unfolds a row: a button that kept the focus
/// would take it for a press of its own. A press by a key has no clicks to count, and keeps the focus.
/// A wording being written keeps the keys.
pub(super) fn keys_to_list(link: Link, click: &MouseEvent) {
    if click.detail() > 0 && !untrack(|| link.wording()) {
        js::focus("findings");
    }
}

#[component]
pub fn FindingsPane() -> impl IntoView {
    let link = expect_context::<Link>();
    let selected = Memo::new(move |_| link.selected());
    Effect::new(move |_| {
        if selected.with(Option::is_some) {
            js::show_marked("findings");
        }
    });
    let is = Selector::new(move || selected.get());
    // With no findings at all, a file with a log alone that is not quiet is one that failed.
    let failure = |file: &&FileRow| file.log_only && !file.quiet;
    // The files that failed, of all, where nothing was found for that.
    let failed = Memo::new(move |_| {
        let nothing = link.summary.with(|s| !s.busy && s.count(Shown::All) == 0);
        let count = |files: &Vec<FileRow>| (files.iter().filter(failure).count(), files.len());
        nothing
            .then(|| link.files.with(count))
            .filter(|(failed, _)| *failed > 0)
    });
    let none = move || {
        let (failed, files) = failed.get().unwrap_or_default();
        link.summary.with(|s| look::empty(s, failed, files))
    };
    let see_why = move |_| {
        let first = link
            .files
            .with_untracked(|files| files.iter().find(failure).cloned());
        if let Some(file) = first {
            link.act(Act::OpenEpisode(file.path));
        }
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
                    <button on:click=see_why>"See why"</button>
                </Show>
            </p>
        </Show>
    }
}

/// A row as the Qt app's Two Lines has it: what it is, where and its state, then its line.
#[component]
fn Line(row: Row, now: Signal<bool>) -> impl IntoView {
    let link = expect_context::<Link>();
    let name = look::spoken(&row);
    let key = row.key.clone();
    let toggled = row.key.clone();
    let (mark, state) = look::state_look(row.state, row.mixed);
    let fold = if row.folds {
        view! {
            <button
                class="fold"
                tabindex="-1"
                aria-label="Show Each Episode"
                aria-expanded=row.expanded.to_string()
                on:click=move |event| {
                    event.stop_propagation();
                    if !link.held() {
                        link.act(Act::Toggle(toggled.clone()));
                    }
                }
            >
                {if row.expanded { "▾" } else { "▸" }}
            </button>
        }
        .into_any()
    } else {
        // Every row's parts start in one place.
        view! { <span class="fold"></span> }.into_any()
    };
    view! {
        <li
            id=id_of(&row.key)
            role="option"
            class=if row.member { "finding member" } else { "finding" }
            aria-label=name
            aria-selected=move || now.get().to_string()
            // A wording being written keeps the cursor, as the click does nothing.
            on:mousedown=move |press| {
                if untrack(|| link.wording()) {
                    press.prevent_default();
                }
            }
            on:click=move |_| {
                if !link.held() {
                    link.act(Act::Select(key.clone()));
                }
            }
        >
            {fold}
            <div class="lines">
                <div class="first">
                    {badge(row.sort)}
                    {row.several.map(|several| view! { <span class="aside">{several}</span> })}
                    <span class="where">{row.place}</span>
                    {row.note.or(row.mark).map(|note| view! { <span class="aside">{note}</span> })}
                    <span class=format!("state tone-{}", class_of(row.state))>
                        {mark} " " {state}
                    </span>
                </div>
                <div class="line">{line_of(row.line)}</div>
            </div>
        </li>
    }
}

/// A row's second line: the words taken out struck, and those put in bold.
fn line_of(line: RowLine) -> impl IntoView {
    let (cut, before, out, new, after) = match line {
        RowLine::Fixes(fixes) => return fixes.into_any(),
        RowLine::Words {
            cut,
            before,
            out,
            new,
            after,
        } => (cut, before, out, new, after),
    };
    let between = (!out.is_empty() && !new.is_empty()).then_some(" ");
    view! {
        {cut.then_some("…")}
        {before}
        {(!out.is_empty()).then(|| view! { <s>{out}</s> })}
        {between}
        {(!new.is_empty()).then(|| view! { <b>{new}</b> })}
        {after}
    }
    .into_any()
}
