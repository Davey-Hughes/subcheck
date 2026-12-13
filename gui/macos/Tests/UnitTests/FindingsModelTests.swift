import Observation
import os
import XCTest
import SubcheckCore

final class FindingsModelTests: XCTestCase {
    @MainActor
    func testIncrementalSplicesInsertReplaceRemoveAndPreserveSelectedIndexByEntryKey() {
        let model = FindingsModel()
        XCTAssertTrue(model.rows.isEmpty)
        XCTAssertNil(model.selectedIndex)
        XCTAssertNil(model.row(at: 0))
        XCTAssertNil(model.row(at: -1))
        XCTAssertNil(model.key(at: 0))
        XCTAssertNil(model.entry(at: 0))
        XCTAssertNil(model.index(of: Self.rowEntry(1).key))
        XCTAssertNil(model.row(for: Self.rowEntry(1).key))

        let r1 = Self.rowEntry(1)
        let r3 = Self.rowEntry(3)
        let r5 = Self.rowEntry(5)

        XCTAssertTrue(model.apply(Splice(at: 0, removed: 0, inserted: [r1, r3, r5]), selectedKey: r3.key))
        XCTAssertEqual(model.rows.count, 3)
        XCTAssertEqual(model.selectedIndex, 1)
        XCTAssertEqual(model.index(of: r5.key), 2)
        XCTAssertEqual(model.key(at: 2), r5.key)
        XCTAssertEqual(model.entry(at: 2)?.label, "E01")
        XCTAssertEqual(model.row(for: r3.key)?.stateWord, "To review")

        // Insert before the selected item shifts selectedIndex down while preserving the key.
        let r0 = Self.rowEntry(0)
        XCTAssertTrue(model.apply(Splice(at: 0, removed: 0, inserted: [r0]), selectedKey: r3.key))
        XCTAssertEqual(model.rows.map(\.key), [r0.key, r1.key, r3.key, r5.key])
        XCTAssertEqual(model.selectedIndex, 2)

        // In-place replacement updates row content without losing selection.
        let r3Accepted = Self.rowEntry(3, state: .accepted)
        XCTAssertTrue(model.apply(Splice(at: 2, removed: 1, inserted: [r3Accepted]), selectedKey: r3.key))
        XCTAssertEqual(model.rows.count, 4)
        XCTAssertEqual(model.selectedIndex, 2)
        XCTAssertEqual(model.rows[2].stateWord, "Accepted")
        XCTAssertEqual(model.rows[2].stateGlyph, "✓")

        // Replace 1 row with 2 rows before the selected row.
        let r10 = Self.rowEntry(10)
        let r11 = Self.rowEntry(11)
        XCTAssertTrue(model.apply(Splice(at: 1, removed: 1, inserted: [r10, r11]), selectedKey: r3.key))
        XCTAssertEqual(model.rows.map(\.key), [r0.key, r10.key, r11.key, r3.key, r5.key])
        XCTAssertEqual(model.selectedIndex, 3)

        // Append at end and remove prefix before selection.
        let r6 = Self.rowEntry(6)
        XCTAssertTrue(model.apply(Splice(at: 5, removed: 0, inserted: [r6]), selectedKey: r3.key))
        XCTAssertTrue(model.apply(Splice(at: 0, removed: 2, inserted: []), selectedKey: r3.key))
        XCTAssertEqual(model.rows.map(\.key), [r11.key, r3.key, r5.key, r6.key])
        XCTAssertEqual(model.selectedIndex, 1)

        // Invalid splices return false and do not alter rows or selectedIndex.
        XCTAssertFalse(model.apply(Splice(at: 5, removed: 0, inserted: [r0]), selectedKey: r0.key))
        XCTAssertFalse(model.apply(Splice(at: 3, removed: 2, inserted: []), selectedKey: r0.key))
        XCTAssertFalse(model.apply(Splice(at: UInt64.max, removed: 1, inserted: []), selectedKey: nil))
        XCTAssertEqual(model.rows.map(\.key), [r11.key, r3.key, r5.key, r6.key])
        XCTAssertEqual(model.selectedIndex, 1)

        // Removing the selected key clears selectedIndex; passing nil clears selectedIndex.
        XCTAssertTrue(model.apply(Splice(at: 1, removed: 1, inserted: []), selectedKey: r3.key))
        XCTAssertNil(model.selectedIndex)
        XCTAssertTrue(model.apply(Splice(at: 0, removed: 0, inserted: []), selectedKey: r5.key))
        XCTAssertEqual(model.selectedIndex, 1)
        XCTAssertTrue(model.apply(Splice(at: 0, removed: 0, inserted: []), selectedKey: nil))
        XCTAssertNil(model.selectedIndex)
    }

