//! The selected finding and what the check said of its episode, as the Qt app's details panel has them.

use leptos::prelude::*;
use web_sys::{KeyboardEvent, MouseEvent};

use super::WORDING_FIRST;
use super::findings::{badge, class_of, keys_to_list};
use super::keys::composes;
use super::link::Link;
use crate::look;
use crate::msg::{Act, Changed, Detail, Replacing};

/// The field a wording is written in.
type Field = NodeRef<leptos::html::Textarea>;

/// What the details are of. They go to their top as it changes.
#[derive(Clone, PartialEq)]
enum Shows {
    /// The log alone of the episode at this path, whatever finding is behind it.
    Log(String),
    /// The finding of this number ([`crate::msg::Summary::finding`]), its log under it.
    Finding(u64),
}

/// Beside the list: the selected finding with its episode's log, or the log of an episode alone.
#[component]
pub fn DetailPane() -> impl IntoView {
    let link = expect_context::<Link>();
    let panel = NodeRef::<leptos::html::Section>::new();
    let shows = Memo::new(move |_| match link.episode.get() {
        Some(path) => Shows::Log(path),
        None => Shows::Finding(link.summary.with(|s| s.finding)),
    });
    let writing = Memo::new(move |_| link.wording());
    Effect::new(move |shown: Option<Shows>| {
        let shows = shows.get();
        // One can join the row of a wording being written, which stays where it is until it is done.
        if let Some(shown) = shown
            && (shown == shows || writing.get())
        {
            return shown;
        }
        // The panel can be scrolled down what this takes the place of, and Accept, which stays in
        // reach, would decide it unseen.
        if let Some(panel) = panel.get_untracked() {
            panel.set_scroll_top(0);
        }
        shows
    });
    view! {
        <section class="detail" aria-label="Selected" node_ref=panel>
            <Show when=move || link.episode.with(Option::is_none) && link.detail.with(Option::is_some)>
                <Finding/>
            </Show>
            <Log/>
        </section>
    }
}

/// What the check said of the episode the details are of.
#[component]
fn Log() -> impl IntoView {
    let link = expect_context::<Link>();
    let file = Memo::new(move |_| link.logged());
    let label = move || file.with(|file| file.as_ref().map(|file| file.label.clone()));
    let wording = move || link.wording();
    view! {
        <Show when=move || file.with(Option::is_some)>
            <h4 class="said">"What the check said of " {label}</h4>
            <div class="acts">
                <button
                    disabled=wording
                    title=move || if wording() { WORDING_FIRST } else { "c" }
                    on:click=move |click| {
                        if let Some(file) = file.get_untracked() {
                            link.recheck(file.path, Replacing::Ask);
                        }
                        keys_to_list(link, &click);
                    }
                >
                    "Check Episode Again…"
                </button>
            </div>
            <pre>{move || link.logs.with(|logs| logs.join("\n"))}</pre>
        </Show>
    }
}

/// A line with its change tinted: struck where it is `taken_out`, else bold, so that the two are told
/// apart without their colours.
fn marked(line: &Changed, taken_out: bool) -> impl IntoView + use<> {
    let (before, part, after) = line.cut();
    let (before, part, after) = (before.to_string(), part.to_string(), after.to_string());
    let change = (!part.is_empty()).then(|| {
        if taken_out {
            view! { <mark class="out"><s>{part}</s></mark> }.into_any()
        } else {
            view! { <mark><b>{part}</b></mark> }.into_any()
        }
    });
    view! { {before} {change} {after} }
}

/// Paragraphs, in a group of their own when there are any.
fn lines(class: &'static str, lines: Option<Vec<String>>) -> Option<impl IntoView + use<>> {
    let lines = lines.filter(|lines| !lines.is_empty())?;
    let each = lines.into_iter().map(|line| view! { <p>{line}</p> });
    Some(view! { <div class=class>{each.collect_view()}</div> })
}

/// Whether a click is one to act on. The second of a double-click is not: the buttons change places
/// as an edit begins and ends, and it would press the one that came.
fn first(click: &MouseEvent) -> bool {
    click.detail() == 0 || click.detail() % 2 == 1
}

