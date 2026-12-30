//! A button with a menu of its own: what it opens, closes and gives the keys to.

use leptos::prelude::*;
use web_sys::{EventTarget, HtmlElement, KeyboardEvent, MouseEvent};

use super::link::js;
use super::sidebar::is_in;

/// Which menu is open, by its ID: one at the most. It lies over the sidebar and the list.
#[derive(Clone, Copy)]
pub struct OpenMenu(RwSignal<Option<&'static str>>);

impl OpenMenu {
    pub fn new() -> OpenMenu {
        OpenMenu(RwSignal::new(None))
    }

    /// Whether any is open.
    pub fn is_open(self) -> bool {
        self.0.with_untracked(Option::is_some)
    }

    /// Closes the open one, and gives the focus back to its button.
    pub fn close(self) {
        if let Some(id) = self.0.get_untracked() {
            js::focus(&button_of(id));
            self.leave(id);
        }
    }

    fn is(self, id: &str) -> bool {
        self.0.get_untracked() == Some(id)
    }

    /// Opens the menu of `id`, with the focus on its first entry.
    fn open(self, id: &'static str) {
        self.0.set(Some(id));
        // An element that is not shown yet takes no focus.
        request_animation_frame(move || js::focus_entry(&menu_of(id), "Home"));
    }

    /// Closes the menu of `id`, with the focus left where it is or goes. Another's stays.
    fn leave(self, id: &str) {
        if self.is(id) {
            self.0.set(None);
        }
    }

    /// Closes the menu of `id` as a press goes beside it, for as long as its button is there. Nor does it
    /// stay open without that: the page's keys would wait for a menu that nobody sees.
    fn watch(self, id: &'static str) {
        let press = window_event_listener(leptos::ev::mousedown, move |press| {
            if !is_of(id, press.target()) {
                self.leave(id);
            }
        });
        on_cleanup(move || {
            press.remove();
            self.leave(id);
        });
    }
}

fn button_of(id: &str) -> String {
    format!("{id}-button")
}

fn menu_of(id: &str) -> String {
    format!("{id}-menu")
}

/// Whether `at` is in the menu of `id`, or is its button, which closes it itself.
fn is_of(id: &str, at: Option<EventTarget>) -> bool {
    is_in(at, &format!("#{id}-menu, #{id}-button"))
}

/// A button that says `words`, and the menu of `id` under it, whose entries are the `children`. The
/// button is off, and the menu closed, for as long as `off` has a reason. An empty one is not shown.
#[component]
pub fn Menu(
    id: &'static str,
    #[prop(into)] words: String,
    #[prop(into)] off: Signal<Option<&'static str>>,
    children: Children,
) -> impl IntoView {
    let menu = expect_context::<OpenMenu>();
    Effect::new(move |_| {
        if off.with(Option::is_some) {
            menu.leave(id);
        }
    });
    menu.watch(id);
    let shown = move || menu.0.get() == Some(id);
    let on_key = move |event: KeyboardEvent| {
        if event.ctrl_key() || event.meta_key() || event.alt_key() {
            return;
        }
        let key = event.key();
        match key.as_str() {
            "ArrowDown" if !menu.is(id) => menu.open(id),
            "ArrowDown" | "ArrowUp" | "Home" | "End" if menu.is(id) => {
                js::focus_entry(&menu_of(id), &key);
            }
            // Firefox's own find box, which would take the keys from the menu.
            "/" | "'" if menu.is(id) => {}
            // From the button it goes on to what is next in the page.
            "Tab" if menu.is(id) => return menu.close(),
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
                if to.is_some() && !is_of(id, to) {
                    menu.leave(id);
                }
            }
        >
            <button
                id=button_of(id)
                aria-haspopup="menu"
                aria-controls=menu_of(id)
                aria-expanded=move || shown().to_string()
                disabled=move || off.with(Option::is_some)
                title=move || off.get().filter(|why| !why.is_empty())
                on:click=move |_| if menu.is(id) { menu.close() } else { menu.open(id) }
            >
                {words}
                " "
                <span aria-hidden="true">"▾"</span>
            </button>
            <div
                id=menu_of(id)
                class="picks"
                role="menu"
                aria-labelledby=button_of(id)
                hidden=move || !shown()
                // One between the entries would take the focus out, and leave the menu open without it.
                on:mousedown=|press| press.prevent_default()
            >
                {children()}
            </div>
        </div>
    }
}

/// An entry of a menu, which closes that and does what `choose` does with the click. With `checked` it is
/// one of several of which one is in use, and says whether it is that.
#[component]
pub fn Entry(
    #[prop(into)] words: String,
    #[prop(optional, into)] checked: Option<Signal<bool>>,
    choose: impl Fn(MouseEvent) + 'static,
) -> impl IntoView {
    let menu = expect_context::<OpenMenu>();
    let title = words.clone();
    view! {
        <button
            role=if checked.is_some() { "menuitemradio" } else { "menuitem" }
            aria-checked=move || checked.map(|checked| checked.get().to_string())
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
            on:click=move |click| {
                menu.close();
                choose(click);
            }
        >
            // Not by a color, which the one under the mouse has too.
            {checked
                .map(|checked| {
                    view! {
                        <span class="check" aria-hidden="true">
                            {move || checked.get().then_some("✓")}
                        </span>
                    }
                })}
            {words}
        </button>
    }
}
