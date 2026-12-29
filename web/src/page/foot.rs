//! The bottom line, with review's questions and messages.

use leptos::prelude::*;

use super::link::Link;
use crate::msg::Act;

/// The bottom line: a question or a message, how far the scan is, and what its calls used.
#[component]
pub(super) fn Foot() -> impl IntoView {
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
