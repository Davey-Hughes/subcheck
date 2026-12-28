//! The worker: the library, the files the person opened and the database, on a thread that may wait
//! for a file's bytes. It answers each [`Ask`], and says what review has to say as it says it.

mod fetch;
mod files;
mod words;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::task::{Poll, Waker};
use std::time::Duration;

use jiff::Timestamp;
use js_sys::{Array, Uint8Array};
use sqlite_wasm_vfs::sahpool::{self, OpfsSAHPoolCfgBuilder};
use subcheck_core::apply::Mode;
use subcheck_core::disk;
use subcheck_core::llm::Server;
use subcheck_core::llm::wire::{NoAnswer, Request, Response, Wire};
use subcheck_core::review::jobs::{Later, Page};
use subcheck_core::review::progress::Job;
use subcheck_core::review::session::{Event, Turns};
use subcheck_core::review::update::{Action, ApplyRequest, ApplyTarget, ScanRequest};
use subcheck_core::store::{CarryKey, LeftOut, Missing, Store};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{DedicatedWorkerGlobalScope, File, MessageEvent};

use crate::msg::{Act, Ask, Imported, Opened, Replacing, Settings, Told, Waiting};
use crate::{look, place, setup, zip};

/// The database's name in the browser's storage.
const DATABASE: &str = "subcheck.db";

/// Where apply writes the fixed tracks, in the memory [`disk`] is here: a name that no folder of
/// the person's can have, since it is taken out of the commands and the log wherever it stands.
const FIXED: &str = "/\0fixed";

#[wasm_bindgen(module = "/js/worker.js")]
extern "C" {
    /// Whether this is the one tab with the database open, which it then is until it closes.
    #[wasm_bindgen(js_name = onlyTab)]
    fn only_tab() -> js_sys::Promise;

    /// Done once what else waits in the worker's queue, a message of the page's, has had its turn.
    #[wasm_bindgen(js_name = nextTurn)]
    fn next_turn() -> js_sys::Promise;

    /// Whether the browser keeps files for a page: not in some private windows. Fails when it could
    /// not be found out.
    #[wasm_bindgen(js_name = keepsFiles)]
    fn keeps_files() -> js_sys::Promise;
}

fn scope() -> DedicatedWorkerGlobalScope {
    js_sys::global().unchecked_into()
}

/// Sends the page `told`, with `bytes` beside it.
fn tell(told: &Told, bytes: Option<&[u8]>) {
    let text = serde_json::to_string(told).expect("what is told is plain data");
    let parts = Array::of1(&text.into());
    if let Some(bytes) = bytes {
        parts.push(&Uint8Array::from(bytes));
    }
    // It fails only for what cannot be copied, which text and bytes can.
    let _ = scope().post_message(&parts);
}

pub fn start() {
    console_error_panic_hook::set_once();
    spawn_local(async {
        match open().await {
            Ok((worker, first, kept)) => {
                listen(&worker);
                tell(&Told::Ready { kept }, None);
                worker.say(first);
            }
            Err(why) => tell(&Told::Stopped(why), None),
        }
    });
}

