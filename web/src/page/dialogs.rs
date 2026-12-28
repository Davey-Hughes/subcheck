//! What opens over the page: the settings, the records, the fixes just saved, and the keys.

use leptos::prelude::*;
use subcheck_core::llm::JOBS;
use wasm_bindgen_futures::spawn_local;
use web_sys::HtmlInputElement;

use super::link::{Asked, Link, js};
use crate::look;
use crate::msg::{Ask, Imported, Llm, Palette, Replacing, Service, Settings, Waiting};
use crate::setup::CLAUDE_MODEL;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dialog {
    Settings,
    Records,
    Fixed,
    Keys,
    /// A scan or an import would replace decisions.
    Replace(Asked),
    /// An import left records out.
    LeftOut(Imported),
}

#[component]
pub fn Dialogs() -> impl IntoView {
    let link = expect_context::<Link>();
    move || {
        link.dialog.get().map(|dialog| match dialog {
            Dialog::Settings => view! { <SettingsBox/> }.into_any(),
            Dialog::Records => view! { <RecordsBox/> }.into_any(),
            Dialog::Fixed => view! { <FixedBox/> }.into_any(),
            Dialog::Keys => view! { <KeysBox/> }.into_any(),
            Dialog::Replace(asked) => view! { <ReplaceBox asked/> }.into_any(),
            Dialog::LeftOut(imported) => view! { <LeftOutBox imported/> }.into_any(),
        })
    }
}

/// A box over the page, closed by its button or Esc. `about` has the IDs of what is read out with its
/// title when it opens: the focus goes past them, to a button.
#[component]
fn Frame(
    title: &'static str,
    #[prop(optional)] about: Option<&'static str>,
    children: Children,
) -> impl IntoView {
    let link = expect_context::<Link>();
    let node = NodeRef::<leptos::html::Dialog>::new();
    Effect::new(move |_| {
        if let Some(node) = node.get() {
            // It fails only for a box that is open already.
            let _ = node.show_modal();
        }
    });
    view! {
        <dialog
            node_ref=node
            aria-label=title
            aria-describedby=about
            on:close=move |_| link.dialog.set(None)
        >
            <h2>{title}</h2>
            <button
                class="close"
                aria-label="Close"
                on:click=move |_| link.dialog.set(None)
            >
                "×"
            </button>
            {children()}
        </dialog>
    }
}

#[component]
fn SettingsBox() -> impl IntoView {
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
                <Colours draft/>
                <button class="main" type="submit" disabled=move || fault().is_some()>
                    "Save"
                </button>
            </form>
        </Frame>
    }
}

