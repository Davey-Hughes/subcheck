//! The page's side of the worker: what it has said, as signals, and what it is asked.

use js_sys::{Array, Uint8Array};
use leptos::prelude::*;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::spawn_local;
use web_sys::{Event, File, MessageEvent, Worker, WorkerOptions, WorkerType};

use super::dialogs::Dialog;
use super::{SCAN_FIRST, WORDING_FIRST};
use crate::look::RowStyle;
use crate::msg::{
    Act, Ask, Detail, FileRow, Folder, Key, Llm, Opened, Replacing, Row, Service, Settings, Stake,
    Summary, Told, View, Waiting,
};

/// Where the settings are kept.
const SETTINGS: &str = "subcheck-settings";

/// Where the style of the list's rows is, by its key. Not in the settings: as those change, a Settings box
/// open in another tab closes, with what was typed there.
const ROWS: &str = "subcheck-rows";

/// How many of the files left out the page names.
const NAMED: usize = 3;

/// The models a service has, or why it did not say.
type Listed = (Llm, Result<Vec<String>, String>);

/// What the person's word is waited for ([`Told::AtStake`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    pub stakes: Vec<Stake>,
    pub waiting: Waiting,
}

/// The file chosen last to import.
struct Importing {
    /// Kept for when the person has to be asked first.
    file: File,
    /// The worker has it, and has not answered.
    runs: bool,
}

/// All the page shows, and the way to the worker. A handle: copies are of one page.
#[derive(Clone, Copy)]
pub struct Link {
    worker: StoredValue<Option<Worker>, LocalStorage>,
    pub ready: RwSignal<bool>,
    /// The database outlives the tab.
    pub kept: RwSignal<bool>,
    pub stopped: RwSignal<Option<String>>,
    /// The page's own message, until the next thing the person does.
    pub notice: RwSignal<Option<String>>,
    /// It is of something that failed.
    pub bad: RwSignal<bool>,
    pub opened: RwSignal<usize>,
    pub remembered: RwSignal<Vec<String>>,
    pub rows: RwSignal<Vec<Row>>,
    pub files: RwSignal<Vec<FileRow>>,
    pub folders: RwSignal<Vec<Folder>>,
    pub detail: RwSignal<Option<Detail>>,
    /// What the check of review's selected file said.
    pub logs: RwSignal<Vec<String>>,
    /// The path of the episode whose log stands in place of a finding, as the worker has it.
    pub episode: RwSignal<Option<String>>,
    pub summary: RwSignal<Summary>,
    pub settings: RwSignal<Settings>,
    pub row_style: RwSignal<RowStyle>,
    /// The models a service listed, or why it did not; `None` before it is asked.
    pub models: RwSignal<Option<Listed>>,
    /// The commands that put the fixes just saved in the MKVs.
    pub commands: RwSignal<Vec<String>>,
    /// The name of the file saved last.
    pub saved: RwSignal<Option<String>>,
    /// What to say of the files just opened, once the worker has them.
    opening: StoredValue<Option<String>>,
    importing: StoredValue<Option<Importing>, LocalStorage>,
    pub dialog: RwSignal<Option<Dialog>>,
}

impl Link {
    pub fn start() -> Link {
        let link = Link {
            worker: StoredValue::new_local(None),
            ready: RwSignal::new(false),
            kept: RwSignal::new(true),
            stopped: RwSignal::new(None),
            notice: RwSignal::new(None),
            bad: RwSignal::new(false),
            opened: RwSignal::new(0),
            remembered: RwSignal::new(Vec::new()),
            rows: RwSignal::new(Vec::new()),
            files: RwSignal::new(Vec::new()),
            folders: RwSignal::new(Vec::new()),
            detail: RwSignal::new(None),
            logs: RwSignal::new(Vec::new()),
            episode: RwSignal::new(None),
            summary: RwSignal::new(Summary::default()),
            settings: RwSignal::new(load().unwrap_or_default()),
            row_style: RwSignal::new(load_row_style()),
            models: RwSignal::new(None),
            commands: RwSignal::new(Vec::new()),
            saved: RwSignal::new(None),
            opening: StoredValue::new(None),
            importing: StoredValue::new_local(None),
            dialog: RwSignal::new(None),
        };
        match link.connect() {
            Ok(worker) => link.worker.set_value(Some(worker)),
            Err(e) => link.stop(&words(&e)),
        }
        spawn_local(async move { link.remembered.set(js::remembered().await) });
        link.follow_settings();
        link.follow_palette();
        link
    }

