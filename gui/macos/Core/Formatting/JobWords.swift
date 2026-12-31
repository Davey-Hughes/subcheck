import Foundation

/// Presentation copy and button labels for a confirmation `Question` sheet.
public struct QuestionPresentation: Equatable, Sendable {
    public enum Kind: String, Equatable, Sendable {
        case apply
        case recheck
        case quit
    }

    public let kind: Kind
    public let title: String
    public let heading: String
    public let body: String
    public let acceptLabel: String
    public let cancelLabel: String
    public let canPreview: Bool

    public init(
        kind: Kind,
        title: String,
        heading: String,
        body: String,
        acceptLabel: String,
        cancelLabel: String,
        canPreview: Bool
    ) {
        self.kind = kind
        self.title = title
        self.heading = heading
        self.body = body
        self.acceptLabel = acceptLabel
        self.cancelLabel = cancelLabel
        self.canPreview = canPreview
    }
}

/// Formats job progress, toolbar subtitles, confirmation questions, row marks, and LLM spend summaries.
public enum JobWords {
    private static let posixLocale = Locale(identifier: "en_US_POSIX")

    /// Formats the toolbar subtitle from the active/last `Job`, what a running scan waits on, and the
    /// review counts string.
    public static func toolbarSummary(job: Job?, waiting: Wait? = nil, counts: String) -> String {
        guard let job else {
            return counts
        }
        let summary = jobSummary(job, waiting: waiting)
        if isJobRunning(job) || counts.isEmpty {
            return summary
        }
        return "\(summary) · \(counts)"
    }

    /// Returns `true` when `job` represents an active in-flight task.
    public static func isJobRunning(_ job: Job) -> Bool {
        switch job {
        case .preparingScan, .preparingApply, .scanning, .applying:
            true
        case .scanDone, .scanCancelled, .scanFailed, .applyDone, .applyCancelled, .applyFailed:
            false
        }
    }

    /// Formats a `Job` into the window's summary text. `waiting`, what a running scan waits on, comes
    /// after how far it is, which stays: one call can wait for minutes while the others go on. It
    /// takes the place of a count's files, to keep the line short.
    public static func jobSummary(_ job: Job, waiting: Wait? = nil) -> String {
        switch job {
        case let .preparingScan(stage, cancelling):
            if cancelling {
                return "Canceling check…"
            }
            switch stage {
            case .starting:
                return "Starting check…"
            case .scanningFolders:
                return "Scanning folders…"
            case let .waiting(wait):
                return waitLine(wait)
            }

        case let .preparingApply(_, cancelling):
            return cancelling ? "Canceling…" : "Loading folder…"

        case let .scanning(_, _, done, queued, failed, findings, underWay, _, cancelling):
            if cancelling {
                return queued > 1 ? "Canceling check… · \(done)/\(queued)" : "Canceling check…"
            }
            let active = underWay.map { "\($0.file) (\(checkingWord($0.stage)))" }
            if waiting == nil && queued == 0 && active.isEmpty && findings == 0 && failed == 0 {
                return "Checking…"
            }
            var parts: [String] = []
            if queued == 1 && !active.isEmpty {
                parts.append("Checking \(active.joined(separator: ", "))")
            } else {
                parts.append(queued == 0 ? "Checking…" : "Checking \(done)/\(queued)")
                if waiting == nil && !active.isEmpty {
                    parts.append(active.joined(separator: ", "))
                }
            }
            if let waiting {
                parts.append(waitLine(waiting))
            }
            parts.append(findingsCount(findings))
            if failed > 0 {
                parts.append("\(failed) failed")
            }
            return parts.joined(separator: " · ")

        case let .scanDone(_, summary):
            if summary.checked == 0 {
                return summary.failed == 0
                    ? "Check finished · 0 episodes"
                    : "Check finished · \(summary.failed) failed"
            }
            var parts = [
                "Checked \(episodesCount(summary.checked))",
                findingsCount(summary.findings),
            ]
            if summary.failed > 0 {
                parts.append("\(summary.failed) failed")
            }
            return parts.joined(separator: " · ")

        case let .scanCancelled(_, summary):
            var parts = ["Check canceled"]
            if summary.checked > 0 {
                parts.append("Checked \(episodesCount(summary.checked))")
                parts.append(findingsCount(summary.findings))
            }
            if summary.failed > 0 {
                parts.append("\(summary.failed) failed")
            }
            return parts.joined(separator: " · ")

        case let .scanFailed(_, _, error):
            return "Check failed: \(error)"

        case let .applying(kind, done, queued, at, soFar, cancelling):
            if cancelling {
                let noun = applyLowerNoun(kind)
                return queued > 0 ? "Canceling \(noun)… · \(done)/\(queued)" : "Canceling \(noun)…"
            }
            let verb = applyVerb(kind)
            var parts: [String] = []
            if case .starting = at, queued == 0 {
                parts.append("\(verb)…")
            } else {
                parts.append("\(verb) \(done)/\(queued)")
                switch at {
                case let .on(file, stage):
                    parts.append("\(file) (\(applyStageWord(stage)))")
                case let .before(file):
                    parts.append("before \(file)")
                case .finishing:
                    parts.append("finishing")
                case .starting:
                    parts.append("starting")
                }
            }
            if soFar.fixed > 0 {
                parts.append(applySoFarWord(kind, fixed: soFar.fixed))
            }
            appendApplyOutcomes(&parts, summary: soFar)
            return parts.joined(separator: " · ")

        case let .applyDone(kind, summary, _, _):
            var parts = [applyDoneHead(kind, summary: summary)]
            appendApplyOutcomes(&parts, summary: summary)
            return parts.joined(separator: " · ")

        case let .applyCancelled(kind, summary, _, _):
            var parts = ["\(applyTitleNoun(kind)) canceled"]
            appendApplyCancelledProgress(&parts, kind: kind, summary: summary)
            appendApplyOutcomes(&parts, summary: summary)
            return parts.joined(separator: " · ")

        case let .applyFailed(kind, error):
            return "\(applyTitleNoun(kind)) failed: \(error)"
        }
    }

