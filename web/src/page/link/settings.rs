//! Committed settings and their lifetime in shared browser storage.

use std::cell::Cell;
use std::rc::Rc;

use leptos::prelude::*;
use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{future_to_promise, spawn_local};
use web_sys::Storage;

use super::{Dialog, Link, storage};
use crate::msg::{Ask, Palette, Settings};
use crate::setup::merge::{Field, merge, reconcile_visit};

const KEY: &str = "subcheck-settings";
const ERASED: &str = "erased";
const ERASING: &str = "erasing";
const VISIT_ONLY: &str = "The browser would not keep the settings: they last until you leave.";
const VISIT_ONLY_UNVERIFIED: &str = "The browser would not keep the settings: they last until you \
     leave. To keep them, reload the page once storage works, then enter them again.";
pub(in crate::page) const VERIFYING: &str = "Verifying saved settings…";
const VERIFY_FAILED: &str =
    "Could not verify the saved settings. Try again when storage is available.";
const NEVER_VERIFIED: &str = "Could not verify the saved settings. Try again when storage is \
     available. If this browser never allows it, export your records, use Erase Everything, then \
     enter the settings again.";
const ERASE_INCOMPLETE: &str = "Settings may not have been erased. Erase Everything again or save \
     Settings to continue.";
pub(super) const LOAD_RETRY: &str =
    "The saved settings could not be verified. Open Settings to retry.";

#[derive(Clone, Default, PartialEq, Eq)]
enum Generation {
    Unverified,
    #[default]
    Empty,
    Original,
    Named(String),
}

impl Generation {
    fn bound(&self) -> bool {
        matches!(self, Self::Original | Self::Named(_))
    }
}

#[derive(Deserialize, Serialize)]
struct Entry {
    #[serde(skip_serializing_if = "Option::is_none")]
    generation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    revision: Option<String>,
    #[serde(flatten)]
    settings: Settings,
}

impl Entry {
    fn generation(&self) -> Generation {
        self.generation
            .clone()
            .map_or(Generation::Original, Generation::Named)
    }

    fn baseline(&self) -> Baseline {
        Baseline {
            settings: self.settings.clone(),
            generation: self.generation(),
        }
    }
}

/// The starting values for a merge, and whether they can authorize a Save.
#[derive(Clone, Default)]
pub(super) struct Baseline {
    settings: Settings,
    generation: Generation,
}

struct Base {
    displayed: Settings,
    saved: Baseline,
    origin_known: bool,
    fence_read_on_open: bool,
    needs_reopen: bool,
}

#[derive(Clone)]
pub(super) struct VisitOnly {
    saved: Baseline,
    origin_known: bool,
    edits: Settings,
    held_access: Vec<Field>,
}

impl VisitOnly {
    fn belongs_to(&self, current: &Baseline) -> bool {
        !self.saved.generation.bound() || self.saved.generation == current.generation
    }
}

#[derive(PartialEq, Eq)]
pub(super) enum StorageChange {
    Refresh,
    Removed(Option<String>),
    Cleared,
    EraseMarker,
}

/// What this tab has been able to use so far. Losing one of them later is an outage; never having
/// had it is how the browser is.
#[derive(Clone, Copy, Default)]
pub(super) struct Worked {
    fence: bool,
    entry: bool,
}

/// What an erase leaves of the stored settings.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Left {
    Nothing,
    Entry,
    /// The browser does not let the page look.
    Unknown,
}

#[derive(Clone, Copy)]
pub struct Draft {
    pub values: RwSignal<Settings>,
    pub pending: RwSignal<bool>,
    pub retry: RwSignal<bool>,
    base: RwSignal<Option<Base>>,
    conflicts: RwSignal<Option<(Settings, Vec<Field>)>>,
}

impl Draft {
    pub fn loaded(self) -> bool {
        self.base.with(Option::is_some)
    }

    pub fn lifetime_unknown(self) -> bool {
        self.base
            .with(|base| base.as_ref().is_some_and(|base| !base.origin_known))
    }

    pub fn needs_reopen(self) -> bool {
        self.base
            .with(|base| base.as_ref().is_some_and(|base| base.needs_reopen))
    }

    pub fn unchanged(self) -> bool {
        self.base.with(|base| {
            base.as_ref()
                .is_none_or(|base| self.values.with(|values| base.displayed == *values))
        }) && self.conflicts.with(Option::is_none)
    }

