//! The button with which the person chooses how the list draws its rows.

use leptos::prelude::*;

use super::WORDING_FIRST;
use super::findings::keys_to_list;
use super::link::Link;
use super::menu::{Entry, Menu};
use crate::look::RowStyle;

#[component]
pub fn RowsButton() -> impl IntoView {
    let link = expect_context::<Link>();
    // The list waits for a wording being written, and so does what draws it anew.
    let off = Signal::derive(move || link.wording().then_some(WORDING_FIRST));
    let entries = move || {
        RowStyle::ALL.map(|style| {
            let checked = Signal::derive(move || link.row_style.get() == style);
            view! {
                <Entry
                    words=style.label()
                    checked
                    choose=move |click| {
                        link.draw_rows(style);
                        keys_to_list(link, &click);
                    }
                />
            }
        })
    };
    view! {
        <Menu id="rows" words="Rows" off>
            {entries()}
        </Menu>
    }
}