    /// Builds confirmation dialog copy for a `Question`.
    public static func questionCopy(_ question: Question) -> QuestionPresentation {
        switch question {
        case let .apply(fixes, files, applied):
            var lines = ["Originals are kept beside the modified files (.orig)."]
            if applied == 1 {
                lines.append("1 of these is already in its file.")
            } else if applied > 1 {
                lines.append("\(applied) of these are already in their files.")
            }
            lines.append("You can keep reviewing while this runs.")
            return QuestionPresentation(
                kind: .apply,
                title: "Apply Fixes",
                heading: "Apply \(fixesCount(fixes)) to \(episodesCount(files))?",
                body: lines.joined(separator: "\n"),
                acceptLabel: "Apply Fixes",
                cancelLabel: "Cancel",
                canPreview: true
            )

        case let .recheck(label, backend):
            let body = backend == "asr"
                ? "This runs ASR retiming again. You can keep reviewing while it runs."
                : "This calls the language model, which can cost money. You can keep reviewing while it runs."
            return QuestionPresentation(
                kind: .recheck,
                title: "Check Episode Again",
                heading: "Check \(label) again with \(backend)?",
                body: body,
                acceptLabel: "Check Again",
                cancelLabel: "Cancel",
                canPreview: false
            )

        case let .quit(stopping):
            return QuestionPresentation(
                kind: .quit,
                title: "Stop and Quit",
                heading: quitHeading(stopping),
                body: quitBody(stopping),
                acceptLabel: "Stop and Quit",
                cancelLabel: "Keep Working",
                canPreview: false
            )
        }
    }

    /// Formats LLM call, token, and API cost summary lines (empty when `calls == 0`).
    public static func spentLines(_ spent: Spent) -> [String] {
        guard spent.calls > 0 else {
            return []
        }
        var lines: [String] = []
        let calls = Words.counted(spent.calls, one: "call", many: "calls")
        if spent.unreported == 0 {
            lines.append(calls)
        } else if spent.unreported == spent.calls {
            lines.append("\(calls) (none reported usage)")
        } else {
            lines.append("\(calls) (\(spent.unreported) reported no usage)")
        }
        if spent.calls > spent.unreported {
            lines.append("\(tokensWord(spent.inputTokens)) in / \(tokensWord(spent.outputTokens)) out tokens")
        }
        if spent.priced > 0 {
            let floor = spent.priced < spent.calls ? "at least " : ""
            lines.append("\(floor)\(dollarsWord(spent.costUsd)) at API prices")
        }
        return lines
    }