/// The worker with its database open, review's first events, and whether the database is kept.
async fn open() -> Result<(Rc<Worker>, Vec<Event>, bool), String> {
    let only: Result<JsValue, JsValue> = JsFuture::from(only_tab()).await;
    if !only.is_ok_and(|v| v.is_truthy()) {
        return Err(
            "subcheck is open in another tab. Its database can only be open in one: \
                    close the other, then reload this one."
                .into(),
        );
    }
    let kept: Result<JsValue, JsValue> = JsFuture::from(keeps_files()).await;
    let kept = kept.map_err(|e| {
        let why = js_sys::Object::from(e).to_string();
        format!(
            "The browser's storage could not be opened ({why}). Free some disk space if there is \
             little left, then reload the page."
        )
    })?;
    let kept = kept.is_truthy();
    if kept {
        let pool = OpfsSAHPoolCfgBuilder::new().directory("subcheck").build();
        sahpool::install::<sqlite_wasm_rs::WasmOsCallback>(&pool, true)
            .await
            .map_err(|e| format!("The browser's storage could not be opened: {e}"))?;
    }
    let store = Store::open_at(Path::new(DATABASE))
        .map_err(|e| format!("The database could not be opened: {e:#}"))?;
    let host = Rc::new(Host::default());
    let page: Rc<dyn Page> = Rc::<Host>::clone(&host);
    let (turns, first) = Turns::open(store, PathBuf::from("/"), &[], false, page)
        .map_err(|e| format!("The records could not be read: {e:#}"))?;
    let worker = Rc::new(Worker {
        host,
        turns: RefCell::new(turns),
        opened: RefCell::default(),
        known: RefCell::default(),
        named: RefCell::default(),
        episode: RefCell::default(),
    });
    drive(&worker);
    Ok((worker, first, kept))
}

/// What review's scans run in.
#[derive(Default)]
struct Host {
    jobs: RefCell<Vec<Later<()>>>,
    waker: RefCell<Option<Waker>>,
    settings: RefCell<Settings>,
}

impl Host {
    /// Has the jobs polled ([`drive`]).
    fn wake(&self) {
        if let Some(waker) = &*self.waker.borrow() {
            waker.wake_by_ref();
        }
    }
}

impl Page for Host {
    fn run(&self, job: Later<()>) {
        self.jobs.borrow_mut().push(job);
        self.wake();
    }

    fn send(&self, request: Request) -> Later<Result<Response, NoAnswer>> {
        Box::pin(async move { fetch::Fetch.send(request, None).await })
    }

    fn pause(&self, wait: Duration) -> Later<()> {
        Box::pin(fetch::rest(wait))
    }

    fn rest(&self) -> Later<()> {
        Box::pin(async {
            // It has no way to fail.
            let _ = JsFuture::from(next_turn()).await;
        })
    }

    fn settings(&self) -> subcheck_core::settings::Settings {
        self.settings.borrow().core()
    }
}

/// Polls the jobs whenever one asks for it, or [`Host::wake`] does, and says what they told review.
fn drive(worker: &Rc<Worker>) {
    let worker = Rc::clone(worker);
    spawn_local(std::future::poll_fn(move |cx| {
        *worker.host.waker.borrow_mut() = Some(cx.waker().clone());
        // Taken out, since a job that ends can have review start another.
        let jobs = std::mem::take(&mut *worker.host.jobs.borrow_mut());
        if !jobs.is_empty() {
            for mut job in jobs {
                if job.as_mut().poll(cx).is_pending() {
                    worker.host.jobs.borrow_mut().push(job);
                }
            }
            worker.take(None);
        }
        Poll::Pending
    }));
}

struct Worker {
    host: Rc<Host>,
    turns: RefCell<Turns>,
    /// Every file opened, as the page names it.
    opened: RefCell<Vec<(Opened, File)>>,
    /// What the library knows each of them by ([`place::known`]).
    known: RefCell<Vec<place::Place>>,
    /// What the last question named, which is all that a yes to it is for.
    named: RefCell<AtStake>,
    /// The path of the episode whose log stands in place of a finding ([`Told::Views`]).
    episode: RefCell<Option<String>>,
}

/// The files whose decisions would go, each by the path it is known by, with what the page names it
/// by and how many decisions.
type AtStake = BTreeMap<String, (String, usize)>;

fn listen(worker: &Rc<Worker>) {
    let worker = Rc::clone(worker);
    let heard = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
        let parts: Array = event.data().unchecked_into();
        let text = parts.get(0).as_string().unwrap_or_default();
        match serde_json::from_str::<Ask>(&text) {
            Ok(ask) => worker.answer(ask, &parts.get(1)),
            Err(e) => tell(&Told::Failed(format!("the page asked nonsense: {e}")), None),
        }
    });
    scope().set_onmessage(Some(heard.as_ref().unchecked_ref()));
    heard.forget();
}

