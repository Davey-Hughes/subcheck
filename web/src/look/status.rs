//! What an action or a job came to, or why it did nothing, in the foot's words.

use subcheck_core::review::status::{Failure, Kept, Refusal, Status};
use subcheck_core::review::words::words;
use subcheck_core::store::State;

use super::job::found;

/// `statusWords`. A message this page is never sent has review's own words, which name the
/// terminal's keys: those of a video, of fixes put in a file, of a retime's skips and of a line-break
/// offer.
pub fn status(status: &Status) -> String {
    match status {
        Status::Decided {
            state,
            findings,
            replaced,
            kept,
        } => {
            let decided = match state {
                State::Pending => "To review",
                State::Accepted => "Accepted",
                State::Rejected => "Rejected",
            };
            let replacing = match replaced {
                0 => String::new(),
                n => format!(", replacing your wording on {n} (Undo puts it back)"),
            };
            let leaving = match kept {
                None => String::new(),
                Some(Kept { findings, state }) => format!(", leaving {findings} {}", left(*state)),
            };
            format!("{decided} {}{replacing}{leaving}", found(*findings))
        }
        Status::Cleared { findings } => format!("{} back to undecided", found(*findings)),
        Status::Undone { findings, labels } => {
            format!("Undone: {} in {}", found(*findings), labels.join(", "))
        }
        Status::Inherited {
            label,
            findings: 1,
            state,
        } => format!(
            "{label}: a new finding took its row's decision, {} (Undo puts it back)",
            left(*state)
        ),
        Status::Inherited {
            label, findings, ..
        } => format!(
            "{label}: {findings} new findings took their rows' decisions (Undo puts them back)"
        ),
        Status::Replaced { label, gone: true } => {
            format!("{label} was checked again; that finding is gone")
        }
        Status::Replaced { label, gone: false } => {
            format!("{label} was checked again; your decision went to its new finding")
        }
        Status::EditEnded { label } => {
            format!("{label} was checked again; its finding changed, so the edit ended")
        }
        Status::Refused(why) => refused(why).unwrap_or_else(|| words(status)),
        Status::QueuedAgain { label } => {
            format!("{label} will be checked again when the check under way ends")
        }
        Status::CheckingAgain { label } => format!("Checking {label} again…"),
        // A file is missing here when it is not open: it can well be on the disk.
        Status::NoSuchFile { label } => {
            format!("{label} is not open, so it was not checked again")
        }
        Status::OpeningView => "Opening the view…".into(),
        Status::ScanNothing { files: 0, .. } => "No MKV files found.".into(),
        Status::ScanNothing { files, cached } => match if *cached > 0 { cached } else { files } {
            1 => "All 1 file is already checked.".into(),
            all => format!("All {all} files are already checked."),
        },
        Status::ScanCancelled => "Check cancelled.".into(),
        Status::Failed { what, error } => failed(what, error).unwrap_or_else(|| words(status)),
        Status::Warned { first, more: 0 } => first.clone(),
        Status::Warned { first, more } => format!("{first} (and {more} more)"),
        Status::LineBreak { .. }
        | Status::RetimeSkip { .. }
        | Status::ApplyCancelled
        | Status::Opening { .. }
        | Status::NotAnswering { .. }
        | Status::StoppedWaiting { .. }
        | Status::Opened { .. }
        | Status::Played(_)
        | Status::Closed
        | Status::Following { .. }
        | Status::NotOpen { .. }
        | Status::NoFile
        | Status::StillOpening
        | Status::CouldNotOpen { .. }
        | Status::NoAnswer
        | Status::HungUp
        | Status::NoVideo => words(status),
    }
}

/// `left`: a decision as the end of a sentence has it.
fn left(state: State) -> &'static str {
    match state {
        State::Pending => "to review",
        State::Accepted => "accepted",
        State::Rejected => "rejected",
    }
}