    pub fn conflicts(self) -> Vec<Field> {
        self.conflicts.with(|review| {
            review
                .as_ref()
                .map_or_else(Vec::new, |(_, fields)| fields.clone())
        })
    }

    pub fn resolve(self, field: Field, use_saved: bool) {
        self.conflicts.update(|review| {
            if let Some((saved, fields)) = review
                && fields.contains(&field)
            {
                self.base.update(|base| {
                    if let Some(base) = base {
                        field.copy(saved, &mut base.saved.settings);
                    }
                });
                if use_saved {
                    self.values.update(|values| field.copy(saved, values));
                }
                fields.retain(|other| *other != field);
                if fields.is_empty() {
                    *review = None;
                }
            }
        });
    }

    fn for_visit(self, edits: Settings) -> VisitOnly {
        self.base.with_untracked(|base| {
            let base = base.as_ref().expect("only a loaded draft can be saved");
            VisitOnly {
                saved: base.saved.clone(),
                origin_known: base.origin_known,
                edits,
                held_access: Vec::new(),
            }
        })
    }
}

impl Link {
    pub fn start_draft(self) -> Draft {
        let draft = Draft {
            values: RwSignal::new(Settings::default()),
            pending: RwSignal::new(false),
            retry: RwSignal::new(false),
            base: RwSignal::new(None),
            conflicts: RwSignal::new(None),
        };
        self.active_draft.set_value(Some(draft));
        spawn_local(async move {
            if locked(move || async move {
                if self.has_draft(draft) {
                    let fence = self.read_fence().await;
                    let entry = match &fence {
                        Ok(expected) => self.open_entry(draft, expected.as_deref()).await,
                        Err(_) => None,
                    };
                    if self.has_draft(draft) {
                        self.load_draft(draft, entry, fence.is_ok());
                    }
                }
            })
            .await
            .is_err()
                && self.has_draft(draft)
            {
                self.load_draft(draft, None, false);
            }
        });
        draft
    }

    async fn open_entry(self, draft: Draft, expected: Option<&str>) -> Option<Baseline> {
        let store = storage()?;
        match current(&store, expected).await {
            Ok(Some(entry)) => return Some(entry.baseline()),
            Ok(None) => {}
            Err(ReadError::Uncoordinated | ReadError::Unavailable) => return None,
            Err(ReadError::Mismatch) => {
                if self.has_draft(draft) {
                    self.cancel_settings_draft();
                    self.dialog.set(None);
                    self.warn(
                        "The saved settings could not be verified. Try opening Settings again \
                         or use Erase Everything to start over."
                            .into(),
                    );
                }
                return None;
            }
        }
        let (Ok(generation), Ok(token)) = (settings_token(), settings_token()) else {
            return Some(Baseline::default());
        };
        let revision = tagged(epoch(expected), &token);
        // The marker gives even a first draft a lifetime that an erase can end.
        let text =
            serde_json::json!({ "generation": generation, "revision": revision }).to_string();
        let kept = replace(expected, &revision, || {
            self.has_draft(draft) && store.set_item(KEY, &text).is_ok()
        })
        .await;
        Some(Baseline {
            generation: if kept {
                Generation::Named(generation)
            } else {
                Generation::Empty
            },
            ..Baseline::default()
        })
    }

    fn load_draft(self, draft: Draft, current: Option<Baseline>, fence_read_on_open: bool) {
        let verified_on_open = current.is_some();
        if current.is_some()
            && self
                .notice
                .with_untracked(|notice| notice.as_deref() == Some(LOAD_RETRY))
        {
            self.notice.set(None);
            self.bad.set(false);
        }
        if let Some(current) = &current {
            self.apply_committed(current.clone());
        }
        let (settings, saved, origin_known) =
            if let Some(mut visit) = self.settings_for_visit.get_value() {
                // Only a draft begun in a verified empty store can bind to a later entry.
                if visit.saved.generation == Generation::Empty
                    && let Some(current) = current
                {
                    visit.saved.generation = current.generation;
                }
                (visit.edits, visit.saved, visit.origin_known)
            } else {
                let origin_known = self.observed_settings_epoch.with_value(Option::is_some);
                let saved = current.unwrap_or_else(|| Baseline {
                    settings: self.settings.get_untracked(),
                    generation: Generation::Unverified,
                });
                (saved.settings.clone(), saved, origin_known)
            };
        draft.values.set(settings.clone());
        // An inherited baseline preserves the previous visit edits for review, but it
        // cannot authorize saving edits made after an unverified opening.
        let needs_reopen = !verified_on_open && saved.generation != Generation::Unverified;
        draft.base.set(Some(Base {
            displayed: settings,
            saved,
            origin_known,
            fence_read_on_open,
            needs_reopen,
        }));
    }