impl Worker {
    fn answer(self: &Rc<Self>, ask: Ask, beside: &JsValue) {
        let failed = match ask {
            Ask::Settings(settings) => {
                *self.host.settings.borrow_mut() = *settings;
                Ok(())
            }
            Ask::Act(act) => {
                self.act(act);
                Ok(())
            }
            Ask::Scan(replacing) => self.scan(replacing),
            Ask::Recheck { path, replacing } => self.recheck(path, replacing),
            Ask::Open { files, folders } => {
                self.open_files(files, &folders, beside.unchecked_ref())
            }
            Ask::Fixes => {
                self.fixes();
                Ok(())
            }
            Ask::Export => self.export(),
            Ask::Import { replace } => self.import(beside.unchecked_ref(), replace),
            Ask::Erase => self.erase(),
            Ask::Models(service) => {
                spawn_local(async move {
                    let names = match setup::alone(&service) {
                        Ok(entry) => {
                            let server = Server::new(service.which.words(), &entry, None);
                            server.lists(&fetch::Fetch).await
                        }
                        Err(why) => Err(why),
                    };
                    let which = service.which;
                    tell(&Told::Models { which, names }, None);
                });
                Ok(())
            }
        };
        if let Err(e) = failed {
            tell(&Told::Failed(format!("{e:#}")), None);
        }
    }

    /// Does what the person asks of review, with a no first to a question that stands where `act`
    /// goes past one. Any other but an answer review takes for that no, and stays where it is.
    fn act(&self, act: Act) {
        if self.asking() {
            if !act.past_a_question() {
                self.take(Some(action(act)));
                return;
            }
            self.take(Some(Action::Answer(false)));
        }
        if self.too_soon(&act) {
            return;
        }
        let stood = act.moves().then(|| self.episode.take()).flatten();
        match act {
            Act::OpenEpisode(path) => self.open_episode(path, stood.as_deref()),
            act => self.take(Some(action(act))),
        }
    }

    /// Whether the person asked for `act` before the page could show them the log that stands or the
    /// wording that is begun. The page holds these itself once it has been told, and until then
    /// sends them: a finding would be decided behind its log, or the wording lost.
    fn too_soon(&self, act: &Act) -> bool {
        let writing = self.turns.borrow().review().editing.is_some();
        match act {
            Act::Accept | Act::Reject | Act::Clear => writing || self.episode.borrow().is_some(),
            Act::Edit => self.episode.borrow().is_some(),
            act => writing && act.moves(),
        }
    }

    /// Goes to the first finding of the episode at `path`, or has its log stand alone, as it goes on
    /// doing where it `stood` and the episode is being checked again. Told as one: between the two
    /// actions review has the episode, and still the finding of another.
    fn open_episode(&self, path: String, stood: Option<&str>) {
        let mut events = {
            let mut turns = self.turns.borrow_mut();
            turns.take(Some(Action::SelectFile(path.clone())))
        };
        let (selected, alone) = {
            let turns = self.turns.borrow();
            let review = turns.review();
            (
                words::is_selected(review, &path),
                words::has_log_alone(review, &path)
                    || (stood == Some(path.as_str()) && words::log_stands(review, &path)),
            )
        };
        if alone {
            *self.episode.borrow_mut() = Some(path);
        } else if selected {
            let mut turns = self.turns.borrow_mut();
            events.extend(turns.take(Some(Action::ShowFileFindings)));
        }
        self.say(events);
        self.host.wake();
    }

    fn asking(&self) -> bool {
        self.turns.borrow().review().question().is_some()
    }

    /// Hands review `action`, or nothing but what its jobs have sent, and says what it says.
    fn take(&self, action: Option<Action>) {
        let acted = action.is_some();
        let events = self.turns.borrow_mut().take(action);
        self.say(events);
        if acted {
            // It may have cancelled a job, which looks when it is polled.
            self.host.wake();
        }
    }

