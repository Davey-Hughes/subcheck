//! What the page and the worker say to each other.

use std::ops::Range;

use serde::{Deserialize, Serialize};

/// The page to the worker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Ask {
    /// The person's settings, at the start and at each change.
    Settings(Box<Settings>),
    /// Files the person opened, the [`File`](https://developer.mozilla.org/docs/Web/API/File)s
    /// beside it in the same order.
    Open {
        files: Vec<Opened>,
        /// The folders they came in, which have no other files now.
        folders: Vec<String>,
    },
    /// Scan every opened file.
    Scan(Replacing),
    /// Check the file at `path` again, once asked.
    Recheck {
        path: String,
        replacing: Replacing,
    },
    Act(Act),
    /// Make the accepted fixes in copies of the subtitle tracks, to download.
    Fixes,
    /// The whole database, to download.
    Export,
    /// Take in the database file beside it. Without `replace`, one that would take decisions out of
    /// sight is left, and [`Told::AtStake`] asks.
    Import {
        replace: bool,
    },
    /// Forget every run, finding and decision.
    Erase,
    /// What models a service lists.
    Models(Service),
}

/// What becomes of a file whose check here was made of another file, or of this one before it was
/// changed, and has decisions, which a check of it now would replace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Replacing {
    /// With any such file nothing is checked, and [`Told::AtStake`] asks.
    Ask,
    LeaveOut,
    Replace,
}

/// What waits for the person's word ([`Told::AtStake`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Waiting {
    /// A scan, with the number of open files that have no decision at stake.
    Scan {
        others: usize,
    },
    /// A new check of the file at this path.
    Check(String),
    Import,
}

/// What the person does in review: the actions of `subcheck_core::review` that the page has.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Act {
    Select(Key),
    Move(i32),
    Toggle(Key),
    Find { query: String, back: bool },
    Show(Shown),
    NextFile,
    PreviousFile,
    Accept,
    Reject,
    Clear,
    Undo,
    Edit,
    Reword(String),
    CancelEdit,
    Files(bool),
    SelectFile(String),
    FileFindings,
    OpenFolder(String),
    Answer(bool),
    Cancel,
    Dismiss,
}

/// What names a line of the list.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Key {
    Row(Vec<u64>),
    Member(u64),
}

/// Which findings the list shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shown {
    #[default]
    All,
    Only(State),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum State {
    Pending,
    Accepted,
    Rejected,
}

/// A file the person opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opened {
    /// By the folder that was opened: `/Show/Season 1/E01.mkv`, or `/E01.mkv` for one alone.
    pub path: String,
    pub size: u64,
    /// Milliseconds since 1970, as a browser has it.
    pub modified: i64,
}

/// What the person has set, kept in the browser's `localStorage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub services: Services,
    pub chosen: Llm,
    /// Subtitle languages to check, as ISO 639-2 codes with spaces between.
    pub langs: String,
    /// LLM calls at once; the library's own number when `None`.
    pub jobs: Option<usize>,
    /// Subtitle lines per call at most, for a model that can hold few; as many as the library
    /// finds to fit when `None`.
    pub lines: Option<usize>,
}

/// Each service's own settings, so that changing service keeps them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Services {
    pub claude: Access,
    pub openai: Access,
    pub openrouter: Access,
    pub ollama: Access,
    pub other: Access,
}

/// An LLM service.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Llm {
    #[default]
    Claude,
    OpenAi,
    OpenRouter,
    Ollama,
    Other,
}

/// How to call a service.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Access {
    pub key: String,
    pub model: String,
    /// Only for `Other`: its `/v1` address.
    pub url: String,
}

/// A service with how to call it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Service {
    pub which: Llm,
    pub access: Access,
}

/// The worker to the page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Told {
    /// It has started and takes [`Ask`]s; with `kept` the database outlives the tab.
    Ready {
        kept: bool,
    },
    /// It cannot go on, and why.
    Stopped(String),
    /// What follows is of a list begun anew.
    Reset,
    View(Box<View>),
    /// How many files are open, in all.
    Opened {
        files: usize,
    },
    /// What is `waiting` would replace the decisions of these, and is done only once the person says
    /// so.
    AtStake {
        stakes: Vec<Stake>,
        waiting: Waiting,
    },
    /// Every record is gone, but with `traces` the space they took could not be cleared.
    Erased {
        traces: bool,
    },
    /// An import is done: what came in, and what did not.
    Imported(Imported),
    /// A file to save, its bytes beside it.
    Save {
        name: String,
    },
    /// The fixes are saved: the commands that put them in the MKVs.
    Fixed {
        commands: Vec<String>,
    },
    Models {
        which: Llm,
        names: Result<Vec<String>, String>,
    },
    Failed(String),
}

