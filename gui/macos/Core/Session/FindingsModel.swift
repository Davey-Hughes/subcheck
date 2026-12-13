import Foundation
import Observation

/// A contiguous slice of text with a boolean diff-highlight flag.
public struct TextSegment: Equatable, Hashable, Sendable {
    public let text: String
    public let highlighted: Bool

    public init(text: String, highlighted: Bool) {
        self.text = text
        self.highlighted = highlighted
    }
}

/// A contiguous slice of a finding row's diff text marked as plain, removed, or added.
public struct DiffSegment: Equatable, Hashable, Sendable {
    public enum Kind: Equatable, Hashable, Sendable {
        case plain
        case removed
        case added
    }

    public let text: String
    public let kind: Kind

    public init(text: String, kind: Kind) {
        self.text = text
        self.kind = kind
    }
}

/// Splits `text` by UTF-16 `spans`, clamping safely to `text.utf16` bounds and aligning to Unicode scalar boundaries.
public func splitUTF16(_ text: String, spans: [Span]) -> [TextSegment] {
    guard !text.isEmpty else {
        return []
    }
    let rawRanges = spans.compactMap { scalarRange(for: $0, in: text) }
    guard !rawRanges.isEmpty else {
        return [TextSegment(text: text, highlighted: false)]
    }
    let sorted = rawRanges.sorted { lhs, rhs in
        if lhs.lowerBound != rhs.lowerBound {
            return lhs.lowerBound < rhs.lowerBound
        }
        return lhs.upperBound < rhs.upperBound
    }
    var merged: [Range<String.UnicodeScalarView.Index>] = []
    for range in sorted {
        if let last = merged.last, range.lowerBound <= last.upperBound {
            merged[merged.count - 1] = last.lowerBound..<max(last.upperBound, range.upperBound)
        } else {
            merged.append(range)
        }
    }

    let scalars = text.unicodeScalars
    var segments: [TextSegment] = []
    var cursor = scalars.startIndex
    for range in merged {
        if cursor < range.lowerBound {
            segments.append(TextSegment(text: String(scalars[cursor..<range.lowerBound]), highlighted: false))
        }
        segments.append(TextSegment(text: String(scalars[range]), highlighted: true))
        cursor = range.upperBound
    }
    if cursor < scalars.endIndex {
        segments.append(TextSegment(text: String(scalars[cursor..<scalars.endIndex]), highlighted: false))
    }
    return segments
}

/// View model representation of one entry (row or expanded member) in the findings list.
public struct FindingRowItem: Identifiable, Equatable, Hashable, Sendable {
    private static let rowContextUTF16 = 24
    private static let asciiSpaceUTF16 = UInt16(0x20)

    public var id: EntryKey { entry.key }
    public let entry: EntryView
    public var key: EntryKey { entry.key }
    public let kind: String
    public var check: Check { entry.check }
    public let several: String
    public let place: String
    public let shortPlace: String
    public var state: State? { entry.state }
    public var mixed: Bool { entry.mixed }
    public let stateGlyph: String
    public let stateWord: String
    public var isMember: Bool { entry.isMember }
    public var indentLevel: Int { entry.isMember ? 1 : 0 }
    public var expandable: Bool { !entry.isMember && entry.total > 1 }
    public var expanded: Bool { entry.expanded }
    public let markText: String
    public var checking: Bool { entry.checking }
    public var reason: String { entry.reason }
    public var editable: Bool { entry.editable }
    public var canCopy: Bool { entry.check == .llm }
    public let lineSegments: [DiffSegment]
    public let cutLineSegments: [DiffSegment]
    public let reachSegments: [DiffSegment]
    public let changeSegments: [DiffSegment]
    public let tileSegments: [TextSegment]

    public init(entry: EntryView) {
        self.entry = entry
        self.kind = Words.checkLabel(entry.check)
        self.several = Self.formatSeveral(entry)
        let whereText = Self.formatWhere(entry)
        self.place = "\(entry.label) · \(whereText)"
        self.shortPlace = "\(entry.label) \(whereText)"
        let look = Words.stateLook(entry.state, mixed: entry.mixed)
        self.stateGlyph = look.glyph
        self.stateWord = look.word
        self.markText = JobWords.entryMarksText(entry.marks, shown: entry.shown)

        if entry.fixes.count > 1 {
            let fixesText = entry.fixes
                .map { "\(Words.fixWords($0.fix)) × \($0.findings)" }
                .joined(separator: " · ")
            let plainDiff = [DiffSegment(text: fixesText, kind: .plain)]
            self.lineSegments = plainDiff
            self.cutLineSegments = plainDiff
            self.reachSegments = []
            self.changeSegments = plainDiff
            self.tileSegments = [TextSegment(text: fixesText, highlighted: false)]
        } else {
            let lines = Self.buildRowLines(entry)
            self.lineSegments = lines.whole
            self.cutLineSegments = lines.cut
            self.reachSegments = lines.reach
            self.changeSegments = Self.buildChangeSegments(entry)
            self.tileSegments = splitUTF16(entry.original, spans: [entry.originalChanged])
        }
    }

