//! The settings: the LLM, what is asked of it, and the page's colors.

use leptos::prelude::*;
use subcheck_core::llm::JOBS;

use super::Frame;
use crate::msg::{Llm, Palette, Service, Settings};
use crate::page::link::Link;
use crate::setup::CLAUDE_MODEL;

#[component]
#[allow(clippy::too_many_lines)] // one field after another
pub(super) fn SettingsBox() -> impl IntoView {
    let link = expect_context::<Link>();
    let draft: RwSignal<Settings> = RwSignal::new(link.settings.get_untracked());
    let chosen = Memo::new(move |_| draft.with(|d| d.chosen));
    let access = move |of: fn(&crate::msg::Access) -> &String| {
        draft.with(|d| of(d.services.get(d.chosen)).clone())
    };
    let set = move |put: fn(&mut crate::msg::Access, String), text: String| {
        draft.update(|d| {
            let chosen = d.chosen;
            put(d.services.get_mut(chosen), text);
        });
    };
    let fault = move || draft.with(Settings::key_fault);
    let listed = move || {
        link.models.with(|models| match models {
            Some((which, Ok(names))) if *which == chosen.get() => names.clone(),
            _ if chosen.get() == Llm::Claude => {
                [CLAUDE_MODEL, "claude-sonnet-5-6", "claude-haiku-5-5"]
                    .map(String::from)
                    .to_vec()
            }
            _ => Vec::new(),
        })
    };
    let said = move || {
        link.models.with(|models| match models {
            Some((which, said)) if *which == chosen.get() => Some(match said {
                Ok(names) => match names.len() {
                    1 => "1 model, offered above.".into(),
                    n => format!("{n} models, offered above as you type."),
                },
                Err(why) => why.clone(),
            }),
            _ => None,
        })
    };
    let about = move || match chosen.get() {
        Llm::Claude => {
            "A key from platform.claude.com. An organization with a zero data retention \
             arrangement cannot use Claude here, whichever the model: the API refuses its calls \
             from a web page. It needs the subcheck command, or another service. If a safety \
             check turns lines down by mistake, another Claude model answers for them."
        }
        Llm::OpenAi => "A key from platform.openai.com.",
        Llm::OpenRouter => "A key from openrouter.ai.",
        Llm::Ollama => {
            "Start Ollama with OLLAMA_ORIGINS set to this page's address, or it refuses the page. \
             Safari does not let a page reach it."
        }
        Llm::Other => {
            "Any server with OpenAI's chat completions that allows requests from this page \
             (CORS): the address ends in /v1."
        }
    };
    view! {
        <Frame title="Settings">
            <form on:submit=move |event| {
                event.prevent_default();
                link.settle(draft.get_untracked());
                link.dialog.set(None);
            }>
                <label>
                    "LLM"
                    <select on:change=move |event| {
                        let at: usize = event_target_value(&event).parse().unwrap_or(0);
                        draft.update(|d| d.chosen = Llm::ALL[at]);
                    }>
                        {Llm::ALL
                            .into_iter()
                            .enumerate()
                            .map(|(i, llm)| view! {
                                <option value=i.to_string() selected=move || chosen.get() == llm>
                                    {llm.words()}
                                </option>
                            })
                            .collect_view()}
                    </select>
                </label>
                <Show when=move || chosen.get() == Llm::Other>
                    <label>
                        "Address"
                        <input
                            name="url"
                            type="url"
                            placeholder="http://localhost:8080/v1"
                            prop:value=move || access(|a| &a.url)
                            on:input=move |e| set(|a, v| a.url = v, event_target_value(&e))
                        />
                    </label>
                </Show>
                <Show when=move || chosen.get() != Llm::Ollama>
                    <label>
                        {move || if chosen.get().needs_key() {
                            "API key"
                        } else {
                            "API key, if it has one"
                        }}
                        <input
                            name="key"
                            type="password"
                            autocomplete="off"
                            prop:value=move || access(|a| &a.key)
                            on:input=move |e| set(|a, v| a.key = v, event_target_value(&e))
                        />
                    </label>
                    <Show when=move || fault().is_some()>
                        <p class="warning" role="alert">
                            {move || fault().map(|why| format!("Copy the key again: {why}."))}
                        </p>
                    </Show>
                </Show>
                <label>
                    "Model"
                    <input
                        name="model"
                        list="models"
                        autocomplete="off"
                        prop:value=move || access(|a| &a.model)
                        on:input=move |e| set(|a, v| a.model = v, event_target_value(&e))
                    />
                    <datalist id="models">
                        <For each=listed key=Clone::clone let:name>
                            <option value=name></option>
                        </For>
                    </datalist>
                </label>
                <button
                    type="button"
                    disabled=move || !link.ready.get()
                    on:click=move |_| {
                        let service: Service = draft.with_untracked(Settings::service);
                        link.list_models(service);
                    }
                >
                    "List Its Models"
                </button>
                <p role="status">{said}</p>
                <p class="about">{about}</p>
                <label>
                    "Subtitle languages, as three-letter codes"
                    <input
                        name="langs"
                        prop:value=move || draft.with(|d| d.langs.clone())
                        on:input=move |e| draft.update(|d| d.langs = event_target_value(&e))
                    />
                </label>
                <Show when=move || chosen.get() != Llm::Ollama>
                    <Number
                        words="Calls at once"
                        none=JOBS.to_string()
                        draft
                        of=|d| &mut d.jobs
                    />
                    <Number
                        words="Subtitle lines per call (chunk_lines), for a model that holds few"
                        none="as many as fit".to_string()
                        draft
                        of=|d| &mut d.lines
                    />
                </Show>
                <p class="about">
                    "The key is kept in this browser and sent to that LLM alone. Anyone who can \
                     use this browser can use it: give it a spending limit, and on a shared \
                     computer erase it when you are done."
                </p>
                <Colors draft/>
                <button class="main" type="submit" disabled=move || fault().is_some()>
                    "Save"
                </button>
            </form>
        </Frame>
    }
}

