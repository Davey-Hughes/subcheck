import Foundation

/// Shared user-facing formatting helpers for clocks, finding states, kinds, marks, filters, and counts.
public enum Words {
    /// Formats a timestamp to milliseconds (`H:MM:SS.mmm`), clamping negative values to zero.
    public static func exactClock(ms: Int64) -> String {
        let clamped = max(ms, 0)
        let hours = clamped / 3_600_000
        let minutes = (clamped / 60_000) % 60
        let seconds = (clamped / 1_000) % 60
        let millis = clamped % 1_000
        return "\(hours):\(padded(minutes, width: 2)):\(padded(seconds, width: 2)).\(padded(millis, width: 3))"
    }

    /// Formats a timestamp as a short row clock (`M:SS` or `H:MM:SS`), clamping negative values to zero.
    public static func shortClock(ms: Int64) -> String {
        let seconds = max(ms, 0) / 1_000
        if seconds >= 3_600 {
            return "\(seconds / 3_600):\(padded((seconds / 60) % 60, width: 2)):\(padded(seconds % 60, width: 2))"
        }
        return "\(seconds / 60):\(padded(seconds % 60, width: 2))"
    }

    /// Returns the symbol representing a finding decision state.
    public static func stateGlyph(_ state: State) -> String {
        switch state {
        case .pending:
            "●"
        case .accepted:
            "✓"
        case .rejected:
            "✕"
        }
    }

    /// Returns the user-facing label for a finding decision state.
    public static func stateWord(_ state: State) -> String {
        switch state {
        case .pending:
            "To review"
        case .accepted:
            "Accepted"
        case .rejected:
            "Rejected"
        }
    }

    /// Returns the glyph and label for an entry's state, using `◐` when members have mixed decisions.
    public static func stateLook(_ state: State?, mixed: Bool) -> (glyph: String, word: String) {
        guard let state else {
            return ("◐", "Mixed")
        }
        let glyph = mixed ? "◐" : stateGlyph(state)
        return (glyph, stateWord(state))
    }

    /// Returns the badge label for a finding detail kind.
    public static func kindLabel(_ kind: Kind) -> String {
        switch kind {
        case .line:
            checkLabel(.llm)
        case .timing:
            checkLabel(.timing)
        case .retime:
            checkLabel(.asr)
        }
    }

    /// Returns the badge label for the check that produced a finding.
    public static func checkLabel(_ check: Check) -> String {
        switch check {
        case .llm:
            "Typo"
        case .timing:
            "Timing"
        case .asr:
            "Retime"
        }
    }

    /// Returns the descriptive sentence for a finding's apply/preview mark.
    public static func markLabel(_ mark: Mark) -> String {
        switch mark {
        case let .byHand(why):
            "Left for a fix by hand: \(why)"
        case .notFound:
            "Not found in the file"
        case .wouldApply:
            "The preview would apply it"
        case .alreadyApplied:
            "The preview found it in the file already"
        case let .wouldBeByHand(why):
            "The preview would leave it for a fix by hand: \(why)"
        case .wouldNotBeFound:
            "The preview would not find it in the file"
        case let .failed(why):
            "Applying it failed: \(why)"
        case let .wouldFail(why):
            "The preview failed: \(why)"
        case .applied:
            "Applied: the fix is in the file"
        }
    }

    /// Returns the sidebar label for a list filter.
    public static func filterLabel(_ filter: Filter) -> String {
        switch filter {
        case .all:
            "All"
        case .pending:
            "To Review"
        case .accepted:
            "Accepted"
        case .rejected:
            "Rejected"
        }
    }

    /// Formats the stdout summary line printed when a review exits cleanly.
    public static func countsLine(
        title: String,
        accepted: UInt64,
        rejected: UInt64,
        pending: UInt64
    ) -> String {
        "\(title): \(accepted) accepted, \(rejected) rejected, \(pending) pending"
    }

    /// Formats the toolbar count summary for an open review.
    public static func reviewCounts(pending: UInt64, accepted: UInt64, rejected: UInt64) -> String {
        "\(pending) to review · \(accepted) accepted · \(rejected) rejected"
    }

    /// Formats a singular or plural noun count.
    public static func counted(_ count: UInt64, one: String, many: String) -> String {
        "\(count) \(count == 1 ? one : many)"
    }

    /// Formats a frame offset (`2 frames late`, `1 frame early`, `in sync`).
    public static func framesOff(_ frames: Int64) -> String {
        if frames == 0 {
            return "in sync"
        }
        let amount = counted(frames.magnitude, one: "frame", many: "frames")
        return "\(amount) \(frames > 0 ? "late" : "early")"
    }

    /// Formats a timing finding's fix summary.
    public static func fixWords(_ fix: Fix) -> String {
        switch fix {
        case let .shift(frames):
            framesOff(frames)
        case .partial:
            "partly off"
        }
    }

    /// Returns the user-facing error message for a `PlayerError`.
    public static func playerError(_ error: PlayerError) -> String {
        switch error {
        case .notOpen:
            "No video is open"
        case .noFile:
            "The video has no file open"
        case .stillOpening:
            "The video is still opening the file"
        case let .couldNotOpen(file):
            "The video could not open \(file)"
        case .noAnswer:
            "The video did not answer"
        case .hungUp:
            "The video stopped without answering"
        case .noVideo:
            "The video pane could not show video"
        case let .mpv(text):
            "The video refused: \(text)"
        case let .failed(text):
            "The video failed: \(text)"
        }
    }

    private static func padded(_ value: Int64, width: Int) -> String {
        let digits = String(value)
        if digits.count >= width {
            return digits
        }
        return String(repeating: "0", count: width - digits.count) + digits
    }
}