    @MainActor
    func testGroupExpandCollapseAndMemberIndentation() {
        let model = FindingsModel()
        let collapsedGroup = Self.groupEntry(expanded: false)
        let trailing = Self.rowEntry(5)

        XCTAssertTrue(model.apply(Splice(at: 0, removed: 0, inserted: [collapsedGroup, trailing]), selectedKey: collapsedGroup.key))
        XCTAssertEqual(model.rows.count, 2)
        XCTAssertEqual(model.selectedIndex, 0)
        XCTAssertTrue(model.rows[0].expandable)
        XCTAssertFalse(model.rows[0].expanded)
        XCTAssertFalse(model.rows[0].isMember)
        XCTAssertEqual(model.rows[0].indentLevel, 0)
        XCTAssertEqual(model.rows[0].several, "In 2 places")
        XCTAssertFalse(model.rows[1].expandable)
        XCTAssertEqual(model.rows[1].several, "")

        // Expand group and select second member.
        let m1 = Self.memberEntry(1)
        var m2 = Self.memberEntry(2)
        m2.mixed = true
        XCTAssertTrue(
            model.apply(
                Splice(at: 0, removed: 1, inserted: [Self.groupEntry(expanded: true), m1, m2]),
                selectedKey: m2.key
            )
        )
        XCTAssertEqual(model.rows.count, 4)
        XCTAssertEqual(model.selectedIndex, 2)
        XCTAssertTrue(model.rows[0].expandable)
        XCTAssertTrue(model.rows[0].expanded)
        XCTAssertFalse(model.rows[0].isMember)
        XCTAssertEqual(model.rows[0].indentLevel, 0)

        XCTAssertFalse(model.rows[1].expandable)
        XCTAssertTrue(model.rows[1].isMember)
        XCTAssertEqual(model.rows[1].indentLevel, 1)
        XCTAssertEqual(model.rows[1].several, "")
        XCTAssertEqual(model.rows[1].place, "E02 · 0:01")

        XCTAssertEqual(model.rows[2].indentLevel, 1)
        XCTAssertEqual(model.rows[2].stateGlyph, "◐")
        XCTAssertEqual(model.rows[2].stateWord, "To review")
        XCTAssertEqual(model.rows[3].key, trailing.key)

        // Collapse group: members are removed and member key is no longer selected.
        XCTAssertTrue(
            model.apply(
                Splice(at: 0, removed: 3, inserted: [Self.groupEntry(expanded: false)]),
                selectedKey: m2.key
            )
        )
        XCTAssertEqual(model.rows.count, 2)
        XCTAssertNil(model.selectedIndex)
        XCTAssertFalse(model.rows[0].expanded)
    }