    pub fn save_draft(self, draft: Draft) {
        if draft.pending.get_untracked() || draft.conflicts.with_untracked(Option::is_some) {
            return;
        }
        let submitted = draft.values.get_untracked();
        self.notice.set(None);
        self.bad.set(false);
        draft.retry.set(false);
        draft.pending.set(true);
        spawn_local(async move {
            let mine = submitted.clone();
            if locked(move || async move { self.finish_save(draft, mine).await })
                .await
                .is_err()
                && self.can_save(draft, &submitted)
            {
                self.save_without_verification(draft, submitted);
            }
        });
    }

    async fn finish_save(self, draft: Draft, mine: Settings) {
        if !self.can_save(draft, &mine) {
            return;
        }
        let Ok(expected) = self.read_fence().await else {
            if self.can_save(draft, &mine) {
                self.save_without_verification(draft, mine);
            }
            return;
        };
        if !self.can_save(draft, &mine) {
            return;
        }
        let visit = draft.for_visit(mine);
        if !visit.origin_known {
            Self::retry_save(draft);
            return;
        }
        let base = &visit.saved;
        let Some(store) = storage() else {
            self.keep_unverified_draft(draft, visit);
            return;
        };
        // A snapshot taken during an outage is only a baseline for visit edits.
        if !base.generation.bound() {
            self.keep_unverified_draft(draft, visit);
            return;
        }
        // Erasure is authoritative even if this renderer has not received the removal yet.
        if erased(expected.as_deref()) {
            self.publish_saved(None);
            self.close_erased_draft(true);
            return;
        }
        let entry = current(&store, expected.as_deref()).await;
        if !self.can_save(draft, &visit.edits) {
            return;
        }
        let entry = match entry {
            Ok(Some(entry)) if entry.generation() == base.generation => entry,
            Ok(entry) => {
                self.publish_saved(entry.map(|entry| entry.baseline()));
                self.close_erased_draft(true);
                return;
            }
            Err(ReadError::Mismatch) => {
                Self::retry_save(draft);
                return;
            }
            Err(ReadError::Uncoordinated | ReadError::Unavailable) => {
                self.keep_unverified_draft(draft, visit);
                return;
            }
        };
        self.apply_committed(entry.baseline());
        if draft.needs_reopen() {
            Self::retry_save(draft);
            return;
        }
        match merge(&base.settings, &visit.edits, &entry.settings) {
            Ok(settings) => {
                self.persist_draft(draft, &visit.edits, &store, expected, entry, settings)
                    .await;
            }
            Err(fields) => {
                draft.conflicts.set(Some((entry.settings, fields)));
                draft.pending.set(false);
            }
        }
    }

    async fn persist_draft(
        self,
        draft: Draft,
        mine: &Settings,
        store: &Storage,
        expected: Option<String>,
        mut entry: Entry,
        settings: Settings,
    ) {
        let saved = entry.baseline();
        let Ok(revision) = settings_token() else {
            self.keep_visit(VisitOnly {
                saved,
                origin_known: true,
                edits: settings,
                held_access: Vec::new(),
            });
            return;
        };
        let revision = tagged(epoch(expected.as_deref()), &revision);
        entry.revision = Some(revision.clone());
        entry.settings = settings;
        let text = serde_json::to_string(&entry).expect("settings are plain data");
        let kept = replace(expected.as_deref(), &revision, || {
            self.can_save(draft, mine) && store.set_item(KEY, &text).is_ok()
        })
        .await;
        if kept {
            self.settings_erase_incomplete.set_value(false);
            self.publish_saved(Some(entry.baseline()));
            self.close_saved_draft();
        } else if self.can_save(draft, mine) {
            self.keep_visit(VisitOnly {
                saved,
                origin_known: true,
                edits: entry.settings,
                held_access: Vec::new(),
            });
        }
    }

    fn can_save(self, draft: Draft, submitted: &Settings) -> bool {
        if !self.has_draft(draft) {
            return false;
        }
        // The rest of the form stays usable while waiting. Save only what was submitted.
        if draft.values.with_untracked(|values| values != submitted) {
            draft.pending.set(false);
            return false;
        }
        true
    }

