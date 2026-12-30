//! The page: what the worker says, shown, and what the person does, sent to it.

// A `Link` is passed as the handle it is: what the page keeps, as a click's handler, has to own it.
#![allow(clippy::large_types_passed_by_value)]

mod bar;
mod details;
mod dialogs;
mod dropdown;
mod findings;
mod foot;
mod keys;
mod link;
mod menu;
mod open;
mod row_style;
mod sidebar;
mod welcome;

use leptos::prelude::*;

use crate::look;
use bar::Bar;
use details::DetailPane;
use dialogs::Dialogs;
use findings::FindingsPane;
use foot::Foot;
use keys::keys;
use link::Link;
use menu::OpenMenu;
use open::Drops;
use row_style::RowsButton;
use sidebar::{Fold, Sidebar};
use welcome::Welcome;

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
                    <div class="heading">
                        <h2>{move || link.summary.with(look::heading)}</h2>
                        <RowsButton/>
                    </div>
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
