//! The page before its first scan.

use leptos::prelude::*;

use super::dialogs::Dialog;
use super::link::Link;

/// What is seen before the first scan.
#[component]
pub(super) fn Welcome() -> impl IntoView {
    let link = expect_context::<Link>();
    view! {
        <article class="welcome">
            <h2>"Proofread the subtitles in your MKV files"</h2>
            <ol>
                <li>
                    <b>"Choose an LLM"</b>
                    " in Settings, with your own API key, or one that runs on your computer."
                </li>
                <li>
                    <b>"Open a folder"</b>
                    " of episodes, or drop one here. Only their subtitles are read, a few megabytes \
                     of each file."
                </li>
                <li>
                    <b>"Scan"</b>
                    ", then accept or reject each fix, and download the fixed subtitles."
                </li>
            </ol>
            <p>
                "Your videos stay on this computer, and so do your records and your key. The \
                 subtitle lines go straight from this browser to the LLM you choose, and nothing \
                 goes to this site."
            </p>
            <p>
                "Used subcheck before? "
                <button
                    class="link"
                    disabled=move || !link.ready.get()
                    on:click=move |_| link.dialog.set(Some(Dialog::Records))
                >
                    "Import Its Records"
                </button>
            </p>
        </article>
    }
}