    fn has_draft(self, draft: Draft) -> bool {
        self.dialog.get_untracked() == Some(Dialog::Settings)
            && self
                .active_draft
                .with_value(|active| active.is_some_and(|active| active.base == draft.base))
    }

    pub fn cancel_settings_draft(self) {
        self.active_draft.set_value(None);
    }

    fn close_saved_draft(self) {
        self.cancel_settings_draft();
        self.dialog.set(None);
    }

    fn keep_visit(self, visit: VisitOnly) {
        // Nothing later can vouch for a draft that was opened unverified.
        let words = if visit.saved.generation == Generation::Unverified {
            VISIT_ONLY_UNVERIFIED
        } else {
            VISIT_ONLY
        };
        self.say(words.into());
        self.publish_visit(visit);
        self.close_saved_draft();
    }

    fn keep_unverified_draft(self, draft: Draft, visit: VisitOnly) {
        if draft.needs_reopen() {
            Self::retry_save(draft);
        } else {
            self.keep_visit(visit);
        }
    }

    fn save_without_verification(self, draft: Draft, mine: Settings) {
        if draft
            .base
            .with_untracked(|base| base.as_ref().is_some_and(|base| base.fence_read_on_open))
        {
            Self::retry_save(draft);
        } else {
            self.keep_unverified_draft(draft, draft.for_visit(mine));
        }
    }

    fn retry_save(draft: Draft) {
        draft.retry.set(true);
        draft.pending.set(false);
    }

    fn apply_committed(self, current: Baseline) {
        if let Some(visit) = self.settings_for_visit.get_value()
            && visit.belongs_to(&current)
        {
            self.committed_settings.set_value(Some(current));
            self.publish_visit(visit);
        } else {
            self.publish_saved(Some(current));
        }
    }

    fn publish_saved(self, current: Option<Baseline>) {
        self.committed_settings.set_value(current);
        let active = self
            .usable_committed()
            .map_or_else(Settings::default, |current| current.settings);
        self.publish_settings(active, None);
    }

    /// The saved settings that the page and the worker may have. After an erase that the browser
    /// refused, only the Settings box shows what it kept, until this tab saves or an erase goes
    /// through: another tab's Save can carry the key that was to go.
    fn usable_committed(self) -> Option<Baseline> {
        if self.settings_erase_incomplete.get_value() {
            None
        } else {
            self.committed_settings.get_value()
        }
    }

    fn publish_visit(self, mut visit: VisitOnly) {
        let active = if let Some(current) = self.usable_committed() {
            if visit.belongs_to(&current) {
                let merged = reconcile_visit(
                    &visit.saved.settings,
                    &visit.edits,
                    &current.settings,
                    visit.held_access,
                );
                visit.saved.settings = merged.base;
                visit.edits = merged.edits;
                visit.held_access = merged.held_access;
                merged.active
            } else {
                current.settings
            }
        } else {
            visit.edits.clone()
        };
        self.publish_settings(active, Some(visit));
    }

    fn publish_settings(self, settings: Settings, visit_only: Option<VisitOnly>) {
        self.settings_for_visit.set_value(visit_only);
        if self.settings.with_untracked(|current| *current != settings) {
            self.ask_with(&Ask::Settings(Box::new(settings.clone())), None);
            self.settings.set(settings);
        }
        self.early_palette.set(None);
    }

    pub(super) fn follow_settings(self) {
        let handle = window_event_listener(leptos::ev::storage, move |event| {
            let store = storage();
            if event.key().is_some_and(|key| key != KEY)
                || (store.is_some() && event.storage_area() != store)
            {
                return;
            }
            let change = if event.key().is_none() {
                StorageChange::Cleared
            } else {
                match event.new_value() {
                    None => StorageChange::Removed(
                        event.old_value().as_deref().and_then(event_revision),
                    ),
                    Some(value) if event_revision(&value).is_some_and(|r| state(&r) == ERASING) => {
                        StorageChange::EraseMarker
                    }
                    Some(_) => StorageChange::Refresh,
                }
            };
            let change = Rc::new(change);
            // An action can handle this notification itself if it gets the lock first.
            self.pending_settings.set_value(Some(change.clone()));
            spawn_local(async move {
                // An action verifies again for itself.
                let _ = self.refresh_after(change).await;
            });
        });
        std::mem::forget(handle);
    }

    pub(super) async fn refresh_settings(self) -> Result<(), ReadError> {
        self.refresh_after(Rc::new(StorageChange::Refresh)).await
    }