    /// Returns the short row badge label for a `MarkKind`.
    public static func markKindLabel(_ kind: MarkKind) -> String {
        switch kind {
        case .byHand:
            "By hand"
        case .notFound:
            "Not found"
        case .wouldApply:
            "Would apply"
        case .alreadyApplied:
            "Already applied"
        case .wouldBeByHand:
            "Would be by hand"
        case .wouldNotBeFound:
            "Would not be found"
        case .failed:
            "Failed"
        case .wouldFail:
            "Would fail"
        case .applied:
            "Applied"
        }
    }

    /// Formats a finding row's mark counts across its `shown` members.
    public static func entryMarksText(_ marks: [MarkCount], shown: UInt64) -> String {
        guard !marks.isEmpty else {
            return ""
        }
        if marks.count == 1 && marks[0].findings == shown {
            return markKindLabel(marks[0].kind)
        }
        return marks.map { "\(markKindLabel($0.kind)) \($0.findings)" }.joined(separator: " · ")
    }

    private static func episodesCount(_ n: UInt64) -> String {
        Words.counted(n, one: "episode", many: "episodes")
    }

    private static func fixesCount(_ n: UInt64) -> String {
        Words.counted(n, one: "fix", many: "fixes")
    }

    private static func findingsCount(_ n: UInt64) -> String {
        Words.counted(n, one: "finding", many: "findings")
    }

    private static func applyStageWord(_ stage: ApplyStage) -> String {
        switch stage {
        case .plan:
            "plan"
        case .remux:
            "remux"
        case .check:
            "check"
        case .swap:
            "swap"
        }
    }

    private static func checkingWord(_ stage: Checking) -> String {
        switch stage {
        case .queued:
            "queued"
        case .reading:
            "reading"
        case let .asking(answered, chunks):
            "asking \(answered)/\(chunks)"
        }
    }

    private static func waitLine(_ wait: Wait) -> String {
        switch wait {
        case let .keyCommand(line), let .asking(line), let .loading(line):
            line
        }
    }

    private static func applyTitleNoun(_ kind: ApplyKind) -> String {
        switch kind {
        case .apply:
            "Apply"
        case .dryRun:
            "Preview"
        case .tracksOnly:
            "Export"
        case .check:
            "Check"
        }
    }

    private static func applyLowerNoun(_ kind: ApplyKind) -> String {
        applyTitleNoun(kind).lowercased()
    }

    private static func applyVerb(_ kind: ApplyKind) -> String {
        switch kind {
        case .apply:
            "Applying"
        case .dryRun:
            "Previewing"
        case .tracksOnly:
            "Exporting"
        case .check:
            "Checking"
        }
    }

    private static func applySoFarWord(_ kind: ApplyKind, fixed: UInt64) -> String {
        switch kind {
        case .apply:
            "\(fixed) applied"
        case .dryRun:
            "\(fixed) would apply"
        case .tracksOnly:
            "\(fixed) exported"
        case .check:
            "\(fixed) verified"
        }
    }

    private static func applyQuitBody(_ kind: ApplyKind) -> String {
        switch kind {
        case .apply:
            "The episode under way is left as it was; finished episodes stay applied."
        case .dryRun, .check:
            "Nothing has been written to any file."
        case .tracksOnly:
            "Already exported tracks stay on disk; original files are untouched."
        }
    }

    private static func applyDoneHead(_ kind: ApplyKind, summary: ApplySummary) -> String {
        switch kind {
        case .apply:
            if summary.fixed == 0 && summary.remuxed == 0 {
                return "No fixes written"
            }
            return "Applied \(fixesCount(summary.fixed)) in \(episodesCount(summary.remuxed))"
        case .dryRun:
            return "Preview: \(summary.fixed) would apply"
        case .tracksOnly:
            return summary.fixed == 0 ? "No tracks exported" : "Exported \(fixesCount(summary.fixed))"
        case .check:
            return summary.fixed == 0 ? "No fixes verified" : "Verified \(fixesCount(summary.fixed))"
        }
    }