/// `refused`: why an action did nothing; `None` for one this page does not have.
fn refused(why: &Refusal) -> Option<String> {
    Some(match why {
        Refusal::SelectionStays => "That finding changed; the selection stays".into(),
        Refusal::NotInView { label } => format!("{label} is not in this view"),
        Refusal::TimingFix => "A timing fix is accepted or rejected, not reworded".into(),
        Refusal::EmptyWording => "The wording cannot be empty".into(),
        Refusal::EditOutOfDate => "The edit is out of date; nothing was decided".into(),
        Refusal::Already { state } => format!("Already {}", left(*state)),
        Refusal::NothingToClear => "Nothing to put back: none of it is decided".into(),
        Refusal::NothingToUndo => "Nothing to undo".into(),
        Refusal::LastFile => "This is the last episode".into(),
        Refusal::FirstFile => "This is the first episode".into(),
        Refusal::ScanRunning => "A check is still running".into(),
        Refusal::NoAcceptedFixes => "No accepted fixes to apply".into(),
        Refusal::BeingChecked { label } => format!("{label} is being checked now"),
        Refusal::NoFindingsShown { label } => format!("No findings of {label} are shown"),
        Refusal::RetimeApplied
        | Refusal::RetimeSkipConflict { .. }
        | Refusal::FileMissing { .. }
        | Refusal::NothingToOpen
        | Refusal::ApplyRunning
        | Refusal::AlreadyApplying => return None,
    })
}