    pub(super) fn with_fresh_settings(self, action: impl FnOnce() + 'static) {
        if self.erasing.get_untracked() || self.settings_action_waits.with_value(Option::is_some) {
            return;
        }
        let attempt = Rc::new(Cell::new(false));
        self.settings_action_waits.set_value(Some(attempt.clone()));
        self.say(VERIFYING.into());
        spawn_local(async move {
            let action = Rc::new(Cell::new(Some(action)));
            let (waiting, verified_action) = (attempt.clone(), action.clone());
            // Events can be delayed. Read the shared fence and send the worker
            // message under the same lock so no save can interleave the two.
            if locked(move || async move {
                if self.is_waiting(&waiting) {
                    let verified = self.verify_latest_settings().await;
                    self.finish_settings_action(&waiting, verified, &verified_action);
                }
            })
            .await
            .is_err()
            {
                self.finish_settings_action(&attempt, Err(ReadError::Uncoordinated), &action);
            }
        });
    }

    fn is_waiting(self, attempt: &Rc<Cell<bool>>) -> bool {
        self.settings_action_waits.with_value(|waiting| {
            waiting
                .as_ref()
                .is_some_and(|waiting| Rc::ptr_eq(waiting, attempt))
        })
    }

    /// Whether this visit's settings are all there is, so that a check has nothing to verify. One
    /// that was there before is an outage: another tab may have erased or changed a key since.
    pub(super) fn nothing_to_verify(self, error: ReadError) -> bool {
        let worked = self.settings_worked.get_value();
        match error {
            ReadError::Uncoordinated => {
                !worked.fence && stored().map_or(!worked.entry, |entry| entry.is_none())
            }
            ReadError::Unavailable => !worked.entry,
            ReadError::Mismatch => false,
        }
    }

    fn finish_settings_action<F: FnOnce()>(
        self,
        attempt: &Rc<Cell<bool>>,
        verified: Result<(), ReadError>,
        action: &Cell<Option<F>>,
    ) {
        if !self.is_waiting(attempt) {
            return;
        }
        // The worker can reply before the Web Lock promise resolves.
        self.settings_action_waits.set_value(None);
        let erase_incomplete = self.settings_erase_incomplete.get_value();
        let refusal = match verified {
            Err(error) if self.nothing_to_verify(error) => None,
            _ if erase_incomplete => Some(ERASE_INCOMPLETE),
            Ok(()) => None,
            Err(ReadError::Uncoordinated) if !self.settings_worked.get_value().fence => {
                Some(NEVER_VERIFIED)
            }
            Err(_) => Some(VERIFY_FAILED),
        };
        if let Some(refusal) = refusal {
            self.warn(refusal.into());
            return;
        }
        if self
            .notice
            .with_untracked(|notice| notice.as_deref() == Some(VERIFYING))
        {
            self.notice.set(None);
        }
        if !self.ready.get_untracked() {
            return;
        }
        let erased_before = self
            .observed_settings_epoch
            .with_value(|epoch| epoch.as_ref().is_some_and(|epoch| !epoch.is_empty()));
        if self.dialog.get_untracked().is_some() {
            self.warn(
                "The check was not started, because a box was opened. Close it, then start the \
                 check again."
                    .into(),
            );
        } else if attempt.get() {
            self.warn("Settings were erased. Start the scan or episode recheck again.".into());
        } else if erased_before
            && self
                .settings_for_visit
                .with_value(|visit| visit.as_ref().is_some_and(|visit| !visit.origin_known))
        {
            self.warn(
                "Could not verify that the settings for this visit were entered after the last \
                 erase. Reload the page, then enter the settings again."
                    .into(),
            );
        } else if let Some(action) = action.take() {
            action();
        }
    }

    /// Called with the Settings lock held, including when there was no notification.
    async fn verify_latest_settings(self) -> Result<(), ReadError> {
        loop {
            let change = self
                .pending_settings
                .get_value()
                .unwrap_or_else(|| Rc::new(StorageChange::Refresh));
            let verified = self.verify_settings_change(&change).await;
            self.discharge(&change);
            if self.pending_settings.with_value(Option::is_none) {
                return verified;
            }
        }
    }

    /// Called once `change` has been applied, verified or not: a removal applied again would clear
    /// settings entered after it. Every action verifies for itself, so a failure still blocks it.
    /// A notification received meanwhile stays.
    fn discharge(self, change: &Rc<StorageChange>) {
        if self.is_pending(change) {
            self.pending_settings.set_value(None);
        }
    }