    /// Hands review `action`, with a no first to a question that is open: review takes any action
    /// for that no, and does nothing else with it.
    fn take_instead(&self, action: Action) {
        if self.asking() {
            self.take(Some(Action::Answer(false)));
        }
        self.take(Some(action));
    }

    fn say(&self, events: Vec<Event>) {
        let turns = self.turns.borrow();
        let review = turns.review();
        let (mut views, mut answered, mut ended) = (Vec::new(), false, None);
        for event in events {
            match event {
                Event::Changed { .. } => views.extend(words::view(review, event)),
                Event::Ended { fatal, .. } => {
                    ended = Some(fatal.unwrap_or_else(|| "review ended".into()));
                }
                // What changed can be the log alone, which review knows nothing of.
                Event::Answered { .. } => answered = true,
                Event::Player(_) => {}
            }
        }
        if answered || !views.is_empty() {
            let mut episode = self.episode.borrow_mut();
            episode.take_if(|path| !words::log_stands(review, path));
            let episode = episode.clone();
            tell(&Told::Views { views, episode }, None);
        }
        if let Some(why) = ended {
            tell(&Told::Stopped(why), None);
        }
    }

    /// `folders` are those the `files` came in. What they had before and have no more is gone from
    /// them, and a file opened again is the newer one: it may have changed since. An error while a
    /// scan runs, which reads each file as its turn comes: it would read another in its place. So
    /// too while a wording is written, though the page's buttons are off by then: a slow disk's
    /// folder can have been asked for before.
    fn open_files(
        &self,
        files: Vec<Opened>,
        folders: &[String],
        handles: &Array,
    ) -> anyhow::Result<()> {
        self.idle()?;
        self.no_wording("open the folder or the files again")?;
        let some = !files.is_empty();
        let mut gone = false;
        self.opened.borrow_mut().retain(|(old, _)| {
            let again = files.iter().any(|new| new.path == old.path);
            let was_there = place::came_in(&old.path, folders);
            gone |= was_there && !again;
            !was_there && !again
        });
        let handles = handles.iter().map(File::unchecked_from_js);
        self.opened
            .borrow_mut()
            .extend(files.into_iter().zip(handles));
        let any_recorded = self.place()?;
        let files = self.opened.borrow().len();
        tell(&Told::Opened { files }, None);

        // What is recorded of them already is shown, or shown again now that they are here.
        if some && any_recorded {
            self.take_instead(Action::OpenView(self.roots(&BTreeSet::new())));
        } else if gone {
            // The list may be of a file that is not open any more, which its rows then say.
            self.reopen()?;
        }
        Ok(())
    }

    /// What a scan of every opened file but those `without` is asked to scan.
    fn roots(&self, without: &BTreeSet<String>) -> Vec<String> {
        let opened: Vec<Opened> = self
            .opened
            .borrow()
            .iter()
            .map(|(f, _)| f.clone())
            .collect();
        place::roots(&opened, &self.known.borrow(), without)
    }

    /// Has the library find every opened file where the database has it, and no other file, and
    /// gives whether it has any of them.
    fn place(&self) -> anyhow::Result<bool> {
        let (recorded, decided) = {
            let mut turns = self.turns.borrow_mut();
            let store = turns.store();
            (store.checked_files()?, store.decided_findings()?)
        };
        let opened = self.opened.borrow();
        let files: Vec<Opened> = opened.iter().map(|(file, _)| file.clone()).collect();
        let known = place::known(&files, &recorded, &decided);
        disk::clear();
        for ((file, handle), place) in opened.iter().zip(&known) {
            files::pick(
                Path::new(&place.path),
                file.size,
                place.time,
                handle.clone(),
            )?;
        }
        let any_recorded = known
            .iter()
            .any(|place| recorded.iter().any(|(file, _)| file.path == place.path));
        *self.known.borrow_mut() = known;
        Ok(any_recorded)
    }

