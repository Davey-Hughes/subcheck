//! The page's side of the worker: what it has said, as signals, and what it is asked.

use std::cell::Cell;
use std::rc::Rc;

use js_sys::{Array, Uint8Array};
use leptos::prelude::*;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::spawn_local;
use web_sys::{Event, File, MessageEvent, Worker, WorkerOptions, WorkerType};

use super::dialogs::Dialog;
use super::{SCAN_FIRST, WORDING_FIRST};
use crate::look::RowStyle;
use crate::msg::{
    Act, Ask, Detail, FileRow, Folder, Key, Llm, Opened, Palette, Replacing, Row, Service,
    Settings, Stake, Summary, Told, View, Waiting,
};

mod settings;
pub use settings::Draft;
pub(super) use settings::VERIFYING;

/// Row style has its own storage key and does not participate in Settings transactions.
const ROWS: &str = "subcheck-rows";

const SCAN_AGAIN: &str = "The open files changed. Click Scan again to check the files now open.";
const RECHECK_AGAIN: &str = "The open files changed. Choose Check Episode Again… to recheck.";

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
    declined_checks: StoredValue<u64>,
    pub settings: RwSignal<Settings>,
    /// The stored palette, for the page to show until there are settings to go by.
    early_palette: RwSignal<Option<Palette>>,
    active_draft: StoredValue<Option<Draft>>,
    settings_for_visit: StoredValue<Option<settings::VisitOnly>>,
    committed_settings: StoredValue<Option<settings::Baseline>>,
    observed_settings_epoch: StoredValue<Option<String>>,
    pending_settings: StoredValue<Option<Rc<settings::StorageChange>>, LocalStorage>,
    /// The check that waits for Settings, and whether an erase was seen meanwhile.
    settings_action_waits: StoredValue<Option<Rc<Cell<bool>>>, LocalStorage>,
    settings_worked: StoredValue<settings::Worked>,
    settings_erase_incomplete: StoredValue<bool>,
    /// The revision of an entry this tab removed without the fence being told.
    unfenced_erase: StoredValue<Option<String>>,
    pub(super) erasing: RwSignal<bool>,
    pub row_style: RwSignal<RowStyle>,
    /// The models a service listed, or why it did not; `None` before it is asked.
    pub models: RwSignal<Option<Listed>>,
    /// The commands that put the fixes just saved in the MKVs.
    pub commands: RwSignal<Vec<String>>,
    /// The name of the file saved last.
    pub saved: RwSignal<Option<String>>,
    /// What to say of the files just opened, once the worker has them.
    opening: StoredValue<Option<String>>,
    /// Changes as an Open is sent, even if its reply has the same file count.
    open_revision: StoredValue<u64>,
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
            declined_checks: StoredValue::new(0),
            settings: RwSignal::new(Settings::default()),
            early_palette: RwSignal::new(settings::stored_palette()),
            active_draft: StoredValue::new(None),
            settings_for_visit: StoredValue::new(None),
            committed_settings: StoredValue::new(None),
            observed_settings_epoch: StoredValue::new(None),
            pending_settings: StoredValue::new_local(None),
            settings_action_waits: StoredValue::new_local(None),
            settings_worked: StoredValue::new(settings::worked_at_start()),
            settings_erase_incomplete: StoredValue::new(false),
            unfenced_erase: StoredValue::new(None),
            erasing: RwSignal::new(false),
            row_style: RwSignal::new(load_row_style()),
            models: RwSignal::new(None),
            commands: RwSignal::new(Vec::new()),
            saved: RwSignal::new(None),
            opening: StoredValue::new(None),
            open_revision: StoredValue::new(0),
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
            let early = self.early_palette.get();
            let palette = early.unwrap_or_else(|| self.settings.with(|s| s.palette));
            if let Some(root) = document().document_element() {
                // It fails only for a name that no attribute can have.
                let _ = root.set_attribute("data-palette", palette.key());
            }
        });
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
                Some(why) if self.erasing.get_untracked() => format!(
                    "The erase broke off ({why}). Your records, settings and keys may still be \
                     here. Reload the page, then use Erase Everything again."
                ),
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
        self.erasing.set(false);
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
                spawn_local(async move {
                    let loaded = self.refresh_settings().await;
                    if self.stopped.get_untracked().is_none() {
                        if loaded.is_err_and(|error| !self.nothing_to_verify(error)) {
                            self.warn(settings::LOAD_RETRY.into());
                        }
                        self.ask_with(
                            &Ask::Settings(Box::new(self.settings.get_untracked())),
                            None,
                        );
                        self.ready.set(true);
                    }
                });
            }
            Told::Stopped(why) => {
                self.stop(&why);
                spawn_local(async move {
                    let _ = self.refresh_settings().await;
                });
            }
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
                let mut words = match self.opening.get_value() {
                    Some(more) if files == 0 => more,
                    Some(more) => format!("{open} {more}"),
                    None => open,
                };
                // Verification can finish before the worker acknowledges the Open.
                if let Some(retry) = self.notice.with_untracked(|notice| {
                    [SCAN_AGAIN, RECHECK_AGAIN]
                        .into_iter()
                        .find(|retry| notice.as_ref().is_some_and(|words| words.ends_with(retry)))
                }) {
                    words.push(' ');
                    words.push_str(retry);
                }
                self.say(words);
            }
            Told::AtStake { stakes, waiting } => self.ask_replace(stakes, waiting),
            Told::Erased { traces } => self.forget(traces),
            Told::EraseRefused(why) => {
                self.erasing.set(false);
                self.warn(why);
            }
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

    fn ask_replace(self, stakes: Vec<Stake>, waiting: Waiting) {
        if self.erasing.get_untracked() && waiting != Waiting::Import {
            return;
        }
        let still_open = match &waiting {
            Waiting::Scan { revision, .. } => self.files_still_open(*revision, SCAN_AGAIN),
            Waiting::Check { revision, .. } => self.files_still_open(*revision, RECHECK_AGAIN),
            Waiting::Import => true,
        };
        if still_open {
            self.notice.set(None);
            self.dialog
                .set(Some(Dialog::Replace(Asked { stakes, waiting })));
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
        if act == Act::Answer(true) {
            // Only recheck asks for confirmation on the web page.
            let revision = self.open_revision.get_value();
            let declined = self.declined_checks.get_value();
            let question = self
                .summary
                .with_untracked(|summary| summary.question.clone());
            self.with_fresh_settings(move || {
                if self.declined_checks.get_value() != declined {
                    return;
                }
                let still_open = self.files_still_open(revision, RECHECK_AGAIN);
                if self
                    .summary
                    .with_untracked(|summary| summary.question == question)
                {
                    if still_open {
                        self.ask(&Ask::Act(act));
                    } else {
                        self.ask_with(&Ask::Act(Act::Answer(false)), None);
                    }
                }
            });
        } else {
            if act.past_a_question() || act == Act::Answer(false) {
                // Discard a waiting recheck or Yes before the worker's answer reaches the page.
                self.declined_checks.update_value(|count| *count += 1);
            }
            self.ask(&Ask::Act(act));
        }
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
        self.open_revision.update_value(|revision| *revision += 1);
        self.ask_with(&Ask::Open { files, folders }, Some(&handles));
    }

    fn files_still_open(self, revision: u64, retry: &str) -> bool {
        if self.open_revision.get_value() == revision {
            return true;
        }
        self.say(retry.into());
        false
    }

    fn with_verified_files(
        self,
        revision: u64,
        retry: &'static str,
        action: impl FnOnce() + 'static,
    ) {
        if !self.files_still_open(revision, retry) {
            return;
        }
        self.with_fresh_settings(move || {
            if self.files_still_open(revision, retry) {
                action();
            }
        });
    }

    /// Scans every opened file.
    pub fn scan(self, replacing: Replacing) {
        if !self.erasing.get_untracked()
            && replacing == Replacing::Ask
            && self.settings.with_untracked(|s| s.missing().is_none())
        {
            // Ask while the browser still has the click: Firefox asks the person.
            js::keep_records();
        }
        self.scan_open(replacing, self.open_revision.get_value());
    }

    pub(super) fn scan_open(self, replacing: Replacing, revision: u64) {
        self.with_verified_files(revision, SCAN_AGAIN, move || {
            if self.settings.with_untracked(|s| s.missing().is_some()) {
                self.dialog.set(Some(Dialog::Settings));
            } else {
                self.ask(&Ask::Scan {
                    replacing,
                    revision,
                });
            }
        });
    }

    pub fn recheck(self, path: String, replacing: Replacing) {
        self.recheck_open(path, replacing, self.open_revision.get_value());
    }

    pub(super) fn recheck_open(self, path: String, replacing: Replacing, revision: u64) {
        let declined = self.declined_checks.get_value();
        self.with_verified_files(revision, RECHECK_AGAIN, move || {
            if self.declined_checks.get_value() == declined {
                self.ask(&Ask::Recheck {
                    path,
                    replacing,
                    revision,
                });
            }
        });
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
        if self.erasing.get_untracked() {
            return;
        }
        self.models.set(None);
        self.ask(&Ask::Models(service));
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
        if self.erasing.get_untracked() {
            return;
        }
        self.erasing.set(true);
        self.settings_action_waits.set_value(None);
        self.ask(&Ask::Erase);
    }

    /// With `traces` the worker could not clear the space the records took.
    fn forget(self, traces: bool) {
        spawn_local(async move {
            let settings = self.forget_settings().await;
            let rows_stay = storage().is_some_and(|s| s.remove_item(ROWS).is_err());
            self.row_style.set(RowStyle::default());
            let folders = js::forget_folders().await.is_err();
            if !folders {
                self.remembered.set(Vec::new());
            }
            let stays = [
                (traces, "traces of your records"),
                (
                    settings == settings::Left::Entry || rows_stay,
                    "your settings and keys",
                ),
                (folders, "the names of the folders you opened"),
            ];
            let stays: Vec<&str> = stays.iter().filter(|s| s.0).map(|s| s.1).collect();
            self.erasing.set(false);
            let unknown = settings == settings::Left::Unknown;
            if stays.is_empty() && !unknown {
                self.say("Your records, settings and keys are erased from this browser.".into());
                return;
            }
            let mut words = if stays.is_empty() {
                "Your records are erased.".into()
            } else {
                format!(
                    "Not everything could be erased. The browser still has {}. Erase everything \
                     once more, or delete this site's data in your browser's settings.",
                    stays.join(" and ")
                )
            };
            if unknown {
                words.push_str(
                    " The browser would not show whether it has saved settings and keys: if you \
                     saved any here before, delete this site's data in your browser's settings.",
                );
            }
            self.warn(words);
        });
    }
}

fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok().flatten()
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