    fn is_pending(self, change: &Rc<StorageChange>) -> bool {
        self.pending_settings.with_value(|pending| {
            pending
                .as_ref()
                .is_some_and(|pending| Rc::ptr_eq(pending, change))
        })
    }

    async fn refresh_after(self, change: Rc<StorageChange>) -> Result<(), ReadError> {
        let notification = change.clone();
        // Reload under the lock: a queued event may describe an entry that is no longer current.
        let result = locked(move || async move {
            let verified = self.verify_settings_change(&notification).await;
            self.discharge(&notification);
            verified
        })
        .await;
        if result.is_err() && *change != StorageChange::Refresh {
            self.take_committed(None, true);
            self.discharge(&change);
        }
        result.unwrap_or(Err(ReadError::Uncoordinated))
    }

    async fn verify_settings_change(self, change: &StorageChange) -> Result<(), ReadError> {
        let removed = *change != StorageChange::Refresh;
        // A verified newer draft can outlast delayed erase events, but an
        // unknown origin has no evidence that it started after the removal.
        if removed && self.has_unknown_origin() {
            self.take_committed(None, true);
        }
        let Ok(expected) = self.read_fence().await else {
            if removed {
                self.take_committed(None, true);
            }
            return Err(ReadError::Uncoordinated);
        };
        if erased(expected.as_deref()) {
            self.take_committed(None, *change == StorageChange::Cleared);
            return match expected.as_deref().map(state) {
                Some(ERASED) => Ok(()),
                _ => Err(ReadError::Mismatch),
            };
        }
        // A keyed removal only proves this version was removed, not a later save.
        if matches!(change, StorageChange::Removed(Some(revision))
            if Some(revision) == expected.as_ref())
        {
            self.take_committed(None, true);
            return Ok(());
        }
        let entry = if let Some(store) = storage() {
            current(&store, expected.as_deref()).await
        } else {
            Err(ReadError::Unavailable)
        };
        match entry {
            Ok(entry) => self.take_committed(entry, removed),
            Err(error) => {
                // Keep a newer draft only if we could verify the entry it belongs to.
                if removed {
                    self.take_committed(None, true);
                }
                return Err(error);
            }
        }
        Ok(())
    }

    fn has_unknown_origin(self) -> bool {
        self.settings_for_visit
            .with_value(|visit| visit.as_ref().is_some_and(|visit| !visit.origin_known))
            || self.active_draft.get_value().is_some_and(|draft| {
                self.has_draft(draft)
                    && draft
                        .base
                        .with_untracked(|base| base.as_ref().is_some_and(|base| !base.origin_known))
            })
    }

    async fn read_fence(self) -> Result<Option<String>, JsValue> {
        let mut fence = revision().await?;
        self.settings_worked.update_value(|worked| {
            worked.fence = true;
            worked.entry |= stored().is_ok();
        });
        // This tab removed the entry of this revision while the fence was out of reach. Without the
        // rest of that erase, its absence would look like a write that has yet to arrive.
        if fence.is_some()
            && self.unfenced_erase.with_value(|owed| *owed == fence)
            && let Ok(epoch) = settings_token()
        {
            let done = tagged(&epoch, ERASED);
            if write_settings_revision(Some(done.clone())).await.is_ok() {
                self.unfenced_erase.set_value(None);
                self.observed_settings_epoch.set_value(Some(epoch));
                fence = Some(done);
            }
        }
        let epoch = epoch(fence.as_deref());
        let erased = self
            .observed_settings_epoch
            .try_update_value(|observed| {
                let changed = observed.as_deref().is_some_and(|last| last != epoch);
                *observed = Some(epoch.to_owned());
                changed
            })
            .unwrap_or(false);
        // A first observation establishes a baseline for invalidation, never an origin.
        if erased {
            self.settings_action_waits.with_value(|waiting| {
                if let Some(waiting) = waiting {
                    waiting.set(true);
                }
            });
            self.settings_erase_incomplete.set_value(false);
            self.publish_saved(None);
            if let Some(draft) = self.active_draft.get_value()
                && self.has_draft(draft)
                && draft.base.with_untracked(Option::is_some)
            {
                self.close_erased_draft(true);
            }
        }
        Ok(fence)
    }