    /// The opened files with decisions on a check that a scan would make again and that was made of a
    /// file of another size. Such a check is of another file with the same path, which in a browser
    /// starts at the opened folder, or of this one before it was changed; nothing here can tell
    /// which.
    fn at_stake(&self) -> anyhow::Result<AtStake> {
        let decided = self.turns.borrow_mut().store().decided_findings()?;
        let (opened, known) = (self.opened.borrow(), self.known.borrow());
        let files: HashMap<&str, &Opened> = known
            .iter()
            .zip(&*opened)
            .map(|(place, (file, _))| (place.path.as_str(), file))
            .collect();
        let mut at_stake = AtStake::new();
        for d in decided.into_iter().filter(place::scan_replaces) {
            if let Some(file) = files.get(d.finding.file.as_str())
                && d.size != file.size
            {
                let name = || (place::opened_as(&file.path).to_string(), 0);
                at_stake.entry(d.finding.file).or_insert_with(name).1 += 1;
            }
        }
        Ok(at_stake)
    }

    /// Whether the person has yet to agree to losing what is `at_stake`, and is asked now. An answer
    /// goes only for what its question named: with `agreed`, more can be at stake than that, as
    /// when a folder on a slow disk opened under the question.
    fn asks(&self, at_stake: &AtStake, agreed: bool, waiting: Waiting) -> bool {
        let mut named = self.named.borrow_mut();
        let covers = |(path, (_, now)): (&String, &(String, usize))| {
            agreed && named.get(path).is_some_and(|(_, then)| now <= then)
        };
        if at_stake.iter().all(covers) {
            return false;
        }
        named.clone_from(at_stake);
        let stakes = place::stakes(at_stake.values().map(|(name, n)| (name.as_str(), *n)));
        tell(&Told::AtStake { stakes, waiting }, None);
        true
    }

    fn scan(&self, replacing: Replacing) -> anyhow::Result<()> {
        let at_stake = self.at_stake()?;
        let mut without = BTreeSet::new();
        if replacing == Replacing::LeaveOut {
            without.extend(at_stake.into_keys());
        } else {
            let others = self.opened.borrow().len() - at_stake.len();
            let waiting = Waiting::Scan { others };
            if self.asks(&at_stake, replacing == Replacing::Replace, waiting) {
                return Ok(());
            }
        }
        let settings = self.host.settings.borrow().clone();
        self.take_instead(Action::StartScan(ScanRequest {
            paths: self.roots(&without).iter().map(PathBuf::from).collect(),
            llm: Some(settings.llm()),
            langs: settings.languages(),
            force: false,
            asr_enabled: false,
            asr_only: false,
        }));
        Ok(())
    }

    fn recheck(&self, path: String, replacing: Replacing) -> anyhow::Result<()> {
        let mut at_stake = self.at_stake()?;
        at_stake.retain(|file, _| *file == path);
        let waiting = Waiting::Check(path.clone());
        if self.asks(&at_stake, replacing == Replacing::Replace, waiting) {
            return Ok(());
        }
        self.take_instead(Action::RecheckFile(path));
        if replacing == Replacing::Replace {
            // The person was asked already. The question open now is this check's own: one from
            // before has had its no. With none, as when the check was refused, the answer is to
            // nothing.
            self.take(Some(Action::Answer(true)));
        }
        Ok(())
    }