/// Whether the mouse has just selected text, which ends in a click too.
fn selecting() -> bool {
    let selection = window().get_selection().ok().flatten();
    selection.is_some_and(|selection| !selection.is_collapsed())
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
    let link = expect_context::<Link>();
    let field = Field::new();
    let edit = Memo::new(move |_| link.wording());
    let editable = move || part(link, |d| d.editable)() == Some(true) && !edit.get();
    let on = move |act: Act| {
        move |click: MouseEvent| {
            if first(&click) {
                link.act(act.clone());
            }
        }
    };
    let to_list = move |click: MouseEvent| keys_to_list(link, &click);
    // The rest of the block is no way out of its field, and the keys would go to the list.
    // Asked of the edit, as `field` still holds the last one's once that has ended.
    let to_field = move |press: MouseEvent| {
        if edit.get_untracked()
            && let Some(field) = field.get_untracked()
            && !press
                .target()
                .is_some_and(|at| js_sys::Object::is(&at, &field))
        {
            press.prevent_default();
            // Failing leaves the focus where it is.
            let _ = field.focus();
        }
    };
    let state = move || {
        part(link, |d| d.state)().map(|state| {
            let (mark, word) = look::state_look(Some(state), false);
            let class = format!("state tone-{}", class_of(Some(state)));
            view! { <span class=class>{mark} " " {word}</span> }
        })
    };
    let fix = move || match part(link, |d| d.edited)() {
        Some(true) => "+ With your wording",
        _ => "+ With the fix",
    };
    view! {
        <div
            class="acts decisions"
            // The field keeps the keys through a click: review can refuse a wording, and then the
            // edit goes on.
            on:mousedown=move |press| {
                if edit.get_untracked() {
                    press.prevent_default();
                }
            }
            on:click=to_list
        >
            <Show
                when=move || edit.get()
                fallback=move || {
                    view! {
                        <button class="no" title="r" on:click=on(Act::Reject)>"Reject"</button>
                        <button class="yes" title="a" on:click=on(Act::Accept)>"Accept"</button>
                    }
                }
            >
                <button on:click=on(Act::CancelEdit)>"Cancel"</button>
                <button
                    class="yes"
                    title="Saves the wording typed and accepts the finding"
                    on:click=move |click| {
                        if first(&click) {
                            save(link, field);
                        }
                    }
                >
                    "Accept"
                </button>
            </Show>
            <button title="u" disabled=move || edit.get() on:click=on(Act::Undo)>"Undo"</button>
        </div>
        <div class="what">
            {move || part(link, |d| d.sort)().map(badge)}
            <h3>{part(link, |d| d.place.clone())}</h3>
            {state}
        </div>
        <div class="was">
            <h4 class="label">"− In the subtitles now"</h4>
            <p class="line">{move || part(link, |d| d.original.clone())().map(|l| marked(&l, true))}</p>
        </div>
        // Its button, below, is the keyboard's way in.
        <div
            class="fixed"
            class:editable=editable
            on:mousedown=to_field
            on:click=move |_| {
                if untrack(editable) && !selecting() {
                    link.act(Act::Edit);
                }
            }
        >
            <h4 class="label">{fix}</h4>
            <Show
                when=move || edit.get()
                fallback=move || {
                    view! {
                        <p class="line">{move || part(link, |d| d.wording.clone())().map(|l| marked(&l, false))}</p>
                    }
                }
            >
                <Editor field/>
            </Show>
        </div>
        <div class="acts" on:click=to_list>
            <button title="e" disabled=move || !editable() on:click=on(Act::Edit)>
                "Edit Wording…"
            </button>
            <button title="x" disabled=move || edit.get() on:click=on(Act::Clear)>
                "Back to Undecided"
            </button>
        </div>
        {move || lines("banners", part(link, |d| d.banners.clone())())}
        {move || part(link, |d| d.mark.clone())().flatten().map(|mark| view! { <p>{mark}</p> })}
        {move || {
            let reason = part(link, |d| d.reason.clone())().filter(|reason| !reason.is_empty());
            reason.map(|reason| view! { <h4>"Why"</h4> <p>{reason}</p> })
        }}
        {move || {
            let (before, after) = part(link, |d| (d.before.clone(), d.after.clone()))()?;
            let any = !before.is_empty() || !after.is_empty();
            any.then(|| {
                view! {
                    <h4>"Around it"</h4>
                    <div class="around">
                        {lines("near", Some(before))}
                        <p>{part(link, |d| d.original.clone())().map(|l| marked(&l, true))}</p>
                        {lines("near", Some(after))}
                    </div>
                }
            })
        }}
        {move || part(link, |d| d.places.clone())().flatten().map(|at| view! { <p>{at}</p> })}
        {move || lines("of-track", part(link, |d| d.lines.clone())())}
        <details>
            <summary on:click=to_list>"Technical details"</summary>
            {move || lines("near", part(link, |d| d.technical.clone())())}
        </details>
    }
}

fn save(link: Link, field: Field) {
    if let Some(field) = field.get_untracked() {
        link.act(Act::Reword(field.value()));
    }
}

/// The wording being written, from the finding's as it was when the edit began. The browser asks before
/// the page is left with another.
#[component]
fn Editor(field: Field) -> impl IntoView {
    let link = expect_context::<Link>();
    let text = link.summary.with_untracked(|s| s.edit.clone());
    let text = text.map(|(_, text)| text).unwrap_or_default();
    let typed = RwSignal::new(text.clone());
    let begun = text.clone();
    let changed = Memo::new(move |_| typed.with(|typed| *typed != begun));
    Effect::new(move |_| {
        if changed.get() {
            // Only for as long: with one that is always there, a browser keeps the page out of its
            // back/forward cache.
            let asks = window_event_listener(leptos::ev::beforeunload, |leaving| {
                leaving.prevent_default();
            });
            on_cleanup(move || asks.remove());
        }
    });
    Effect::new(move |_| {
        if let Some(field) = field.get() {
            // Failing leaves the cursor where it is.
            let _ = field.focus();
        }
    });
    view! {
        <textarea
            node_ref=field
            aria-label="Your wording"
            rows="2"
            prop:value=text
            on:input=move |event| typed.set(event_target_value(&event))
            on:keydown=move |event: KeyboardEvent| {
                if composes(&event) {
                    return;
                }
                match event.key().as_str() {
                    "Enter" => {
                        event.prevent_default();
                        save(link, field);
                    }
                    "Escape" => link.act(Act::CancelEdit),
                    _ => {}
                }
            }
        ></textarea>
    }
}