    fn take_committed(self, entry: Option<Entry>, removed: bool) {
        let generation = entry.as_ref().map(Entry::generation);
        let entry_removed = entry.is_none()
            && (removed
                || self.committed_settings.with_value(|saved| {
                    saved.as_ref().is_some_and(|saved| saved.generation.bound())
                }));
        if let Some(entry) = entry {
            self.apply_committed(entry.baseline());
        } else if entry_removed || self.settings_for_visit.with_value(Option::is_none) {
            self.publish_saved(None);
        }
        if let Some(draft) = self.active_draft.get_value()
            && self.has_draft(draft)
            && draft.base.with_untracked(|base| {
                let bound = base.as_ref().map(|base| &base.saved.generation);
                bound
                    .filter(|bound| bound.bound())
                    .map_or(entry_removed, |bound| generation.as_ref() != Some(bound))
            })
        {
            self.close_erased_draft(true);
        }
    }

    fn close_erased_draft(self, remote: bool) {
        self.cancel_settings_draft();
        if self.dialog.get_untracked() == Some(Dialog::Settings) {
            self.dialog.set(None);
            if remote {
                self.say(
                    "Your settings were erased in another tab. Open Settings to start again."
                        .into(),
                );
            }
        }
    }

    pub(super) async fn forget_settings(self) -> Left {
        let erase = move || async move {
            let erasure = erase_entry().await;
            // An entry that the page could not see can still turn up, unless the fence bars it.
            self.settings_erase_incomplete
                .set_value(match erasure.left {
                    Left::Nothing => false,
                    Left::Entry => true,
                    Left::Unknown => erasure.epoch.is_none(),
                });
            if erasure.epoch.is_some() {
                self.observed_settings_epoch.set_value(erasure.epoch);
            }
            self.unfenced_erase.set_value(erasure.owed);
            self.publish_saved(None);
            self.close_erased_draft(false);
            erasure.left
        };
        match locked(erase).await {
            Ok(left) => left,
            // The person asked for the key to go, lock or no lock.
            Err(_) => erase().await,
        }
    }
}

fn event_revision(value: &str) -> Option<String> {
    serde_json::from_str::<Entry>(value).ok()?.revision
}

fn erased(revision: Option<&str>) -> bool {
    matches!(revision.map(state), Some(ERASED | ERASING))
}

fn state(revision: &str) -> &str {
    revision
        .split_once('/')
        .map_or(revision, |(_, state)| state)
}

/// Writes keep the epoch that the last erase chose. Untagged fences predate epochs.
fn epoch(revision: Option<&str>) -> &str {
    let revision = revision.unwrap_or_default();
    revision.split_once('/').map_or_else(
        || if erased(Some(revision)) { ERASED } else { "" },
        |(epoch, _)| epoch,
    )
}

fn tagged(epoch: &str, state: &str) -> String {
    format!("{epoch}/{state}")
}

struct Erasure {
    left: Left,
    /// The epoch the fence is in now, if it could be told of the erase.
    epoch: Option<String>,
    /// The revision that the fence is left at, with no entry.
    owed: Option<String>,
}

async fn erase_entry() -> Erasure {
    let before = revision().await;
    let token = settings_token();
    let epoch = token.as_deref().unwrap_or_default();
    let pending = tagged(epoch, ERASING);
    let fenced = before.is_ok()
        && token.is_ok()
        && write_settings_revision(Some(pending.clone())).await.is_ok();
    let store = storage();
    let old = stored();
    // Written over the key, the marker tells other tabs even where no settings were stored.
    let marker = serde_json::json!({ "revision": pending }).to_string();
    let written = store
        .as_ref()
        .is_some_and(|store| store.set_item(KEY, &marker).is_ok());
    // Cross a task boundary before removing the marker so an empty store still
    // publishes the write and removal to other renderers.
    if written && revision().await.is_err() {
        wait_for_settings_storage().await;
    }
    if let Some(store) = &store {
        // Whether it worked is read back.
        let _ = store.remove_item(KEY);
    }
    let fence_has_entry = matches!(&before, Ok(Some(revision)) if state(revision) != ERASED);
    let left = match stored() {
        Err(_) => Left::Unknown,
        // This renderer's copy can lack an entry that the fence knows of.
        Ok(None) if written || !fence_has_entry || matches!(old, Ok(Some(_))) => Left::Nothing,
        Ok(_) => Left::Entry,
    };
    if fenced && left == Left::Entry && !written {
        // The entry is as it was, so its revision has to be too.
        let _ = write_settings_revision(before.ok().flatten()).await;
    }
    let done = fenced
        && left != Left::Entry
        && write_settings_revision(Some(tagged(epoch, ERASED)))
            .await
            .is_ok();
    Erasure {
        left,
        owed: match left {
            _ if done => None,
            Left::Entry => None,
            _ if fenced => Some(pending),
            _ => old.ok().flatten().as_deref().and_then(event_revision),
        },
        epoch: token.ok().filter(|_| done),
    }
}