/// Decisions that a check or an import would replace: those on the files of a folder, or of a file
/// opened alone.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Stake {
    /// The folder's name, or the file's.
    pub name: String,
    pub files: usize,
    pub decisions: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Imported {
    pub words: String,
    /// Each file whose records were left out, and why.
    pub left_out: Vec<(String, String)>,
    pub warnings: Vec<String>,
}

/// What changed of what the page shows. `None` is no change.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct View {
    pub rows: Option<Splice<Row>>,
    pub files: Option<Splice<FileRow>>,
    pub detail: Option<Option<Detail>>,
    pub logs: Option<Vec<String>>,
    pub folders: Option<Vec<Folder>>,
    pub summary: Summary,
}

/// The `removed` items at `at` give way to `inserted`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Splice<T> {
    pub at: usize,
    pub removed: usize,
    pub inserted: Vec<T>,
}

impl<T> Splice<T> {
    pub fn apply(self, items: &mut Vec<T>) {
        items.splice(self.at..self.at + self.removed, self.inserted);
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)] // they are of separate things, not states of one
pub struct Summary {
    /// A view is open; none is before the first scan.
    pub any: bool,
    pub title: String,
    pub selected: Option<usize>,
    pub file_selected: Option<usize>,
    pub pending: usize,
    pub accepted: usize,
    pub rejected: usize,
    pub shown: Shown,
    /// The files are listed, not the findings.
    pub files: bool,
    pub busy: bool,
    /// The last scan was cancelled or failed as a whole.
    pub cut_short: bool,
    /// The scan or the like under way, or how the last one ended.
    pub job: Option<String>,
    /// Of the files the scan checks, those done.
    pub done: Option<(usize, usize)>,
    /// What the LLM calls behind the view used.
    pub spent: Option<String>,
    pub status: Option<String>,
    pub question: Option<String>,
    /// The wording an edit under way starts from, and what it is of.
    pub edit: Option<(Key, String)>,
}

/// A line of the findings.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Row {
    pub key: Key,
    pub state: Option<State>,
    pub member: bool,
    pub expanded: bool,
    /// How many findings it stands for, of how many: `(1, 1)` for one alone.
    pub count: (usize, usize),
    pub label: String,
    pub at: String,
    pub original: Changed,
    pub wording: Changed,
    /// What it says of a whole track, in place of the two wordings.
    pub track: Option<String>,
    pub mark: Option<String>,
    pub note: Option<String>,
}

/// A line with the part of it that differs from the other wording, in characters.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Changed {
    pub text: String,
    pub part: Range<usize>,
}

impl Changed {
    /// The text before the part, the part, and the text after it.
    pub fn cut(&self) -> (&str, &str, &str) {
        let at = |n: usize| {
            let mut chars = self.text.char_indices();
            chars.nth(n).map_or(self.text.len(), |(i, _)| i)
        };
        let (from, to) = (at(self.part.start), at(self.part.end));
        (&self.text[..from], &self.text[from..to], &self.text[to..])
    }
}

/// The selected finding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Detail {
    pub label: String,
    pub file: String,
    pub group: Option<String>,
    pub place: String,
    pub warnings: Vec<String>,
    pub state: State,
    pub state_words: String,
    pub original: Changed,
    pub wording: Changed,
    pub reason: String,
    pub before: Vec<String>,
    pub after: Vec<String>,
    /// What there is to say of a whole track's fix.
    pub lines: Vec<String>,
    pub editable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FileRow {
    pub path: String,
    pub label: String,
    pub stage: String,
    pub failed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Folder {
    pub path: String,
    pub name: String,
    pub to_review: usize,
    pub open: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_cut_by_characters_not_bytes() {
        let line = Changed {
            text: "Café befor nine".into(),
            part: 5..10,
        };
        assert_eq!(line.cut(), ("Café ", "befor", " nine"));
        let whole = Changed {
            text: "é".into(),
            part: 0..1,
        };
        assert_eq!(whole.cut(), ("", "é", ""));
    }

    #[test]
    fn a_splice_replaces_what_it_removes() {
        let mut items = vec![1, 2, 3, 4];
        Splice {
            at: 1,
            removed: 2,
            inserted: vec![9],
        }
        .apply(&mut items);
        assert_eq!(items, [1, 9, 4]);
    }
}
