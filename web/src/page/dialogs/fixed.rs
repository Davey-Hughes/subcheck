//! What to do with the fixed subtitles, once they are saved.

use leptos::prelude::*;
use wasm_bindgen_futures::spawn_local;

use super::Frame;
use crate::page::link::{Link, js};

#[component]
pub(super) fn FixedBox() -> impl IntoView {
    let link = expect_context::<Link>();
    let copied = RwSignal::new(false);
    let commands = move || link.commands.with(|c| c.join("\n\n"));
    view! {
        <Frame title="Your fixed subtitles are saved">
            <p>
                "A page cannot rewrite your MKV files. A player loads a subtitle file that lies \
                 beside a video and is named like it (E01.ass for E01.mkv), or you can put the \
                 tracks in the MKVs:"
            </p>
            <ul>
                <li>
                    "With subcheck on your computer: export your records here, then "
                    <code>"subcheck import FILE FOLDER"</code> " and "
                    <code>"subcheck apply"</code>
                    ", which checks its work and keeps the originals."
                </li>
                <li>
                    "With mkvmerge, in the folder you saved the subtitles to. Each path is as the \
                     browser gave it, so write where your file really is. A command leaves the video \
                     as it is and writes a new one beside it, .NAME.mkv.subcheck:"
                </li>
            </ul>
            <pre>{commands}</pre>
            <button on:click=move |_| {
                spawn_local(async move {
                    match js::copy(&commands()).await {
                        Ok(_) => copied.set(true),
                        Err(e) => link.failed(&e),
                    }
                });
            }>
                {move || if copied.get() { "Copied" } else { "Copy" }}
            </button>
        </Frame>
    }
}