    /// Writes the fixed tracks, which is done by the time review has taken the request, and has the
    /// page save them: one as it is, several in an archive.
    fn fixes(&self) {
        disk::take_written(Path::new(FIXED));
        self.take_instead(Action::RunApply(ApplyRequest {
            target: ApplyTarget::Current,
            mode: Mode::TracksOnly(PathBuf::from(FIXED)),
            karaoke: false,
        }));
        let mut files: Vec<(String, Vec<u8>)> = disk::take_written(Path::new(FIXED))
            .into_iter()
            .map(|(path, bytes)| {
                let name = path.strip_prefix(FIXED).unwrap_or(&path);
                (name.to_string_lossy().into_owned(), bytes)
            })
            .collect();
        if files.is_empty() {
            // The status says why.
            return;
        }
        let turns = self.turns.borrow();
        let review = turns.review();
        let commands = match review.progress.job(&|path| review.label(path)) {
            Some(Job::Applied { commands, .. }) => commands,
            _ => Vec::new(),
        };
        // They are run in the folder the tracks are saved in.
        let commands: Vec<String> = commands
            .iter()
            .map(|c| c.replace(&format!("{FIXED}/"), "./"))
            .collect();
        if let [(name, bytes)] = &files[..] {
            tell(&Told::Save { name: name.clone() }, Some(bytes));
        } else {
            if !commands.is_empty() {
                let text = format!("{}\n", commands.join("\n\n"));
                files.push(("mkvmerge.txt".into(), text.into_bytes()));
            }
            let name = "subcheck-fixes.zip".into();
            tell(&Told::Save { name }, Some(&zip::stored(&files)));
        }
        tell(&Told::Fixed { commands }, None);
    }

    fn export(&self) -> anyhow::Result<()> {
        let bytes = self.turns.borrow_mut().store().to_bytes()?;
        let day = jiff::Timestamp::now().strftime("%Y-%m-%d");
        let name = format!("subcheck-{day}.db");
        tell(&Told::Save { name }, Some(&bytes));
        Ok(())
    }

    /// The decisions that would be out of sight once `from` is taken in, as when it has the check of
    /// another show in a folder of the same name. Which check is then a file's is for the import to
    /// say, so it is made in a copy first. A decision that is on the same fix there too, or gave way
    /// to a later one on it, is not lost; nor is one that was made by the time the fix was put in the
    /// file, where the next check no longer finds the line.
    fn at_stake_by(&self, from: &Store, folders: &[PathBuf]) -> anyhow::Result<AtStake> {
        let mut turns = self.turns.borrow_mut();
        let store = turns.store();
        let mut decided = store.decided_findings()?;
        decided.retain(place::is_decided);
        if decided.is_empty() {
            return Ok(AtStake::new());
        }
        let mut copy = Store::from_bytes(store.to_bytes()?)?;
        copy.import(from, folders, Missing::Keep)?;
        let mut still: HashSet<CarryKey> = HashSet::new();
        let mut applied: HashMap<CarryKey, Timestamp> = HashMap::new();
        for d in copy.decided_findings()? {
            let key = d.finding.carry_key();
            if let Some(at) = d.applied {
                let last = applied.entry(key.clone()).or_insert(at);
                *last = at.max(*last);
            }
            if d.current {
                still.insert(key);
            }
        }
        let (opened, known) = (self.opened.borrow(), self.known.borrow());
        let files = opened.iter().zip(&*known);
        let name = |path: &str| match files.clone().find(|(_, place)| place.path == path) {
            Some(((file, _), _)) => place::opened_as(&file.path).to_string(),
            None => place::recorded_as(path).to_string(),
        };
        let mut lost = AtStake::new();
        for d in decided {
            let key = d.finding.carry_key();
            let done = applied.get(&key).is_some_and(|at| d.decision.at <= *at);
            if !done && !still.contains(&key) {
                let path = d.finding.file;
                let name = || (name(&path), 0);
                lost.entry(path.clone()).or_insert_with(name).1 += 1;
            }
        }
        Ok(lost)
    }