/// The stored entry's text, which nothing vouches for.
fn stored() -> Result<Option<String>, ReadError> {
    let store = storage().ok_or(ReadError::Unavailable)?;
    store.get_item(KEY).map_err(|_| ReadError::Unavailable)
}

/// The palette of the stored entry, which harms nobody if it is out of date.
pub(super) fn stored_palette() -> Option<Palette> {
    #[derive(Deserialize)]
    struct Shown {
        palette: Palette,
    }
    let shown: Shown = serde_json::from_str(&stored().ok()??).ok()?;
    Some(shown.palette)
}

pub(super) fn worked_at_start() -> Worked {
    Worked {
        fence: false,
        entry: stored().is_ok(),
    }
}

#[derive(Clone, Copy)]
pub(super) enum ReadError {
    /// There is no lock or no fence.
    Uncoordinated,
    Mismatch,
    Unavailable,
}

fn checked_entry(store: &Storage, expected: Option<&str>) -> Result<Option<Entry>, ReadError> {
    let entry: Option<Entry> = store
        .get_item(KEY)
        .map_err(|_| ReadError::Unavailable)?
        .map(|text| serde_json::from_str(&text).map_err(|_| ReadError::Mismatch))
        .transpose()?;
    let matches = match expected {
        Some(revision) if state(revision) == ERASED => entry.is_none(),
        Some(revision) if state(revision) == ERASING => false,
        None => entry.as_ref().is_none_or(|entry| entry.revision.is_none()),
        Some(expected) => entry
            .as_ref()
            .is_some_and(|entry| entry.revision.as_deref() == Some(expected)),
    };
    if matches {
        Ok(entry)
    } else {
        Err(ReadError::Mismatch)
    }
}

async fn current(store: &Storage, expected: Option<&str>) -> Result<Option<Entry>, ReadError> {
    match checked_entry(store, expected) {
        Err(ReadError::Mismatch) => {
            wait_for_settings_storage().await;
            checked_entry(store, expected)
        }
        result => result,
    }
}

async fn revision() -> Result<Option<String>, JsValue> {
    let value = read_settings_revision().await?;
    if value.is_null() {
        Ok(None)
    } else {
        value.as_string().map(Some).ok_or(JsValue::UNDEFINED)
    }
}

/// Advance the fence before touching localStorage. If the tab disappears between the two
/// writes, the old revision cannot become current again. Erase can repair that mismatch.
async fn replace(previous: Option<&str>, next: &str, write: impl FnOnce() -> bool) -> bool {
    if write_settings_revision(Some(next.to_owned()))
        .await
        .is_err()
    {
        return false;
    }
    if write() {
        return true;
    }
    // A synchronous failure leaves localStorage untouched. Roll back only in that case.
    let _ = write_settings_revision(previous.map(str::to_owned)).await;
    false
}

async fn locked<T: 'static>(action: impl AsyncFnOnce() -> T + 'static) -> Result<T, JsValue> {
    let result = Rc::new(Cell::new(None));
    let output = result.clone();
    let callback = Closure::once(move || {
        future_to_promise(async move {
            output.set(Some(action().await));
            Ok(JsValue::UNDEFINED)
        })
    });
    with_settings_lock(callback.as_ref().unchecked_ref()).await?;
    result.take().ok_or(JsValue::UNDEFINED)
}

#[wasm_bindgen(module = "/js/page.js")]
extern "C" {
    #[wasm_bindgen(catch, js_name = withSettingsLock)]
    async fn with_settings_lock(action: &js_sys::Function) -> Result<(), JsValue>;
    #[wasm_bindgen(catch, js_name = settingsToken)]
    fn settings_token() -> Result<String, JsValue>;
    #[wasm_bindgen(catch, js_name = readSettingsRevision)]
    async fn read_settings_revision() -> Result<JsValue, JsValue>;
    #[wasm_bindgen(catch, js_name = writeSettingsRevision)]
    async fn write_settings_revision(revision: Option<String>) -> Result<(), JsValue>;
    #[wasm_bindgen(js_name = waitForSettingsStorage)]
    async fn wait_for_settings_storage();
}