    private static func formatWhere(_ entry: EntryView) -> String {
        guard let track = entry.track else {
            return Words.shortClock(ms: entry.atMs)
        }
        if let name = track.name {
            return track.apart ? name : "Track \(track.id): \(name)"
        }
        if let language = track.language {
            return "Track \(track.id) (\(language))"
        }
        return "Track \(track.id)"
    }

    private static func formatSeveral(_ entry: EntryView) -> String {
        guard !entry.isMember, entry.total >= 2 else {
            return ""
        }
        if entry.shown == entry.total {
            return "In \(entry.total) places"
        }
        return "In \(entry.total) places, \(entry.shown) shown"
    }

    private static func buildRowLines(
        _ entry: EntryView
    ) -> (whole: [DiffSegment], cut: [DiffSegment], reach: [DiffSegment]) {
        let orig = entry.original
        let origScalars = orig.unicodeScalars
        let origRange = scalarRange(for: entry.originalChanged, in: orig)
        let splitStartUTF16 = min(entry.originalChanged.start, UInt64(orig.utf16.count))
        let splitIndex = origRange?.lowerBound ?? scalarFloorIndex(utf16Offset: Int(splitStartUTF16), in: orig)
        let splitEndIndex = origRange?.upperBound ?? splitIndex

        let beforeOrig = String(origScalars[origScalars.startIndex..<splitIndex])
        let removedText = origRange.map { String(origScalars[$0]) } ?? ""
        let addedText = sliceText(entry.wording, span: entry.wordingChanged)
        let afterOrig = String(origScalars[splitEndIndex..<origScalars.endIndex])

        var change: [DiffSegment] = []
        appendDiffSegment(removedText, kind: .removed, to: &change)
        if !removedText.isEmpty && !addedText.isEmpty {
            appendDiffSegment(" ", kind: .plain, to: &change)
        }
        appendDiffSegment(addedText, kind: .added, to: &change)

        var upToChange: [DiffSegment] = []
        appendDiffSegment(beforeOrig, kind: .plain, to: &upToChange)
        for segment in change {
            appendDiffSegment(segment.text, kind: segment.kind, to: &upToChange)
        }

        var whole = upToChange
        appendDiffSegment(afterOrig, kind: .plain, to: &whole)

        let splitStartScalarUTF16 = orig.utf16.distance(
            from: orig.utf16.startIndex,
            to: splitIndex.samePosition(in: orig.utf16) ?? orig.utf16.startIndex
        )
        guard splitStartScalarUTF16 > rowContextUTF16 else {
            return (whole, whole, [])
        }

        let searchStartOffset = splitStartScalarUTF16 - rowContextUTF16
        let searchStart = orig.utf16.index(orig.utf16.startIndex, offsetBy: searchStartOffset)
        let splitUTF16Index = splitIndex.samePosition(in: orig.utf16) ?? orig.utf16.endIndex
        let fromScalar: String.UnicodeScalarView.Index
        if let spaceIndex = orig.utf16[searchStart..<splitUTF16Index].firstIndex(of: asciiSpaceUTF16) {
            let afterSpace = orig.utf16.index(after: spaceIndex)
            fromScalar = afterSpace.samePosition(in: origScalars) ?? splitIndex
        } else {
            fromScalar = splitIndex
        }

        var cut: [DiffSegment] = []
        appendDiffSegment("…", kind: .plain, to: &cut)
        appendDiffSegment(String(origScalars[fromScalar..<splitIndex]), kind: .plain, to: &cut)
        for segment in change {
            appendDiffSegment(segment.text, kind: segment.kind, to: &cut)
        }
        appendDiffSegment(afterOrig, kind: .plain, to: &cut)

        var reach = upToChange
        if !afterOrig.isEmpty {
            appendDiffSegment("…", kind: .plain, to: &reach)
        }

        return (whole, cut, reach)
    }