    fn import(&self, file: &File, replace: bool) -> anyhow::Result<()> {
        self.idle()?;
        self.no_wording("import the file again")?;
        let from = Store::from_bytes(files::whole(file)?)?;
        let roots = self.roots(&BTreeSet::new());
        let folders: Vec<PathBuf> = roots.iter().map(PathBuf::from).collect();
        let at_stake = self.at_stake_by(&from, &folders)?;
        if self.asks(&at_stake, replace, Waiting::Import) {
            return Ok(());
        }
        let took = self
            .turns
            .borrow_mut()
            .store()
            .import(&from, &folders, Missing::Keep)?;
        self.place()?;
        self.reopen()?;
        let left_out = took.left_out.into_iter().map(|(path, why)| {
            let why = match why {
                LeftOut::NotHere => "it is not open: open its folder and import again",
                LeftOut::Another => {
                    "another file is known by this path here. Open the folder with the one these \
                     records are of, and import again"
                }
                LeftOut::Several => {
                    "more than one file here could be it. Reload the page, open only the folder \
                     with the right one, and import again"
                }
            };
            (path, why.to_string())
        });
        let imported = Imported {
            words: format!(
                "Imported {}: {}, {} decided anew.",
                look::counted(took.files as u64, "file", "files"),
                look::counted(took.findings as u64, "new finding", "new findings"),
                took.decided
            ),
            left_out: left_out.collect(),
            warnings: took.warnings,
        };
        tell(&Told::Imported(imported), None);
        Ok(())
    }

    fn erase(&self) -> anyhow::Result<()> {
        self.idle()?;
        let cleared = self.turns.borrow_mut().store().clear();
        if let Err(e) = &cleared {
            // The records go first, and then the space they took: a full disk can stop it between.
            let left = self.turns.borrow_mut().store().checked_files();
            let gone = left.as_ref().is_ok_and(Vec::is_empty);
            let what = match left {
                Ok(_) => "Nothing was erased",
                Err(_) => "Your records may not be erased, and your settings and keys are not",
            };
            anyhow::ensure!(
                gone,
                "{what}: the browser's storage refused it ({e}). Free some disk space, reload the \
                 page and erase everything again, or delete this site's data in your browser's \
                 settings."
            );
        }
        let traces = cleared.is_err();
        tell(&Told::Erased { traces }, None);
        self.reopen()
    }

    /// An error while a scan runs, whose records are being written.
    fn idle(&self) -> anyhow::Result<()> {
        let busy = self.turns.borrow().review().progress.busy();
        anyhow::ensure!(!busy, "Wait for the scan to end, or cancel it, first.");
        Ok(())
    }

    /// An error while a wording is written, which would be gone once review is opened anew. `then` is
    /// what the person can do once it is done.
    fn no_wording(&self, then: &str) -> anyhow::Result<()> {
        let writing = self.turns.borrow().review().editing.is_some();
        anyhow::ensure!(!writing, "Accept or cancel your wording, then {then}.");
        Ok(())
    }

    /// Opens review anew on the database as it is now.
    fn reopen(&self) -> anyhow::Result<()> {
        let store = self.turns.borrow_mut().store().reopen()?;
        let page: Rc<dyn Page> = Rc::<Host>::clone(&self.host);
        let (turns, first) = Turns::open(store, PathBuf::from("/"), &[], false, page)?;
        *self.turns.borrow_mut() = turns;
        tell(&Told::Reset, None);
        self.say(first);
        Ok(())
    }
}

/// What `act` is to review.
fn action(act: Act) -> Action {
    match act {
        Act::Select(key) => Action::Select(words::key_of(key)),
        Act::Move(by) => Action::Move(by),
        Act::Toggle(key) => Action::ToggleEntry(words::key_of(key)),
        Act::Find { query, back } => Action::Find { query, back },
        Act::Show(shown) => Action::SetFilter(words::filter_of(shown)),
        Act::NextFile => Action::NextFile,
        Act::PreviousFile => Action::PreviousFile,
        Act::Accept => Action::Accept,
        Act::Reject => Action::Reject,
        Act::Clear => Action::Clear,
        Act::Undo => Action::Undo,
        Act::Edit => Action::Edit,
        Act::Reword(text) => Action::Reword(text),
        Act::CancelEdit => Action::CancelEdit,
        // The first half of it: `Worker::open_episode` goes on.
        Act::OpenEpisode(path) => Action::SelectFile(path),
        Act::OpenFolder(path) => Action::OpenFolder(path),
        Act::Answer(yes) => Action::Answer(yes),
        Act::Cancel => Action::CancelJob,
        Act::Dismiss => Action::Dismiss,
    }
}
