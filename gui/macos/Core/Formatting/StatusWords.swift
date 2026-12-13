import Foundation

/// Translates review `Status`, `Refusal`, and `Failure` values into user-facing status bar copy.
public enum StatusWords {
    /// Returns the status bar message for a review `Status`.
    public static func describe(_ status: Status) -> String {
        switch status {
        case let .decided(state, findings, replaced, kept):
            var said = "\(Words.stateWord(state)) \(findingsCount(findings))"
            if replaced > 0 {
                said += ", replacing your wording on \(replaced) (Undo puts it back)"
            }
            if let kept {
                said += ", leaving \(kept.findings) \(stateOutcomeWord(kept.state))"
            }
            return said

        case let .cleared(findings):
            return "\(findingsCount(findings)) back to undecided"

        case let .retimeSkip(cueIndex, skipped):
            return "\(skipped ? "Skipped" : "Included") cue #\(cueIndex + 1)"

        case let .undone(findings, labels):
            return "Undone: \(findingsCount(findings)) in \(labels.joined(separator: ", "))"

        case let .inherited(label, findings, state):
            if findings == 1 {
                return "\(label): a new finding took its row's decision, \(stateOutcomeWord(state)) (Undo puts it back)"
            }
            return "\(label): \(findings) new findings took their rows' decisions (Undo puts them back)"

        case let .replaced(label, gone):
            let tail = gone ? "that finding is gone" : "your decision went to its new finding"
            return "\(label) was checked again; \(tail)"

        case let .editEnded(label):
            return "\(label) was checked again; its finding changed, so the edit ended"

        case let .refused(why):
            return describe(why)

        case let .queuedAgain(label):
            return "\(label) will be checked again when the check under way ends"

        case let .checkingAgain(label):
            return "Checking \(label) again…"

        case let .noSuchFile(label):
            return "\(label) is not on disk, so it was not checked again"

        case .openingView:
            return "Opening the view…"

        case let .scanNothing(files, cached):
            if files == 0 {
                return "No MKV files found."
            }
            let count = cached > 0 ? cached : files
            if count == 1 {
                return "All 1 file is already checked."
            }
            return "All \(count) files are already checked."

        case .scanCancelled:
            return "Check cancelled."

        case .applyCancelled:
            return "Apply cancelled."

        case let .opening(label, atMs, play):
            let base = "Opening \(label) at \(Words.exactClock(ms: atMs))"
            return play ? "\(base), will play" : base

        case let .notAnswering(label):
            return "\(label): the share isn't answering, still waiting"

        case let .stoppedWaiting(label):
            return "Stopped waiting for \(label)"

        case let .opened(paused):
            return paused ? "Showing it, paused" : "Playing"

        case let .played(state):
            return "\(state.paused ? "Paused" : "Playing") at \(Words.exactClock(ms: state.atMs))"

        case .closed:
            return "Video closed"

        case let .following(on):
            return on
                ? "The video follows the selection"
                : "The video stays put; Show in Video or a double-click shows a row"

        case let .notOpen(asked):
            return asked == .playback
                ? "No video is open; Show in Video opens one"
                : "No video is open"

        case .noFile:
            return "The video has no file open; Show in Video opens one"

        case .stillOpening:
            return "The video is still opening the file"

        case let .couldNotOpen(label):
            return "The video could not open \(label)"

        case .noAnswer:
            return "The video did not answer"

        case .hungUp:
            return "The video stopped without answering"

        case .noVideo:
            return "The video pane could not show video"

        case let .failed(what, error):
            return describe(what, error: error)

        case let .warned(first, more):
            return more == 0 ? first : "\(first) (and \(more) more)"

        case let .lineBreak(message):
            return message
        }
    }

    /// Returns the user-facing explanation for a `Refusal`.
    public static func describe(_ refusal: Refusal) -> String {
        switch refusal {
        case .selectionStays:
            "That finding changed; the selection stays"
        case let .notInView(label):
            "\(label) is not in this view"
        case .timingFix:
            "A timing fix is accepted or rejected, not reworded"
        case .retimeApplied:
            "This retime is already applied; restore .orig or recheck to change skips"
        case let .retimeSkipConflict(reason):
            "Cannot change cue skip: \(reason)"
        case .emptyWording:
            "The wording cannot be empty"
        case .editOutOfDate:
            "The edit is out of date; nothing was decided"
        case let .already(state):
            "Already \(stateOutcomeWord(state))"
        case .nothingToClear:
            "Nothing to put back: none of it is decided"
        case .nothingToUndo:
            "Nothing to undo"
        case .lastFile:
            "This is the last episode"
        case .firstFile:
            "This is the first episode"
        case let .fileMissing(path):
            "The file is missing: \(path)"
        case .nothingToOpen:
            "Nothing to show: no line of this track moves"
        case .scanRunning:
            "A check is still running"
        case .applyRunning:
            "Fixes are still being applied"
        case .alreadyApplying:
            "Fixes are being applied already"
        case .noAcceptedFixes:
            "No accepted fixes to apply"
        case let .beingChecked(label):
            "\(label) is being checked now"
        case let .noFindingsShown(label):
            "No findings of \(label) are shown"
        }
    }

    /// Returns the leading failure phrase for a `Failure` category.
    public static func describe(_ failure: Failure) -> String {
        switch failure {
        case .save:
            "Not saved"
        case .switch:
            "Could not open that view"
        case let .readBack(label):
            "Could not read \(label) back"
        case .recheck:
            "Could not check again"
        case .scan:
            "Could not start check"
        case .apply:
            "Could not apply"
        case .mpv:
            "The video refused"
        case .player:
            "The video failed"
        }
    }

    /// Returns the full failure message combining a `Failure` category and underlying error text.
    public static func describe(_ failure: Failure, error: String) -> String {
        "\(describe(failure)): \(error)"
    }

    private static func findingsCount(_ count: UInt64) -> String {
        Words.counted(count, one: "finding", many: "findings")
    }

    private static func stateOutcomeWord(_ state: State) -> String {
        state == .pending ? "to review" : Words.stateWord(state).lowercased()
    }
}