    private static func appendApplyCancelledProgress(
        _ parts: inout [String],
        kind: ApplyKind,
        summary: ApplySummary
    ) {
        switch kind {
        case .apply:
            if summary.fixed > 0 || summary.remuxed > 0 {
                parts.append("Applied \(fixesCount(summary.fixed)) in \(episodesCount(summary.remuxed))")
            }
        case .dryRun:
            if summary.fixed > 0 {
                parts.append("\(summary.fixed) would apply")
            }
        case .tracksOnly:
            if summary.fixed > 0 {
                parts.append("Exported \(fixesCount(summary.fixed))")
            }
        case .check:
            if summary.fixed > 0 {
                parts.append("Verified \(fixesCount(summary.fixed))")
            }
        }
    }

    private static func appendApplyOutcomes(_ parts: inout [String], summary: ApplySummary) {
        if summary.already > 0 {
            parts.append("\(summary.already) already applied")
        }
        if summary.byHand > 0 {
            parts.append("\(summary.byHand) by hand")
        }
        if summary.notFound > 0 {
            parts.append("\(summary.notFound) not found")
        }
        if summary.failed > 0 {
            parts.append("\(summary.failed) failed")
        }
    }

    private static func quitHeading(_ stopping: Stopping) -> String {
        switch stopping {
        case let .scan(done, queued, again):
            if queued == 0 {
                return "A check is starting. Stop it and quit?"
            }
            var line = "A check is on \(done) of \(episodesCount(queued))"
            if again > 0 {
                line += "; \(again) more queued to check again"
            }
            return "\(line). Stop it and quit?"

        case let .apply(kind, done, queued, at):
            let noun = applyTitleNoun(kind)
            let count = "\(done) of \(episodesCount(queued))"
            switch at {
            case let .on(file, stage):
                return "\(noun) is on \(file) (\(applyStageWord(stage))), \(count). Stop it and quit?"
            case let .before(file):
                return "\(noun) is before \(file), \(count). Stop it and quit?"
            case .finishing:
                return "\(noun) is finishing, \(count). Stop it and quit?"
            case .starting:
                return "\(noun) is starting. Stop it and quit?"
            }
        }
    }

    private static func quitBody(_ stopping: Stopping) -> String {
        switch stopping {
        case .scan:
            "Any work already saved is kept; unfinished episodes are left as they were."
        case let .apply(kind, _, _, _):
            applyQuitBody(kind)
        }
    }

    private static func tokensWord(_ n: UInt64) -> String {
        if n < 1_000 {
            return String(n)
        }
        let scale: UInt64
        let unit: String
        if n < 999_500 {
            scale = 1_000
            unit = "k"
        } else if n < 999_500_000 {
            scale = 1_000_000
            unit = "M"
        } else {
            scale = 1_000_000_000
            unit = "G"
        }
        func rounded(_ ten: UInt64) -> UInt64 {
            (n / scale) * ten + ((n % scale) * ten + scale / 2) / scale
        }
        let hundredths = rounded(100)
        if hundredths < 1_000 {
            let frac = String(hundredths % 100)
            let paddedFrac = frac.count < 2 ? "0" + frac : frac
            return "\(hundredths / 100).\(paddedFrac)\(unit)"
        }
        let tenths = rounded(10)
        if tenths < 1_000 {
            return "\(tenths / 10).\(tenths % 10)\(unit)"
        }
        return "\(rounded(1))\(unit)"
    }

    private static func significantDigits(in formatted: String) -> Int {
        var index = formatted.startIndex
        while index < formatted.endIndex, formatted[index] == "0" || formatted[index] == "." {
            index = formatted.index(after: index)
        }
        return formatted.distance(from: index, to: formatted.endIndex)
    }

    private static func dollarsWord(_ amount: Double) -> String {
        guard amount > 0.0 else {
            return "$0.00"
        }
        var shown = ""
        for decimals in 2...6 {
            shown = String(format: "%.\(decimals)f", locale: posixLocale, amount)
            if significantDigits(in: shown) >= 2 {
                break
            }
        }
        if significantDigits(in: shown) == 0 {
            return "<$0.000001"
        }
        return "$\(shown)"
    }
}