    @MainActor
    func testRowFormattingTracksDifferingFixesAndLineCutting() {
        let model = FindingsModel()

        var timingMixed = Self.groupEntry(expanded: false)
        timingMixed.state = nil
        timingMixed.mixed = true
        timingMixed.check = .timing
        timingMixed.total = 12
        timingMixed.shown = 3
        timingMixed.track = ListTrack(id: 4, name: "Signs", language: "jpn", apart: true)
        timingMixed.fixes = [
            FixCount(fix: .shift(frames: 2), findings: 2),
            FixCount(fix: .partial, findings: 1),
        ]
        timingMixed.marks = [
            MarkCount(kind: .applied, findings: 2),
            MarkCount(kind: .byHand, findings: 1),
        ]
        timingMixed.checking = true
        timingMixed.editable = false

        var alikeTrack = Self.rowEntry(7)
        alikeTrack.check = .timing
        alikeTrack.track = ListTrack(id: 7, name: "Signs", language: "jpn", apart: false)
        alikeTrack.original = "Moved track"
        alikeTrack.wording = "Moved track"
        alikeTrack.originalChanged = Span(start: 0, end: 0)
        alikeTrack.wordingChanged = Span(start: 0, end: 0)
        alikeTrack.marks = [MarkCount(kind: .wouldApply, findings: 1)]

        var langTrack = Self.rowEntry(8)
        langTrack.check = .asr
        langTrack.track = ListTrack(id: 5, name: nil, language: "ja", apart: false)

        var bareTrack = Self.rowEntry(9)
        bareTrack.check = .timing
        bareTrack.track = ListTrack(id: 6, name: nil, language: nil, apart: false)

        var longLine = Self.rowEntry(10)
        longLine.label = "E07"
        longLine.atMs = 754_999
        longLine.original = "one two three four five six seven befor it"
        longLine.wording = "one two three four five six seven before it"
        longLine.originalChanged = Span(start: 34, end: 39)
        longLine.wordingChanged = Span(start: 34, end: 40)

        var deletionOnly = Self.rowEntry(11)
        deletionOnly.original = "the the end"
        deletionOnly.wording = "the end"
        deletionOnly.originalChanged = Span(start: 4, end: 8)
        deletionOnly.wordingChanged = Span(start: 4, end: 4)

        var insertionOnly = Self.rowEntry(12)
        insertionOnly.original = "the end"
        insertionOnly.wording = "the new end"
        insertionOnly.originalChanged = Span(start: 4, end: 4)
        insertionOnly.wordingChanged = Span(start: 4, end: 8)

        XCTAssertTrue(
            model.apply(
                Splice(
                    at: 0,
                    removed: 0,
                    inserted: [timingMixed, alikeTrack, langTrack, bareTrack, longLine, deletionOnly, insertionOnly]
                ),
                selectedKey: nil
            )
        )

        let row0 = model.rows[0]
        XCTAssertEqual(row0.id, row0.key)
        XCTAssertEqual(row0.check, .timing)
        XCTAssertNil(row0.state)
        XCTAssertTrue(row0.mixed)
        XCTAssertEqual(row0.reason, "befor for before")
        XCTAssertEqual(row0.kind, "Timing")
        XCTAssertEqual(row0.several, "In 12 places, 3 shown")
        XCTAssertEqual(row0.place, "E01 · Signs")
        XCTAssertEqual(row0.shortPlace, "E01 Signs")
        XCTAssertEqual(row0.stateGlyph, "◐")
        XCTAssertEqual(row0.stateWord, "Mixed")
        XCTAssertEqual(row0.markText, "Applied 2 · By hand 1")
        XCTAssertTrue(row0.checking)
        XCTAssertFalse(row0.editable)
        XCTAssertFalse(row0.canCopy)
        XCTAssertEqual(row0.lineSegments, [DiffSegment(text: "2 frames late × 2 · partly off × 1", kind: .plain)])
        XCTAssertEqual(row0.cutLineSegments, row0.lineSegments)
        XCTAssertTrue(row0.reachSegments.isEmpty)
        XCTAssertEqual(row0.changeSegments, row0.lineSegments)
        XCTAssertEqual(row0.tileSegments, [TextSegment(text: "2 frames late × 2 · partly off × 1", highlighted: false)])

        let row1 = model.rows[1]
        XCTAssertEqual(row1.place, "E01 · Track 7: Signs")
        XCTAssertEqual(row1.markText, "Would apply")
        XCTAssertEqual(row1.changeSegments, [DiffSegment(text: "Moved track", kind: .plain)])

        XCTAssertEqual(model.rows[2].kind, "Retime")
        XCTAssertEqual(model.rows[2].place, "E01 · Track 5 (ja)")
        XCTAssertEqual(model.rows[3].place, "E01 · Track 6")

        let row4 = model.rows[4]
        XCTAssertEqual(row4.place, "E07 · 12:34")
        XCTAssertEqual(row4.shortPlace, "E07 12:34")
        XCTAssertTrue(row4.canCopy)
        XCTAssertEqual(
            row4.lineSegments,
            [
                DiffSegment(text: "one two three four five six seven ", kind: .plain),
                DiffSegment(text: "befor", kind: .removed),
                DiffSegment(text: " ", kind: .plain),
                DiffSegment(text: "before", kind: .added),
                DiffSegment(text: " it", kind: .plain),
            ]
        )
        XCTAssertEqual(
            row4.cutLineSegments,
            [
                DiffSegment(text: "…four five six seven ", kind: .plain),
                DiffSegment(text: "befor", kind: .removed),
                DiffSegment(text: " ", kind: .plain),
                DiffSegment(text: "before", kind: .added),
                DiffSegment(text: " it", kind: .plain),
            ]
        )
        XCTAssertEqual(
            row4.reachSegments,
            [
                DiffSegment(text: "one two three four five six seven ", kind: .plain),
                DiffSegment(text: "befor", kind: .removed),
                DiffSegment(text: " ", kind: .plain),
                DiffSegment(text: "before", kind: .added),
                DiffSegment(text: "…", kind: .plain),
            ]
        )

        XCTAssertEqual(
            model.rows[5].changeSegments,
            [
                DiffSegment(text: "the ", kind: .removed),
                DiffSegment(text: " →", kind: .plain),
            ]
        )
        XCTAssertEqual(
            model.rows[6].changeSegments,
            [
                DiffSegment(text: "→ ", kind: .plain),
                DiffSegment(text: "new ", kind: .added),
            ]
        )
    }