    /// Draws the page in the settings' palette, whichever way they come to change.
    fn follow_palette(self) {
        Effect::new(move |_| {
            let palette = self.settings.with(|s| s.palette);
            if let Some(root) = document().document_element() {
                // It fails only for a name that no attribute can have.
                let _ = root.set_attribute("data-palette", palette.key());
            }
        });
    }

    /// Takes over the settings another tab changed or erased: this one, saving what it still had,
    /// would write an erased key back.
    fn follow_settings(self) {
        let handle = window_event_listener(leptos::ev::storage, move |event| {
            // With no key, everything was cleared.
            if event.key().is_some_and(|key| key != SETTINGS) {
                return;
            }
            let settings = load().unwrap_or_default();
            self.ask_with(&Ask::Settings(Box::new(settings.clone())), None);
            self.settings.set(settings);
            // The box has a copy of its own.
            if self.dialog.get_untracked() == Some(Dialog::Settings) {
                self.dialog.set(None);
                self.say("Your settings were changed in another tab. Open them again here.".into());
            }
        });
        // It listens for as long as the page is there.
        std::mem::forget(handle);
    }

    fn connect(self) -> Result<Worker, JsValue> {
        let options = WorkerOptions::new();
        options.set_type(WorkerType::Module);
        let worker = Worker::new_with_options("start-worker.js", &options)?;
        let heard = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
            let parts: Array = event.data().unchecked_into();
            let text = parts.get(0).as_string().unwrap_or_default();
            match serde_json::from_str::<Told>(&text) {
                Ok(told) => self.hear(told, &parts.get(1)),
                Err(e) => self.stop(&format!("the worker said nonsense: {e}")),
            }
        });
        worker.set_onmessage(Some(heard.as_ref().unchecked_ref()));
        heard.forget();
        let broke = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            // A script that did not load is told by an event with no message.
            self.stop(&match said(&event) {
                // The memory a page can have is what runs out, and the same file fails again.
                Some(_) if self.import_runs() => {
                    "The import broke off: the file is probably too large for a web page. Reload \
                     the page to go on: your records are kept. To take the file in, use the \
                     subcheck program on your computer (subcheck import)."
                        .into()
                }
                Some(why) => {
                    format!("subcheck broke off ({why}). Reload the page: your records are kept.")
                }
                None => "A part of subcheck did not load. Check that you are online, then reload \
                         the page: your records are kept."
                    .into(),
            });
        });
        worker.set_onerror(Some(broke.as_ref().unchecked_ref()));
        broke.forget();
        Ok(worker)
    }

    fn stop(self, why: &str) {
        self.ready.set(false);
        // It can be of something under way, which nothing will end now.
        self.notice.set(None);
        self.stopped.set(Some(why.to_string()));
    }

    fn hear(self, told: Told, beside: &JsValue) {
        if matches!(
            told,
            Told::AtStake { .. } | Told::Imported(_) | Told::Failed(_)
        ) {
            self.importing.update_value(|importing| {
                if let Some(importing) = importing {
                    importing.runs = false;
                }
            });
        }
        match told {
            Told::Ready { kept } => {
                self.kept.set(kept);
                self.ready.set(true);
                self.ask(&Ask::Settings(Box::new(self.settings.get_untracked())));
            }
            Told::Stopped(why) => self.stop(&why),
            Told::Reset => {
                js::cancel_finding_press();
                self.rows.set(Vec::new());
                self.files.set(Vec::new());
            }
            Told::Views { views, episode } => batch(|| {
                for view in views {
                    self.show(view);
                }
                self.episode.set(episode);
            }),
            Told::Opened { files } => {
                self.opened.set(files);
                let open = match files {
                    1 => "1 file is open.".into(),
                    n => format!("{n} files are open."),
                };
                self.say(match self.opening.get_value() {
                    Some(more) if files == 0 => more,
                    Some(more) => format!("{open} {more}"),
                    None => open,
                });
            }
            Told::AtStake { stakes, waiting } => {
                let asked = Asked { stakes, waiting };
                self.notice.set(None);
                self.dialog.set(Some(Dialog::Replace(asked)));
            }
            Told::Erased { traces } => self.forget(traces),
            Told::Imported(imported) => {
                self.say(imported.words.clone());
                if !imported.left_out.is_empty() || !imported.warnings.is_empty() {
                    self.dialog.set(Some(Dialog::LeftOut(imported)));
                }
            }
            Told::Save { name } => {
                js::save(&name, beside.unchecked_ref::<Uint8Array>());
                self.saved.set(Some(name));
            }
            Told::Fixed { commands } => {
                self.commands.set(commands);
                self.dialog.set(Some(Dialog::Fixed));
            }
            Told::Models { which, names } => self.models.set(Some((which, names))),
            Told::Failed(why) => self.warn(why),
        }
    }

    fn show(self, view: View) {
        // The selection is an index into the rows as they are now, so those come first.
        if let Some(rows) = view.rows {
            self.rows.update(|now| rows.apply(now));
        }
        if let Some(files) = view.files {
            self.files.update(|now| files.apply(now));
        }
        if let Some(detail) = view.detail {
            self.detail.set(detail);
        }
        if let Some(logs) = view.logs {
            self.logs.set(logs);
        }
        if let Some(folders) = view.folders {
            self.folders.set(folders);
        }
        // With the wording or the scan at its end these hold no longer, and review may have said how
        // it ended.
        let over = self.notice.with_untracked(|n| match n.as_deref() {
            Some(WORDING_FIRST) => view.summary.edit.is_none(),
            Some(SCAN_FIRST) => !view.summary.busy,
            _ => false,
        });
        if over {
            self.notice.set(None);
        }
        self.summary.set(view.summary);
    }

    pub fn say(self, words: String) {
        self.notice.set(Some(words));
        self.bad.set(false);
    }

    /// Says what went wrong.
    fn warn(self, words: String) {
        self.notice.set(Some(words));
        self.bad.set(true);
    }

    /// Says why the browser refused something.
    pub fn failed(self, error: &JsValue) {
        self.warn(words(error));
    }

    /// Sends what the person asked for, which lets the page's own message go.
    pub fn ask(self, ask: &Ask) {
        self.notice.set(None);
        self.bad.set(false);
        self.ask_with(ask, None);
    }

    /// Sends `ask`, with `beside` for the worker to have a copy of.
    fn ask_with(self, ask: &Ask, beside: Option<&JsValue>) {
        let text = serde_json::to_string(ask).expect("what is asked is plain data");
        let parts = Array::of1(&text.into());
        if let Some(beside) = beside {
            parts.push(beside);
        }
        self.worker.with_value(|worker| {
            if let Some(worker) = worker
                && let Err(e) = worker.post_message(&parts)
            {
                self.failed(&e);
            }
        });
    }

    pub fn act(self, act: Act) {
        self.ask(&Ask::Act(act));
    }

    /// Whether a wording is being written.
    pub fn wording(self) -> bool {
        self.summary.with(|s| s.edit.is_some())
    }

    /// Why what would take its files or its review from a scan, or end a wording, is off.
    pub fn why_off(self) -> Option<&'static str> {
        if self.summary.with(|s| s.busy) {
            return Some(SCAN_FIRST);
        }
        self.wording().then_some(WORDING_FIRST)
    }

    /// Whether a wording is being written, which what the person has just done would end: they are
    /// told what comes first.
    pub fn held(self) -> bool {
        let writing = untrack(|| self.wording());
        if writing {
            self.say(WORDING_FIRST.into());
        }
        writing
    }

    /// The row review has selected.
    pub fn selected(self) -> Option<Key> {
        let at = self.summary.with(|s| s.selected)?;
        self.rows
            .with(|rows| rows.get(at).map(|row| row.key.clone()))
    }

    fn selected_file(self) -> Option<FileRow> {
        let at = self.summary.with(|s| s.file_selected)?;
        self.files.with(|files| files.get(at).cloned())
    }

    /// The episode whose log the details have. Review's selected file stays as the selected finding
    /// moves on, and beside a finding of another episode its log is out of place.
    pub fn logged(self) -> Option<FileRow> {
        let file = self.selected_file()?;
        let is_of = |d: &Detail| d.path == file.path || d.others.contains(&file.path);
        let shown = self.episode.with(Option::is_some)
            || self.detail.with(|d| d.as_ref().is_some_and(is_of));
        shown.then_some(file)
    }

    /// The path of the episode the details are of.
    pub fn marked(self) -> Option<String> {
        let logged = self.logged().map(|file| file.path);
        logged.or_else(|| self.detail.with(|d| d.as_ref().map(|d| d.path.clone())))
    }

    /// Opens what `js/page.js` found: the `files`, each a path and a `File`, with the `folders` they
    /// came in and the paths it `skipped`.
    pub fn open(self, found: &JsValue) {
        let list = |name: &str| -> Array {
            let list = js_sys::Reflect::get(found, &name.into());
            list.map(JsCast::unchecked_into).unwrap_or_default()
        };
        let texts = |name| -> Vec<String> {
            let list = list(name);
            list.iter().filter_map(|text| text.as_string()).collect()
        };
        let (folders, skipped) = (texts("folders"), texts("skipped"));
        let handles = Array::new();
        let mut files = Vec::new();
        for pair in list("files").iter() {
            let pair: Array = pair.unchecked_into();
            let file: File = pair.get(1).unchecked_into();
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // whole numbers
            files.push(Opened {
                path: pair.get(0).as_string().unwrap_or_default(),
                size: file.size() as u64,
                modified: file.last_modified() as i64,
            });
            handles.push(&file);
        }
        // Of what could not be read there is nothing to say but that.
        let unknown = folders.is_empty() && !skipped.is_empty();
        let none = (files.is_empty() && !unknown).then(|| match &folders[..] {
            [] => "There are no MKV files there.".to_string(),
            folders => format!("There are no MKV files in {}.", folders.join(", ")),
        });
        let unread = (!skipped.is_empty()).then(|| {
            let names: Vec<&str> = skipped.iter().map(|p| p.trim_start_matches('/')).collect();
            let shown = names[..names.len().min(NAMED)].join(", ");
            let rest = match names.len().saturating_sub(NAMED) {
                0 => String::new(),
                n => format!(" and {n} more"),
            };
            format!(
                "The browser could not read {shown}{rest}, so that is left out. Look whether it is \
                 still there, then open the folder again."
            )
        });
        let more: Vec<String> = [none, unread].into_iter().flatten().collect();
        self.opening
            .set_value((!more.is_empty()).then(|| more.join(" ")));
        // With no files too: the folder may have had some before.
        self.ask_with(&Ask::Open { files, folders }, Some(&handles));
    }

    /// Scans every opened file.
    pub fn scan(self, replacing: Replacing) {
        self.ask(&Ask::Scan(replacing));
    }

    pub fn recheck(self, path: String, replacing: Replacing) {
        self.ask(&Ask::Recheck { path, replacing });
    }

    /// Imports `file`, once the person agrees to what it would replace, if anything.
    pub fn import(self, file: File) {
        self.importing
            .set_value(Some(Importing { file, runs: false }));
        self.import_chosen(false);
    }

    /// The person has agreed to what the file chosen last replaces.
    pub fn import_and_replace(self) {
        self.import_chosen(true);
    }

    fn import_chosen(self, replace: bool) {
        self.importing.update_value(|importing| {
            if let Some(Importing { file, runs }) = importing {
                *runs = true;
                // It stands until the worker answers.
                self.say("Importing…".into());
                self.ask_with(&Ask::Import { replace }, Some(file));
            }
        });
    }

    fn import_runs(self) -> bool {
        self.importing
            .with_value(|importing| importing.as_ref().is_some_and(|i| i.runs))
    }

    pub fn list_models(self, service: Service) {
        self.models.set(None);
        self.ask(&Ask::Models(service));
    }

    /// Keeps `settings`, and scans by them from now on.
    pub fn settle(self, settings: Settings) {
        let text = serde_json::to_string(&settings).expect("settings are plain data");
        self.ask(&Ask::Settings(Box::new(settings.clone())));
        self.settings.set(settings);
        let kept = storage().is_some_and(|s| s.set_item(SETTINGS, &text).is_ok());
        if !kept {
            self.say("The browser would not keep the settings: they last until you leave.".into());
        }
    }

    /// Has the list draw its rows in `style`, and keeps that.
    pub fn draw_rows(self, style: RowStyle) {
        self.row_style.set(style);
        let kept = storage().is_some_and(|s| s.set_item(ROWS, style.key()).is_ok());
        if !kept {
            self.say("The browser would not keep the row style: it lasts until you leave.".into());
        }
    }

    /// Has the worker erase the records, and then the page what else the browser keeps for it
    /// ([`Told::Erased`]): the person is told of a refusal while everything is still there.
    pub fn erase(self) {
        self.ask(&Ask::Erase);
        // It stands until the worker answers, and so if it never does.
        self.say("Erasing…".into());
    }

    /// With `traces` the worker could not clear the space the records took.
    fn forget(self, traces: bool) {
        // A browser that gives the page no storage has kept nothing there.
        let kept = storage().is_some_and(|storage| {
            // Each is tried, whatever becomes of the other.
            let refused = [SETTINGS, ROWS].map(|key| storage.remove_item(key).is_err());
            refused.contains(&true)
        });
        self.settings.set(Settings::default());
        self.row_style.set(RowStyle::default());
        self.ask_with(&Ask::Settings(Box::default()), None);
        spawn_local(async move {
            let folders = js::forget_folders().await.is_err();
            if !folders {
                self.remembered.set(Vec::new());
            }
            let stays = [
                (traces, "traces of your records"),
                (kept, "your settings and keys"),
                (folders, "the names of the folders you opened"),
            ];
            let stays: Vec<&str> = stays.iter().filter(|s| s.0).map(|s| s.1).collect();
            if stays.is_empty() {
                self.say("Your records, settings and keys are erased from this browser.".into());
            } else {
                self.warn(format!(
                    "Not everything could be erased. The browser still has {}. Erase everything \
                     once more, or delete this site's data in your browser's settings.",
                    stays.join(" and ")
                ));
            }
        });
    }
}

fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok().flatten()
}

fn load() -> Option<Settings> {
    let text = storage()?.get_item(SETTINGS).ok().flatten()?;
    serde_json::from_str(&text).ok()
}

fn load_row_style() -> RowStyle {
    let key = storage().and_then(|storage| storage.get_item(ROWS).ok().flatten());
    key.map_or_else(RowStyle::default, |key| RowStyle::of_key(&key))
}

/// The message of an error, or of the event of one, if it has any.
fn said(error: &JsValue) -> Option<String> {
    let message = js_sys::Reflect::get(error, &"message".into()).ok()?;
    message.as_string().filter(|message| !message.is_empty())
}

/// An error's own words.
fn words(error: &JsValue) -> String {
    said(error).unwrap_or_else(|| format!("{error:?}"))
}

pub mod js {
    use js_sys::{Array, Promise, Uint8Array};
    use wasm_bindgen::prelude::*;
    use web_sys::{DragEvent, HtmlElement, HtmlInputElement};

    #[wasm_bindgen(module = "/js/page.js")]
    extern "C" {
        #[wasm_bindgen(js_name = remembersFolders)]
        pub fn remembers_folders() -> bool;
        #[wasm_bindgen(js_name = folderNames)]
        async fn folder_names() -> JsValue;
        #[wasm_bindgen(catch, js_name = forgetFolders)]
        pub async fn forget_folders() -> Result<JsValue, JsValue>;
        #[wasm_bindgen(catch, js_name = pickFolder)]
        pub async fn pick_folder() -> Result<JsValue, JsValue>;
        #[wasm_bindgen(catch, js_name = reopenFolder)]
        pub async fn reopen_folder(name: &str) -> Result<JsValue, JsValue>;
        #[wasm_bindgen(js_name = filesOfInput)]
        pub fn files_of_input(input: &HtmlInputElement) -> JsValue;
        #[wasm_bindgen(js_name = dropsHere)]
        pub fn drops_here(event: &DragEvent) -> bool;
        #[wasm_bindgen(js_name = filesOfDrop)]
        pub fn files_of_drop(event: &DragEvent) -> Promise;
        #[wasm_bindgen(js_name = keepRecords)]
        pub fn keep_records();
        pub fn save(name: &str, bytes: &Uint8Array);
        #[wasm_bindgen(catch)]
        pub async fn copy(text: &str) -> Result<JsValue, JsValue>;
        #[wasm_bindgen(js_name = isTyping)]
        pub fn is_typing() -> bool;
        #[wasm_bindgen(js_name = isOnButton)]
        pub fn is_on_button() -> bool;
        #[wasm_bindgen(js_name = showMarked)]
        pub fn show_marked(id: &str);
        #[wasm_bindgen(js_name = watchFindings)]
        pub fn watch_findings(list: &HtmlElement);
        #[wasm_bindgen(js_name = cancelFindingPress)]
        pub fn cancel_finding_press();
        pub fn focus(id: &str);
        #[wasm_bindgen(js_name = focusInPlace)]
        pub fn focus_in_place(id: &str);
        #[wasm_bindgen(js_name = focusInSight)]
        pub fn focus_in_sight(id: &str);
        #[wasm_bindgen(js_name = focusField)]
        pub fn focus_field(id: &str, list: &str, opens: bool);
        #[wasm_bindgen(js_name = focusEntry)]
        pub fn focus_entry(list: &str, key: &str);
        #[wasm_bindgen(js_name = showList)]
        pub fn show_list(id: &str);
        #[wasm_bindgen(js_name = focusChosen)]
        pub fn focus_chosen(id: &str);
    }

    /// The names of the folders opened before.
    pub async fn remembered() -> Vec<String> {
        let names: Array = folder_names().await.unchecked_into();
        names.iter().filter_map(|n| n.as_string()).collect()
    }
}