/// The palette, and a sample of the one picked: the page itself changes once it is saved.
#[component]
fn Colors(draft: RwSignal<Settings>) -> impl IntoView {
    let picked = Memo::new(move |_| draft.with(|d| d.palette));
    view! {
        <fieldset>
            <legend>"Colors"</legend>
            <label>
                "Palette"
                <select on:change=move |event| {
                    let palette = Palette::from(event_target_value(&event));
                    draft.update(|d| d.palette = palette);
                }>
                    {Palette::ALL
                        .into_iter()
                        .map(|palette| view! {
                            <option value=palette.key() selected=move || picked.get() == palette>
                                {palette.label()}
                            </option>
                        })
                        .collect_view()}
                </select>
            </label>
            <div
                class="sample"
                role="group"
                aria-label="Sample"
                data-palette=move || picked.get().key()
            >
                <div class="was">
                    <p class="label">"− In the subtitles now"</p>
                    <p class="line">
                        "We should " <mark class="out"><s>"of"</s></mark> " left before it got dark."
                    </p>
                </div>
                <div class="fixed">
                    <p class="label">"+ With the fix"</p>
                    <p class="line">
                        "We should " <mark><b>"have"</b></mark> " left before it got dark."
                    </p>
                </div>
                <p class="states">
                    <span class="tone-pending">"● To review"</span>
                    <span class="tone-accepted">"✓ Accepted"</span>
                    <span class="tone-rejected">"✕ Rejected"</span>
                    <span class="tone-mixed">"◐ Mixed"</span>
                </p>
            </div>
        </fieldset>
    }
}

/// A number that may be left out.
#[component]
fn Number(
    words: &'static str,
    none: String,
    draft: RwSignal<Settings>,
    of: fn(&mut Settings) -> &mut Option<usize>,
) -> impl IntoView {
    let start = draft.with_untracked(|d| *of(&mut d.clone()));
    view! {
        <label>
            {words}
            <input
                type="number"
                min="1"
                placeholder=none
                prop:value=start.map(|n| n.to_string()).unwrap_or_default()
                on:input=move |event| {
                    let n = event_target_value(&event).parse().ok().filter(|n| *n > 0);
                    draft.update(|d| *of(d) = n);
                }
            />
        </label>
    }
}
