//! The settings: the LLM, what is asked of it, and the page's colors.

use leptos::prelude::*;
use subcheck_core::llm::JOBS;

use super::Frame;
use crate::msg::{Llm, Palette, Service, Settings};
use crate::page::dropdown::{Dropdown, Suggestions};
use crate::page::link::{Draft, Link};
use crate::setup::CLAUDE_MODEL;
use crate::setup::merge::Field;

#[component]
pub(super) fn SettingsBox() -> impl IntoView {
    let link = expect_context::<Link>();
    let edit = link.start_draft();
    // A key just pasted is not to go with a stray click.
    let unchanged = Signal::derive(move || edit.unchanged());
    view! {
        <Frame title="Settings" lets_go=unchanged>
            <Show when=move || edit.loaded() fallback=|| view! { <p role="status">"Opening settings…"</p> }>
                <SettingsForm link edit/>
            </Show>
        </Frame>
    }
}

#[component]
#[allow(clippy::too_many_lines)] // one field after another
fn SettingsForm(link: Link, edit: Draft) -> impl IntoView {
    let draft = edit.values;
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
        Llm::Claude => "A key from platform.claude.com.",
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
            <form on:submit=move |event| {
                event.prevent_default();
                if fault().is_none() {
                    link.save_draft(edit);
                }
            }>
                <Dropdown
                    id="llm"
                    words="LLM"
                    entries=Llm::ALL.map(|llm| (llm, llm.words())).to_vec()
                    chosen
                    choose=move |llm| draft.update(|d| d.chosen = llm)
                />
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
                <p class="about">{about}</p>
                <Suggestions
                    id="model"
                    words="Model"
                    list_words="Models"
                    names=Signal::derive(listed)
                    value=Signal::derive(move || access(|a| &a.model))
                    put=move |text| set(|a, v| a.model = v, text)
                />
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
                // Over the fields for a scan: the whole group is then in sight as the box opens, in all but
                // a low window, and the list of palettes leaves the box as it is.
                <Colors draft/>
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
                        get=|d| d.jobs
                        of=|d| &mut d.jobs
                    />
                    <Number
                        words="Subtitle lines per call (chunk_lines), for a model that holds few"
                        none="as many as fit".to_string()
                        draft
                        get=|d| d.lines
                        of=|d| &mut d.lines
                    />
                </Show>
                // Not with the note on the key: over Colors, it would push the sample out of a low window.
                <Show when=move || chosen.get() == Llm::Claude>
                    <p class="about">
                        "An organization with a zero data retention arrangement cannot use Claude here, \
                         whichever the model: the API refuses its calls from a web page. It needs the \
                         subcheck command, or another service. If a safety check turns lines down by \
                         mistake, another Claude model answers for them."
                    </p>
                </Show>
                <p class="about">
                    "The key is kept in this browser and sent to that LLM alone. Anyone who can \
                     use this browser can use it: give it a spending limit, and on a shared \
                     computer erase it when you are done."
                </p>
                <Conflicts edit/>
                <Show when=move || edit.retry.get()>
                    <p class="warning" role="alert">
                        {move || if edit.needs_reopen() {
                            "This draft’s starting settings could not be verified. Review your changes, \
                             then close and reopen Settings and enter them again."
                        } else if edit.lifetime_unknown() {
                            "This draft’s lifetime could not be verified. Review your changes before \
                             reloading the page to start a new draft."
                        } else {
                            "The saved settings could not be verified. Save again to retry."
                        }}
                    </p>
                </Show>
                <button class="main" type="submit"
                    disabled=move || fault().is_some() || edit.pending.get() || !edit.conflicts().is_empty()
                >
                    "Save"
                </button>
            </form>
    }
}

#[component]
fn Conflicts(edit: Draft) -> impl IntoView {
    view! {
        {move || {
            let fields = edit.conflicts();
            (!fields.is_empty()).then(|| view! {
                <p role="status">"These settings changed in another tab. Choose each value, then Save again."</p>
                {fields.into_iter().map(|field| view! {
                    <fieldset>
                        <legend>{field_name(field)}</legend>
                        <div class="acts">
                            <button type="button" on:click=move |_| edit.resolve(field, false)>"Keep mine"</button>
                            <button type="button" on:click=move |_| edit.resolve(field, true)>"Use saved"</button>
                        </div>
                    </fieldset>
                }).collect_view()}
            })
        }}
    }
}

fn field_name(field: Field) -> String {
    match field {
        Field::Chosen => "LLM".into(),
        Field::Langs => "Subtitle languages".into(),
        Field::Jobs => "Calls at once".into(),
        Field::Lines => "Subtitle lines per call".into(),
        Field::Palette => "Palette".into(),
        Field::Model(llm) => format!("{} model", llm.words()),
        Field::Access(Llm::Other) => format!("{} address and API key", Llm::Other.words()),
        Field::Access(llm) => format!("{} API key", llm.words()),
    }
}

/// The palette, over a sample of the one that the open list has marked, else of the one picked: the
/// page itself changes once it is saved. The list opens away from the sample, which it would cover.
#[component]
fn Colors(draft: RwSignal<Settings>) -> impl IntoView {
    let picked = Memo::new(move |_| draft.with(|d| d.palette));
    let marked = RwSignal::new(None);
    view! {
        <fieldset>
            <legend>"Colors"</legend>
            <Dropdown
                id="palette"
                words="Palette"
                entries=Palette::ALL.map(|palette| (palette, palette.label())).to_vec()
                chosen=picked
                choose=move |palette| draft.update(|d| d.palette = palette)
                marked
                upward=true
            />
            <div
                class="sample"
                role="group"
                aria-label="Sample"
                data-palette=move || marked.get().unwrap_or_else(|| picked.get()).key()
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
    get: fn(&Settings) -> Option<usize>,
    of: fn(&mut Settings) -> &mut Option<usize>,
) -> impl IntoView {
    let value = Memo::new(move |_| draft.with(get));
    view! {
        <label>
            {words}
            <input
                type="number"
                min="1"
                placeholder=none
                prop:value=move || value.get().map(|n| n.to_string()).unwrap_or_default()
                on:input=move |event| {
                    let n = event_target_value(&event).parse().ok().filter(|n| *n > 0);
                    draft.update(|d| *of(d) = n);
                }
            />
        </label>
    }
}