    @MainActor
    func testUTF16SpanSlicingWithEmojiAndCJK() {
        let sample = "🎬 bented → bent"
        // UTF-16 code units: "🎬" (0..<2), " " (2..<3), "bented" (3..<9), " → " (9..<12), "bent" (12..<16)
        XCTAssertEqual(
            splitUTF16(sample, spans: [Span(start: 3, end: 9)]),
            [
                TextSegment(text: "🎬 ", highlighted: false),
                TextSegment(text: "bented", highlighted: true),
                TextSegment(text: " → bent", highlighted: false),
            ]
        )
        XCTAssertEqual(
            splitUTF16(sample, spans: [Span(start: 12, end: 16)]),
            [
                TextSegment(text: "🎬 bented → ", highlighted: false),
                TextSegment(text: "bent", highlighted: true),
            ]
        )
        XCTAssertEqual(
            splitUTF16(sample, spans: [Span(start: 0, end: 2)]),
            [
                TextSegment(text: "🎬", highlighted: true),
                TextSegment(text: " bented → bent", highlighted: false),
            ]
        )

        // Multi-byte UTF-8 + CJK + surrogate pairs in one string.
        let mixed = "𝄞 café 日本語 🎬"
        // UTF-16: "𝄞" (0..<2), " café " (2..<8), "日本語" (8..<11), " " (11..<12), "🎬" (12..<14)
        XCTAssertEqual(
            splitUTF16(mixed, spans: [Span(start: 8, end: 11)]),
            [
                TextSegment(text: "𝄞 café ", highlighted: false),
                TextSegment(text: "日本語", highlighted: true),
                TextSegment(text: " 🎬", highlighted: false),
            ]
        )

        // Mid-surrogate start/end align safely to Unicode scalar boundaries without trapping.
        XCTAssertEqual(
            splitUTF16(sample, spans: [Span(start: 1, end: 5)]),
            [
                TextSegment(text: "🎬 be", highlighted: true),
                TextSegment(text: "nted → bent", highlighted: false),
            ]
        )
        XCTAssertEqual(
            splitUTF16(sample, spans: [Span(start: 0, end: 1)]),
            [
                TextSegment(text: "🎬", highlighted: true),
                TextSegment(text: " bented → bent", highlighted: false),
            ]
        )
        XCTAssertEqual(
            splitUTF16(sample, spans: [Span(start: 1, end: 2)]),
            [
                TextSegment(text: "🎬", highlighted: true),
                TextSegment(text: " bented → bent", highlighted: false),
            ]
        )
        XCTAssertEqual(
            splitUTF16(sample, spans: [Span(start: 1, end: 1)]),
            [TextSegment(text: sample, highlighted: false)]
        )

        // Out-of-range, inverted, and UInt64.max spans clamp cleanly without crashing.
        XCTAssertEqual(
            splitUTF16(sample, spans: [Span(start: 12, end: 999)]),
            [
                TextSegment(text: "🎬 bented → ", highlighted: false),
                TextSegment(text: "bent", highlighted: true),
            ]
        )
        XCTAssertEqual(
            splitUTF16(sample, spans: [Span(start: 100, end: 200), Span(start: 9, end: 3)]),
            [TextSegment(text: sample, highlighted: false)]
        )
        XCTAssertEqual(
            splitUTF16(sample, spans: [Span(start: UInt64.max, end: UInt64.max)]),
            [TextSegment(text: sample, highlighted: false)]
        )
        XCTAssertEqual(
            splitUTF16(sample, spans: [Span(start: 0, end: UInt64.max)]),
            [TextSegment(text: sample, highlighted: true)]
        )

        // Unsorted, overlapping, same-start, and adjacent spans merge cleanly.
        XCTAssertEqual(
            splitUTF16(
                sample,
                spans: [Span(start: 12, end: 16), Span(start: 3, end: 9), Span(start: 3, end: 6), Span(start: 6, end: 9)]
            ),
            [
                TextSegment(text: "🎬 ", highlighted: false),
                TextSegment(text: "bented", highlighted: true),
                TextSegment(text: " → ", highlighted: false),
                TextSegment(text: "bent", highlighted: true),
            ]
        )
        XCTAssertEqual(splitUTF16("", spans: [Span(start: 0, end: 5)]), [])

        // @Observable tracking fires when rows or selectedIndex change.
        let model = FindingsModel()
        let rowsObserved = OSAllocatedUnfairLock(initialState: 0)
        withObservationTracking {
            _ = model.rows
        } onChange: {
            rowsObserved.withLock { $0 += 1 }
        }
        XCTAssertTrue(model.apply(Splice(at: 0, removed: 0, inserted: [Self.rowEntry(1)]), selectedKey: nil))
        XCTAssertEqual(rowsObserved.withLock { $0 }, 1)

        // Row cut-line with surrogate pair right at the 24 UTF-16 code-unit boundary never splits a surrogate.
        let joined = "a" + String(repeating: "𝄞", count: 20) + "-befor it"
        var rowWithSurrogate = Self.rowEntry(77)
        rowWithSurrogate.original = joined
        rowWithSurrogate.wording = "a" + String(repeating: "𝄞", count: 20) + "-before it"
        rowWithSurrogate.originalChanged = Span(start: 42, end: 47)
        rowWithSurrogate.wordingChanged = Span(start: 42, end: 48)
        let rowItem = FindingRowItem(entry: rowWithSurrogate)
        XCTAssertEqual(rowItem.cutLineSegments.first, DiffSegment(text: "…", kind: .plain))
        XCTAssertEqual(rowItem.cutLineSegments[1], DiffSegment(text: "befor", kind: .removed))
    }

    private static func rowEntry(_ id: UInt64, state: State? = .pending) -> EntryView {
        EntryView(
            key: .row([id]),
            state: state,
            isMember: false,
            expanded: false,
            label: "E01",
            shown: 1,
            total: 1,
            atMs: 1_000,
            original: "We should leave befor it rains.",
            wording: "We should leave before it rains.",
            style: "Default",
            marks: [],
            track: nil,
            fixes: [],
            checking: false,
            note: nil,
            mixed: false,
            check: .llm,
            originalChanged: Span(start: 16, end: 21),
            wordingChanged: Span(start: 16, end: 22),
            reason: "befor for before",
            file: "/m/S1/E01.mkv",
            editable: true
        )
    }

    private static func memberEntry(_ id: UInt64) -> EntryView {
        var entry = rowEntry(id)
        entry.key = .member(id)
        entry.isMember = true
        entry.label = "E02"
        return entry
    }

    private static func groupEntry(expanded: Bool) -> EntryView {
        var entry = rowEntry(1)
        entry.key = .row([1, 2])
        entry.expanded = expanded
        entry.shown = 2
        entry.total = 2
        return entry
    }
}