    private static func buildChangeSegments(_ entry: EntryView) -> [DiffSegment] {
        let removedText = sliceText(entry.original, span: entry.originalChanged)
        let addedText = sliceText(entry.wording, span: entry.wordingChanged)

        if removedText.isEmpty && addedText.isEmpty {
            return entry.original.isEmpty ? [] : [DiffSegment(text: entry.original, kind: .plain)]
        }

        var segments: [DiffSegment] = []
        if !removedText.isEmpty {
            appendDiffSegment(removedText, kind: .removed, to: &segments)
            appendDiffSegment(" →", kind: .plain, to: &segments)
        } else {
            appendDiffSegment("→", kind: .plain, to: &segments)
        }
        if !addedText.isEmpty {
            appendDiffSegment(" ", kind: .plain, to: &segments)
            appendDiffSegment(addedText, kind: .added, to: &segments)
        }
        return segments
    }
}

/// Incremental findings list model matching review's `Splice` stream and `EntryKey` selection.
@MainActor
@Observable
public final class FindingsModel {
    public private(set) var rows: [FindingRowItem] = []
    public var selectedIndex: Int?

    public init() {}

    /// Applies an incremental `Splice` to `rows` and updates `selectedIndex` to match `selectedKey`.
    @discardableResult
    public func apply(_ splice: Splice, selectedKey: EntryKey? = nil) -> Bool {
        let held = UInt64(rows.count)
        guard splice.at <= held, splice.removed <= held - splice.at else {
            return false
        }
        let start = Int(splice.at)
        let removed = Int(splice.removed)
        let inserted = splice.inserted.map(FindingRowItem.init(entry:))
        rows.replaceSubrange(start..<(start + removed), with: inserted)
        selectedIndex = selectedKey.flatMap { index(of: $0) }
        return true
    }

    /// Returns the index of the entry matching `key`, or `nil` when absent.
    public func index(of key: EntryKey) -> Int? {
        rows.firstIndex { $0.key == key }
    }

    /// Returns the `FindingRowItem` at `index`, or `nil` when out of bounds.
    public func row(at index: Int) -> FindingRowItem? {
        guard rows.indices.contains(index) else {
            return nil
        }
        return rows[index]
    }

    /// Returns the raw `EntryView` at `index`, or `nil` when out of bounds.
    public func entry(at index: Int) -> EntryView? {
        row(at: index)?.entry
    }

    /// Returns the `EntryKey` at `index`, or `nil` when out of bounds.
    public func key(at index: Int) -> EntryKey? {
        row(at: index)?.key
    }

    /// Returns the `FindingRowItem` matching `key`, or `nil` when absent.
    public func row(for key: EntryKey) -> FindingRowItem? {
        index(of: key).flatMap { rows[$0] }
    }
}

private func sliceText(_ text: String, span: Span) -> String {
    scalarRange(for: span, in: text).map { String(text.unicodeScalars[$0]) } ?? ""
}

private func scalarRange(for span: Span, in text: String) -> Range<String.UnicodeScalarView.Index>? {
    let utf16Count = UInt64(text.utf16.count)
    let clampedStart = min(span.start, utf16Count)
    let clampedEnd = min(span.end, utf16Count)
    guard clampedEnd > clampedStart else {
        return nil
    }
    let start = scalarFloorIndex(utf16Offset: Int(clampedStart), in: text)
    let end = scalarCeilIndex(utf16Offset: Int(clampedEnd), in: text)
    return start..<end
}

private func scalarFloorIndex(utf16Offset: Int, in text: String) -> String.UnicodeScalarView.Index {
    let utf16 = text.utf16
    let scalars = text.unicodeScalars
    var index = utf16.index(utf16.startIndex, offsetBy: utf16Offset)
    while index > utf16.startIndex && index.samePosition(in: scalars) == nil {
        index = utf16.index(before: index)
    }
    return index.samePosition(in: scalars) ?? scalars.startIndex
}

private func scalarCeilIndex(utf16Offset: Int, in text: String) -> String.UnicodeScalarView.Index {
    let utf16 = text.utf16
    let scalars = text.unicodeScalars
    var index = utf16.index(utf16.startIndex, offsetBy: utf16Offset)
    while index < utf16.endIndex && index.samePosition(in: scalars) == nil {
        index = utf16.index(after: index)
    }
    return index.samePosition(in: scalars) ?? scalars.endIndex
}

private func appendDiffSegment(_ text: String, kind: DiffSegment.Kind, to segments: inout [DiffSegment]) {
    guard !text.isEmpty else {
        return
    }
    if let last = segments.last, last.kind == kind {
        segments[segments.count - 1] = DiffSegment(text: last.text + text, kind: kind)
    } else {
        segments.append(DiffSegment(text: text, kind: kind))
    }
}