/// The palette, and a sample of the one picked: the page itself changes once it is saved.
#[component]
fn Colours(draft: RwSignal<Settings>) -> impl IntoView {
    let picked = Memo::new(move |_| draft.with(|d| d.palette));
    view! {
        <fieldset>
            <legend>"Colours"</legend>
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

#[component]
fn RecordsBox() -> impl IntoView {
    let link = expect_context::<Link>();
    let input = NodeRef::<leptos::html::Input>::new();
    let sure = RwSignal::new(false);
    let ready = move || link.ready.get();
    let busy = move || link.summary.with(|s| s.busy);
    let wording = move || link.wording();
    view! {
        <Frame title="Records">
            <p>
                "Your scans, their findings and your decisions, in one file that every subcheck \
                 reads: this page in another browser, and the program with "
                <code>"subcheck import"</code>
                ". "
                <code>"subcheck export"</code>
                " writes one for this page."
            </p>
            <div class="acts">
                <button
                    disabled=move || !ready()
                    on:click=move |_| {
                        link.ask(&Ask::Export);
                        link.dialog.set(None);
                    }
                >
                    "Export"
                </button>
                <button
                    disabled=move || !ready() || busy() || wording()
                    on:click=move |_| {
                        if let Some(input) = input.get() {
                            input.click();
                        }
                    }
                >
                    "Import"
                </button>
                <input
                    node_ref=input
                    id="import"
                    type="file"
                    accept=".db"
                    hidden
                    on:change=move |event| {
                        let input: HtmlInputElement = event_target(&event);
                        if let Some(file) = input.files().and_then(|files| files.get(0)) {
                            link.import(file);
                            link.dialog.set(None);
                        }
                    }
                />
            </div>
            <p class="about">
                "An import adds to what is here. Where both have a decision on a finding, the \
                 later one counts. If it would put other findings in the place of ones you have \
                 decided, you are asked first."
            </p>
            <Show when=wording>
                <p class="warning">
                    "You can import once you have accepted or cancelled the wording you are writing."
                </p>
            </Show>
            <Show when=busy>
                <p class="warning">
                    "You can import and erase once the scan has ended. To end it now, close this \
                     box and press Cancel."
                </p>
            </Show>
            <Show
                when=move || sure.get()
                fallback=move || view! {
                    <button
                        class="no"
                        disabled=move || !ready() || busy()
                        on:click=move |_| sure.set(true)
                    >
                        "Erase Everything"
                    </button>
                }
            >
                <p class="warning">
                    "This forgets every scan and decision, your settings and your API keys in this \
                     browser. Your videos are not touched."
                </p>
                <button
                    class="no"
                    disabled=move || !ready() || busy()
                    on:click=move |_| {
                        link.erase();
                        link.dialog.set(None);
                    }
                >
                    "Erase It All"
                </button>
            </Show>
        </Frame>
    }
}

/// Asks before a scan or an import replaces decisions.
#[component]
fn ReplaceBox(asked: Asked) -> impl IntoView {
    let link = expect_context::<Link>();
    let Asked { stakes, waiting } = asked;
    let of_files = |n: usize| look::counted(n as u64, "file", "files");
    let files: usize = stakes.iter().map(|s| s.files).sum();
    let several = files > 1;
    let import = waiting == Waiting::Import;
    let others = match waiting {
        Waiting::Scan { others } => others,
        Waiting::Check(_) | Waiting::Import => 0,
    };
    // The choice that loses nothing has the focus, for an Enter pressed without a look.
    let leave = others > 0;
    link.saved.set(None);
    view! {
        <Frame title="Replace your decisions?" about="stakes-why stakes">
            <p id="stakes-why">
                {if import {
                    "The file you chose has other findings for videos you scanned here. Importing \
                     it replaces the findings here, with your decisions:"
                } else if several {
                    "These files have the names of files you scanned before, but they are not the \
                     same. Scanning them replaces the findings from before, with your decisions:"
                } else {
                    "This file has the name of one you scanned before, but it is not the same. \
                     Scanning it replaces the findings from before, with your decisions:"
                }}
            </p>
            <ul id="stakes">
                {stakes
                    .into_iter()
                    .map(|stake| {
                        let decisions = look::counted(stake.decisions as u64, "decision", "decisions");
                        let files = of_files(stake.files);
                        view! { <li><b>{stake.name}</b> {format!(": {decisions}, on {files}")}</li> }
                    })
                    .collect_view()}
            </ul>
            <p>"There are two ways this comes about:"</p>
            <ul>
                <li>
                    {if import {
                        "They are of another show, in a folder with the same name. Then you lose \
                         your decisions on the show you scanned here."
                    } else {
                        "It is another show, in a folder with the same name. Then you lose your \
                         decisions on the first show."
                    }}
                </li>
                <li>
                    {if import {
                        "They are of the same video, checked at another time: by another LLM, or \
                         before or after the file was changed. Then you keep the decisions on \
                         lines found in both, and these are the others."
                    } else {
                        "It is the same video, and the file was changed since, as when fixes were \
                         put in it. Then you keep the decisions on lines that are found again."
                    }}
                </li>
            </ul>
            <p>
                "To keep them all, export your records first. To have them back later, open the \
                 folder they are of and import that file. You are asked again if that would replace \
                 others."
            </p>
            <div class="acts">
                <button
                    type="button"
                    on:click=move |_| {
                        link.saved.set(None);
                        link.ask(&Ask::Export);
                    }
                >
                    "Export My Records"
                </button>
                <span role="status">
                    {move || {
                        let failed = link.notice.get().filter(|_| link.bad.get());
                        failed.or_else(|| link.saved.get().map(|name| format!("Saved as {name}.")))
                    }}
                </span>
            </div>
            <div class="acts choice">
                {leave.then(|| view! {
                    <button
                        class="main"
                        autofocus
                        on:click=move |_| {
                            link.dialog.set(None);
                            link.scan(Replacing::LeaveOut);
                        }
                    >
                        {if several { "Leave Them Out" } else { "Leave It Out" }}
                    </button>
                })}
                <button
                    class="no"
                    on:click=move |_| {
                        link.dialog.set(None);
                        match waiting.clone() {
                            Waiting::Scan { .. } => link.scan(Replacing::Replace),
                            Waiting::Check(path) => link.recheck(path, Replacing::Replace),
                            Waiting::Import => link.import_and_replace(),
                        }
                    }
                >
                    {if import { "Import and Replace" } else { "Scan and Replace" }}
                </button>
                <button autofocus=!leave on:click=move |_| link.dialog.set(None)>"Cancel"</button>
            </div>
            {leave.then(|| view! {
                <p class="about">
                    {format!(
                        "Left out, {} and the scan checks the other {}.",
                        if several { "they stay as they are" } else { "it stays as it is" },
                        if others == 1 { "file".into() } else { of_files(others) },
                    )}
                </p>
            })}
        </Frame>
    }
}

/// What an import did not take in, and what to do about it.
#[component]
fn LeftOutBox(imported: Imported) -> impl IntoView {
    view! {
        <Frame title="Left out of the import">
            <p>{imported.words}</p>
            {(!imported.left_out.is_empty()).then(|| view! {
                <p>"The records of these files did not come in:"</p>
                <ul class="long">
                    {imported
                        .left_out
                        .into_iter()
                        .map(|(path, why)| view! { <li><b>{path}</b> {format!(": {why}.")}</li> })
                        .collect_view()}
                </ul>
            })}
            {(!imported.warnings.is_empty()).then(|| view! {
                <p>"Some of what is open could not be read while looking for the files:"</p>
                <ul class="long">
                    {imported
                        .warnings
                        .into_iter()
                        .map(|warning| view! { <li>{warning}</li> })
                        .collect_view()}
                </ul>
            })}
        </Frame>
    }
}

#[component]
fn FixedBox() -> impl IntoView {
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

#[component]
fn KeysBox() -> impl IntoView {
    let keys = [
        ("j k ↓ ↑", "next, previous finding"),
        ("n p", "next, previous episode"),
        ("PgDn PgUp", "ten findings down, up"),
        ("g G Home End", "first, last finding"),
        ("Enter", "show or hide each episode of a row"),
        ("a", "accept"),
        ("r", "reject"),
        ("e", "edit wording"),
        ("x", "back to undecided"),
        ("u", "undo"),
        ("f", "all, to review, accepted, rejected"),
        ("/", "find; Shift+Enter finds back"),
        ("c", "check the episode again"),
        ("y n", "yes, no to a question"),
        (
            "Esc",
            "no to a question; leave a wording, the Find box, the sidebar or a menu",
        ),
        ("?", "keyboard shortcuts"),
    ];
    view! {
        <Frame title="Keyboard Shortcuts">
            <dl class="keys">
                {keys
                    .into_iter()
                    .map(|(key, does)| view! { <dt>{key}</dt> <dd>{does}</dd> })
                    .collect_view()}
            </dl>
        </Frame>
    }
}