/// `failed`: what failed, and why; `None` for the player, which this page does not have.
fn failed(what: &Failure, error: &str) -> Option<String> {
    Some(match what {
        Failure::Save => format!("Not saved: {error}"),
        Failure::Switch => format!("Could not open that view: {error}"),
        Failure::ReadBack { label } => format!("Could not read {label} back: {error}"),
        Failure::Recheck => format!("Could not check again: {error}"),
        Failure::Scan => format!("Could not start check: {error}"),
        Failure::Apply => format!("Could not apply: {error}"),
        Failure::Mpv | Failure::Player => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decided(state: State, findings: usize, replaced: usize, kept: Option<Kept>) -> Status {
        Status::Decided {
            state,
            findings,
            replaced,
            kept,
        }
    }

    #[test]
    fn a_decision_says_what_it_did() {
        let kept = |findings, state| Some(Kept { findings, state });
        let undone = |findings, labels: &[&str]| Status::Undone {
            findings,
            labels: labels.iter().map(ToString::to_string).collect(),
        };
        let inherited = |findings, state| Status::Inherited {
            label: "E04".into(),
            findings,
            state,
        };
        for (of, words) in [
            (decided(State::Accepted, 3, 0, None), "Accepted 3 findings"),
            (decided(State::Rejected, 1, 0, None), "Rejected 1 finding"),
            (
                decided(State::Accepted, 1, 1, None),
                "Accepted 1 finding, replacing your wording on 1 (Undo puts it back)",
            ),
            (
                decided(State::Accepted, 2, 0, kept(1, State::Rejected)),
                "Accepted 2 findings, leaving 1 rejected",
            ),
            (
                decided(State::Rejected, 4, 2, kept(3, State::Pending)),
                "Rejected 4 findings, replacing your wording on 2 (Undo puts it back), leaving 3 \
                 to review",
            ),
            (
                Status::Cleared { findings: 3 },
                "3 findings back to undecided",
            ),
            (
                Status::Cleared { findings: 1 },
                "1 finding back to undecided",
            ),
            (undone(1, &["E04"]), "Undone: 1 finding in E04"),
            (undone(2, &["E05", "E04"]), "Undone: 2 findings in E05, E04"),
            (
                inherited(1, State::Accepted),
                "E04: a new finding took its row's decision, accepted (Undo puts it back)",
            ),
            (
                inherited(2, State::Rejected),
                "E04: 2 new findings took their rows' decisions (Undo puts them back)",
            ),
        ] {
            assert_eq!(status(&of), words);
        }
    }

    #[test]
    fn a_check_says_what_it_did_to_the_review() {
        let label = || "E02".to_string();
        let nothing = |files, cached| Status::ScanNothing { files, cached };
        let warned = |more| Status::Warned {
            first: "warning: /m/lost: skipped".into(),
            more,
        };
        for (of, words) in [
            (
                Status::Replaced {
                    label: label(),
                    gone: false,
                },
                "E02 was checked again; your decision went to its new finding",
            ),
            (
                Status::Replaced {
                    label: label(),
                    gone: true,
                },
                "E02 was checked again; that finding is gone",
            ),
            (
                Status::EditEnded { label: label() },
                "E02 was checked again; its finding changed, so the edit ended",
            ),
            (
                Status::QueuedAgain { label: label() },
                "E02 will be checked again when the check under way ends",
            ),
            (
                Status::CheckingAgain { label: label() },
                "Checking E02 again…",
            ),
            (
                Status::NoSuchFile { label: label() },
                "E02 is not open, so it was not checked again",
            ),
            (Status::OpeningView, "Opening the view…"),
            (nothing(0, 0), "No MKV files found."),
            (nothing(1, 1), "All 1 file is already checked."),
            (nothing(5, 5), "All 5 files are already checked."),
            (Status::ScanCancelled, "Check cancelled."),
            (warned(0), "warning: /m/lost: skipped"),
            (warned(3), "warning: /m/lost: skipped (and 3 more)"),
        ] {
            assert_eq!(status(&of), words);
        }
    }

    #[test]
    fn an_action_that_did_nothing_says_why() {
        let label = || "E02".to_string();
        for (why, words) in [
            (
                Refusal::SelectionStays,
                "That finding changed; the selection stays",
            ),
            (
                Refusal::NotInView { label: label() },
                "E02 is not in this view",
            ),
            (
                Refusal::TimingFix,
                "A timing fix is accepted or rejected, not reworded",
            ),
            (Refusal::EmptyWording, "The wording cannot be empty"),
            (
                Refusal::EditOutOfDate,
                "The edit is out of date; nothing was decided",
            ),
            (
                Refusal::Already {
                    state: State::Accepted,
                },
                "Already accepted",
            ),
            (
                Refusal::Already {
                    state: State::Rejected,
                },
                "Already rejected",
            ),
            (
                Refusal::Already {
                    state: State::Pending,
                },
                "Already to review",
            ),
            (
                Refusal::NothingToClear,
                "Nothing to put back: none of it is decided",
            ),
            (Refusal::NothingToUndo, "Nothing to undo"),
            (Refusal::LastFile, "This is the last episode"),
            (Refusal::FirstFile, "This is the first episode"),
            (Refusal::ScanRunning, "A check is still running"),
            (Refusal::NoAcceptedFixes, "No accepted fixes to apply"),
            (
                Refusal::BeingChecked { label: label() },
                "E02 is being checked now",
            ),
            (
                Refusal::NoFindingsShown { label: label() },
                "No findings of E02 are shown",
            ),
        ] {
            assert_eq!(status(&Status::Refused(why)), words);
        }
    }

    #[test]
    fn what_failed_says_why() {
        for (what, words) in [
            (Failure::Save, "Not saved: disk full"),
            (Failure::Switch, "Could not open that view: disk full"),
            (
                Failure::ReadBack {
                    label: "E02".into(),
                },
                "Could not read E02 back: disk full",
            ),
            (Failure::Recheck, "Could not check again: disk full"),
            (Failure::Scan, "Could not start check: disk full"),
            (Failure::Apply, "Could not apply: disk full"),
        ] {
            let error = "disk full".into();
            assert_eq!(status(&Status::Failed { what, error }), words);
        }
    }

    #[test]
    fn a_message_the_page_is_never_sent_is_said_all_the_same() {
        let error = "no such program".into();
        for (of, words) in [
            (Status::Closed, "closed mpv"),
            (
                Status::Refused(Refusal::ApplyRunning),
                "apply is still running",
            ),
            (
                Status::Failed {
                    what: Failure::Player,
                    error,
                },
                "no such program",
            ),
        ] {
            assert_eq!(status(&of), words);
        }
    }
}
