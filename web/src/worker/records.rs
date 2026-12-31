//! The records as a whole: given out as one file, taken in from one, and erased.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use jiff::Timestamp;
use subcheck_core::store::{CarryKey, LeftOut, Missing, Store};
use web_sys::File;

use super::{AtStake, Worker, files, tell};
use crate::msg::{Imported, Told, Waiting};
use crate::{look, place};

impl Worker {
    pub(super) fn export(&self) -> anyhow::Result<()> {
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

    pub(super) fn import(&self, file: &File, replace: bool) -> anyhow::Result<()> {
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

    pub(super) fn erase(&self) -> anyhow::Result<()> {
        let traces = match self.clear_records() {
            Ok(traces) => traces,
            Err(why) => {
                tell(&Told::EraseRefused(format!("{why:#}")), None);
                return Ok(());
            }
        };
        tell(&Told::Erased { traces }, None);
        self.reopen()
    }

    fn clear_records(&self) -> anyhow::Result<bool> {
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
        Ok(cleared.is_err())
    }
}
