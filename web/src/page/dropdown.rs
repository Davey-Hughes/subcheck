//! Dropdowns of the page's own, for the boxes over it: a browser's own does not tell which of its entries
//! the mouse is on.

use leptos::prelude::*;
use web_sys::{EventTarget, FocusEvent, HtmlElement, KeyboardEvent};

use super::keys::composes;
use super::link::js;
use super::sidebar::is_in;

/// Which dropdown of a box has its list open, by its ID: one at the most.
#[derive(Clone, Copy)]
pub struct OpenList(RwSignal<Option<&'static str>>);

impl OpenList {
    pub fn new() -> OpenList {
        OpenList(RwSignal::new(None))
    }

    fn is(self, id: &str) -> bool {
        self.0.get() == Some(id)
    }

    /// Closes the list of `id`, with the focus left where it is or goes. Another's stays: one can open
    /// while `id` still has the focus, and takes it only then. There may be none to close, in a box that
    /// has gone from the page.
    fn leave(self, id: &str) {
        if self.0.try_get_untracked().flatten() == Some(id) {
            self.0.set(None);
        }
    }

    /// Closes the list of `id` as the focus has `left` for elsewhere: open, it would lie over what has
    /// that. It goes nowhere as the person turns to another window, and comes back.
    fn left_for(self, id: &str, left: &FocusEvent) {
        let to = left.related_target();
        if to.is_some() && !is_in(to, &format!("#{id}")) {
            self.leave(id);
        }
    }

    /// Closes the open list if `press` is beside it, and says whether it did. The box asks before it
    /// takes the press as its own.
    pub fn left_by(self, press: Option<EventTarget>) -> bool {
        let Some(id) = self.0.get_untracked() else {
            return false;
        };
        let left = !is_in(press, &format!("#{id}"));
        if left {
            self.leave(id);
        }
        left
    }
}

/// A button with what is chosen, and the list of what can be: under it, or over it if it opens `upward`,
/// for a field whose entries show what they do in what is below it. `marked` has the entry that Enter would
/// take while the list is open, and nothing once it is closed.
#[component]
#[allow(clippy::too_many_lines)] // the button, its keys and its list
pub fn Dropdown<T>(
    id: &'static str,
    words: &'static str,
    entries: Vec<(T, &'static str)>,
    #[prop(into)] chosen: Signal<T>,
    choose: impl Fn(T) + Copy + 'static,
    #[prop(default = RwSignal::new(None))] marked: RwSignal<Option<T>>,
    #[prop(optional)] upward: bool,
) -> impl IntoView
where
    T: Copy + PartialEq + Send + Sync + 'static,
{
    let open_list = expect_context::<OpenList>();
    let is_open = move || open_list.is(id);
    let [label, button, list] = ["label", "button", "list"].map(|part| format!("{id}-{part}"));
    let ids = StoredValue::new((button.clone(), list.clone()));
    let open = move || {
        open_list.0.set(Some(id));
        let list = ids.with_value(|(_, list)| list.clone());
        // An element that is not shown yet takes no focus.
        request_animation_frame(move || {
            js::show_list(&list);
            js::focus_chosen(&list);
        });
    };
    // The focus goes back to the button, from which Tab then goes on. The box is not scrolled to a button
    // that is partly over its edge, or it would jump.
    let close = move || {
        ids.with_value(|(button, _)| js::focus_in_sight(button));
        open_list.leave(id);
    };
    // Tab only passes the button, and the browser scrolls to where it goes.
    let pass = move || {
        ids.with_value(|(button, _)| js::focus_in_place(button));
        open_list.leave(id);
    };
    Effect::new(move |_| {
        if !is_open() {
            marked.set(None);
        }
    });
    let on_key = move |event: KeyboardEvent| {
        if event.ctrl_key() || event.meta_key() || event.alt_key() {
            return;
        }
        let key = event.key();
        match (untrack(is_open), key.as_str()) {
            (false, "ArrowDown" | "ArrowUp") => open(),
            (true, "Tab") => return pass(),
            // The box over the page, which Esc closes too, hears of it only where nobody has taken it.
            (true, "Escape") => close(),
            (true, "ArrowDown" | "ArrowUp" | "Home" | "End") => {
                ids.with_value(|(_, list)| js::focus_entry(list, &key));
            }
            // A letter goes to an entry that starts with it. The space presses the one it is on.
            (true, letter) if letter != " " && letter.chars().count() == 1 => {
                ids.with_value(|(_, list)| js::focus_entry(list, &key));
            }
            _ => return,
        }
        event.prevent_default();
    };
    let said = {
        let entries = entries.clone();
        move || {
            let chosen = chosen.get();
            entries.iter().find(|e| e.0 == chosen).map(|e| e.1)
        }
    };
    let entries = entries
        .into_iter()
        .map(|(value, words)| {
            view! {
                <button
                    type="button"
                    role="option"
                    class="pick"
                    tabindex="-1"
                    aria-selected=move || (chosen.get() == value).to_string()
                    on:focus=move |_| marked.set(Some(value))
                    // As in the menu of Open…: not of an entry that comes under a mouse at rest.
                    on:mousemove=move |event| {
                        // Failing leaves the focus where it is.
                        let _ = event_target::<HtmlElement>(&event).focus();
                    }
                    on:click=move |_| {
                        close();
                        choose(value);
                    }
                >
                    {words}
                </button>
            }
        })
        .collect_view();
    // Not a `label`, which would name the button by itself alone, without what is chosen.
    view! {
        <div class="field">
            <span id=label.clone()>{words}</span>
            <div
                id=id
                class="dropdown"
                on:keydown=on_key
                on:focusout=move |left| open_list.left_for(id, &left)
            >
                <button
                    id=button.clone()
                    type="button"
                    aria-haspopup="listbox"
                    aria-controls=list.clone()
                    aria-expanded=move || is_open().to_string()
                    aria-labelledby=format!("{label} {button}")
                    on:click=move |_| if untrack(is_open) { close() } else { open() }
                >
                    {said}
                    <span aria-hidden="true">"▾"</span>
                </button>
                <Picks id=list words shown=Signal::derive(is_open) upward>
                    {entries}
                </Picks>
            </div>
        </div>
    }
}

/// A field of free text, and under it those of `names` that hold what is typed. The focus stays in the
/// field, so that the entry that Enter would take is marked by a class of its own. Assistive technology
/// can give an entry the focus, which goes back to the field with the next thing done.
#[component]
#[allow(clippy::too_many_lines)] // the field, its keys and its list
pub fn Suggestions(
    id: &'static str,
    words: &'static str,
    /// What the list is called: with the field's own words it would be taken for that.
    list_words: &'static str,
    #[prop(into)] names: Signal<Vec<String>>,
    #[prop(into)] value: Signal<String>,
    put: impl Fn(String) + Copy + Send + 'static,
) -> impl IntoView {
    let open_list = expect_context::<OpenList>();
    let list = format!("{id}-list");
    let list_id = StoredValue::new(list.clone());
    let entry_id = move |at: usize| list_id.with_value(|list| format!("{list}-{at}"));
    // What the names have to hold: nothing, for all of them, until something is typed.
    let typed = RwSignal::new(String::new());
    // Each with its place among all the names, by which the marked one is told.
    let fitting = Memo::new(move |_| {
        let typed = typed.get();
        names.with(|names| {
            let fits = |(_, name): &(usize, &String)| name.to_lowercase().contains(&typed);
            let fitting = names.iter().enumerate().filter(fits);
            fitting
                .map(|(at, name)| (at, name.clone()))
                .collect::<Vec<_>>()
        })
    });
    let marked = RwSignal::new(None::<usize>);
    let shown = Memo::new(move |_| open_list.is(id) && !fitting.with(Vec::is_empty));
    Effect::new(move |_| {
        // A place is of the names it was marked among.
        fitting.track();
        marked.set(None);
        // The names can change under an open list, and none of them fit any more.
        if !shown.get() {
            open_list.leave(id);
        }
    });
    let field = format!("{id}-field");
    let field_id = StoredValue::new(field.clone());
    // Whether the field takes the focus is for `js/page.js` alone to say.
    let to_field = move |opens: bool| {
        field_id.with_value(|field| list_id.with_value(|list| js::focus_field(field, list, opens)));
    };
    let open = move |text: &str| {
        typed.set(text.to_lowercase());
        marked.set(None);
        // With nothing to show, Esc and a press beside the box are for the box.
        if fitting.with_untracked(Vec::is_empty) {
            return open_list.leave(id);
        }
        // The keys and the end of the focus are heard only where the focus is, and a click by assistive
        // technology may not give the field that.
        to_field(true);
        open_list.0.set(Some(id));
        let list = list_id.get_value();
        request_animation_frame(move || js::show_list(&list));
    };
    let close = move || {
        to_field(false);
        open_list.leave(id);
    };
    let take = move |name: String| {
        put(name);
        close();
    };
    let step = move |down: bool| {
        to_field(false);
        let now = marked.get_untracked();
        marked.set(fitting.with_untracked(|fitting| stepped(fitting, now, down)));
        list_id.with_value(|list| js::show_marked(list));
    };
    let marked_name = move || {
        let at = marked.get_untracked()?;
        names.with_untracked(|names| names.get(at).cloned())
    };
    let on_key = move |event: KeyboardEvent| {
        if composes(&event) {
            return;
        }
        if event.ctrl_key() || event.meta_key() || event.alt_key() {
            return;
        }
        match (shown.get_untracked(), event.key().as_str()) {
            (false, "ArrowDown") => open(""),
            (true, key @ ("ArrowDown" | "ArrowUp")) => step(key == "ArrowDown"),
            // With none marked it sends the form, as in any field.
            (true, "Enter") => match marked_name() {
                Some(name) => take(name),
                None => return,
            },
            (true, "Escape") => close(),
            // From an entry too it goes on to what is after the field.
            (true, "Tab") => return close(),
            _ => return,
        }
        event.prevent_default();
    };
    view! {
        <div
            id=id
            class="dropdown"
            on:keydown=on_key
            on:focusout=move |left| open_list.left_for(id, &left)
        >
            // A press on its words would take the focus from the field, whose keys are the open list's.
            <label on:mousedown=move |press| {
                if shown.get_untracked() && press.target() == press.current_target() {
                    press.prevent_default();
                }
            }>
                {words}
                <input
                    id=field
                    name=id
                    role="combobox"
                    autocomplete="off"
                    aria-autocomplete="list"
                    aria-controls=list.clone()
                    aria-expanded=move || shown.get().to_string()
                    aria-activedescendant=move || {
                        marked.get().filter(|_| shown.get()).map(entry_id)
                    }
                    prop:value=value
                    on:input=move |event| {
                        let text = event_target_value(&event);
                        open(&text);
                        put(text);
                    }
                    on:click=move |_| {
                        if !shown.get_untracked() {
                            open("");
                        }
                    }
                />
            </label>
            <Picks id=list words=list_words shown>
                <For each=move || fitting.get() key=Clone::clone let((at, name))>
                    <button
                        id=entry_id(at)
                        type="button"
                        role="option"
                        class="pick"
                        class:marked=move || marked.get() == Some(at)
                        tabindex="-1"
                        aria-selected=move || (marked.get() == Some(at)).to_string()
                        title=name.clone()
                        on:mousemove=move |_| {
                            if marked.get_untracked() != Some(at) {
                                to_field(false);
                                marked.set(Some(at));
                            }
                        }
                        on:focus=move |_| marked.set(Some(at))
                        on:click={
                            let name = name.clone();
                            move |_| take(name.clone())
                        }
                    >
                        {name.clone()}
                    </button>
                </For>
            </Picks>
        </div>
    }
}

/// The place of the entry after the one at `now`, or before it, past the ends too; with none marked, of
/// the first or the last.
fn stepped(fitting: &[(usize, String)], now: Option<usize>, down: bool) -> Option<usize> {
    let mut places = fitting.iter().map(|entry| entry.0);
    let at = now.and_then(|now| places.clone().position(|place| place == now));
    let next = match (at, down) {
        (Some(at), true) => places.nth(at + 1),
        (Some(at), false) => at.checked_sub(1).and_then(|before| places.nth(before)),
        (None, _) => None,
    };
    let end = if down {
        fitting.first()
    } else {
        fitting.last()
    };
    next.or(end.map(|entry| entry.0))
}

/// The list under a dropdown's button or field, or over it if `upward`, for as long as it is `shown`.
#[component]
fn Picks(
    id: String,
    words: &'static str,
    #[prop(into)] shown: Signal<bool>,
    #[prop(optional)] upward: bool,
    children: Children,
) -> impl IntoView {
    view! {
        <div class="under" class:upward=upward hidden=move || !shown.get()>
            <div
                id=id
                class="picks"
                role="listbox"
                aria-label=words
                // Tab stops at what scrolls, unless it is told not to.
                tabindex="-1"
                // One between the entries would take the focus out, and leave the list without it.
                on:mousedown=|press| press.prevent_default()
            >
                {children()}
            </div>
        </div>
    }
}
