import XCTest
import SubcheckCore

final class SidebarModelsTests: XCTestCase {
    @MainActor
    func testFoldersApplyAndOpenHighlight() {
        let model = SidebarModels()
        XCTAssertTrue(model.folders.isEmpty)
        XCTAssertNil(model.openFolderIndex)
        XCTAssertNil(model.folderPath(at: 0))
        XCTAssertNil(model.folderPath(at: -1))

        model.applyFolders([
            FolderView(path: "/m/K-On!", name: "K-On!", toReview: 7, open: false),
            FolderView(path: "/m/S1/Specials", name: "Specials", toReview: 0, open: true),
        ])

        XCTAssertEqual(model.folders.count, 2)
        XCTAssertEqual(model.folders[0].id, "/m/K-On!")
        XCTAssertEqual(model.folders[0].name, "K-On!")
        XCTAssertEqual(model.folders[0].path, "/m/K-On!")
        XCTAssertEqual(model.folders[0].toReview, 7)
        XCTAssertFalse(model.folders[0].isOpen)

        XCTAssertEqual(model.folders[1].name, "Specials")
        XCTAssertTrue(model.folders[1].isOpen)
        XCTAssertEqual(model.openFolderIndex, 1)
        XCTAssertEqual(model.folderPath(at: 1), "/m/S1/Specials")
        XCTAssertNil(model.folderPath(at: 2))

        // Updating counts in place or closing open folder updates highlight.
        model.applyFolders([
            FolderView(path: "/m/K-On!", name: "K-On!", toReview: 5, open: true),
            FolderView(path: "/m/S1/Specials", name: "Specials", toReview: 0, open: false),
        ])
        XCTAssertEqual(model.openFolderIndex, 0)
        XCTAssertEqual(model.folders[0].toReview, 5)
        XCTAssertTrue(model.folders[0].isOpen)
        XCTAssertFalse(model.folders[1].isOpen)

        model.applyFolders([])
        XCTAssertTrue(model.folders.isEmpty)
        XCTAssertNil(model.openFolderIndex)
    }

    @MainActor
    func testFiltersApplySummaryAndCycleOrder() {
        let model = SidebarModels()
        XCTAssertEqual(model.filters.map(\.label), ["All", "To Review", "Accepted", "Rejected"])
        XCTAssertEqual(model.filters.map(\.count), [0, 0, 0, 0])
        XCTAssertEqual(model.currentFilter, .all)
        XCTAssertEqual(model.listHeading, "All Findings · 0")

        model.applySummary(Self.summary(filter: .accepted, pending: 4, accepted: 1, rejected: 2))
        XCTAssertEqual(model.filters.map(\.id), [.all, .pending, .accepted, .rejected])
        XCTAssertEqual(model.filters.map(\.count), [7, 4, 1, 2])
        XCTAssertEqual(model.filters.map(\.isCurrent), [false, false, true, false])
        XCTAssertEqual(model.currentFilter, .accepted)
        XCTAssertEqual(model.listHeading, "Accepted · 1")
        XCTAssertEqual(model.filter(at: 1), .pending)
        XCTAssertNil(model.filter(at: -1))
        XCTAssertNil(model.filter(at: 4))

        let steps: [(Filter, Filter)] = [
            (.all, .pending),
            (.pending, .accepted),
            (.accepted, .rejected),
            (.rejected, .all),
        ]
        for (current, expectedNext) in steps {
            model.applySummary(Self.summary(filter: current, pending: 4, accepted: 1, rejected: 2))
            XCTAssertEqual(model.nextFilter, expectedNext)
        }
        XCTAssertEqual(model.listHeading, "Rejected · 2")

        model.applySummary(Self.summary(filter: .all, pending: 4, accepted: 1, rejected: 2))
        XCTAssertEqual(model.listHeading, "All Findings · 7")
    }

    @MainActor
    func testFilesSpliceUpdatesStageLabelsAndFollow() {
        let model = SidebarModels()
        XCTAssertTrue(model.episodes.isEmpty)
        XCTAssertTrue(model.allFilePaths.isEmpty)
        XCTAssertNil(model.markedVisualIndex)
        XCTAssertNil(model.sourceIndex(ofEpisodeAt: 0))
        XCTAssertNil(model.filePath(atSourceIndex: 0))
        XCTAssertNil(model.fileLabel(atSourceIndex: 0))
        XCTAssertFalse(model.hasNoFindings(atSourceIndex: 0))

        XCTAssertTrue(
            model.applyFiles(
                FilesSplice(at: 0, removed: 0, inserted: [Self.file("E01"), Self.file("E02"), Self.file("E03")]),
                noFindingsLast: false
            )
        )
        XCTAssertEqual(model.episodes.map(\.label), ["E01", "E02", "E03"])
        XCTAssertEqual(model.episodes[0].stage, "Checked")
        XCTAssertEqual(model.allFilePaths, ["/m/S1/E01.mkv", "/m/S1/E02.mkv", "/m/S1/E03.mkv"])
        XCTAssertEqual(model.fileLabel(of: "/m/S1/E02.mkv"), "E02")
        XCTAssertNil(model.fileLabel(of: "/m/S1/Missing.mkv"))

        // Replace one file in place, then expand with overlapping replacement + insertion, then remove.
        XCTAssertTrue(
            model.applyFiles(
                FilesSplice(at: 1, removed: 1, inserted: [Self.file("E02", stage: .reading)]),
                noFindingsLast: false
            )
        )
        XCTAssertEqual(model.episodes[1].stage, "Checking")

        XCTAssertTrue(
            model.applyFiles(
                FilesSplice(at: 1, removed: 1, inserted: [Self.file("X"), Self.file("Y"), Self.file("Z")]),
                noFindingsLast: false
            )
        )
        XCTAssertEqual(model.episodes.map(\.label), ["E01", "X", "Y", "Z", "E03"])

        // Invalid splice does not mutate state.
        XCTAssertFalse(
            model.applyFiles(FilesSplice(at: 6, removed: 0, inserted: [Self.file("Bad")]), noFindingsLast: false)
        )
        XCTAssertFalse(
            model.applyFiles(FilesSplice(at: UInt64.max, removed: 1, inserted: []), noFindingsLast: false)
        )
        XCTAssertEqual(model.episodes.map(\.label), ["E01", "X", "Y", "Z", "E03"])

        XCTAssertTrue(
            model.applyFiles(FilesSplice(at: 1, removed: 3, inserted: [Self.file("E02")]), noFindingsLast: false)
        )
        XCTAssertEqual(model.episodes.map(\.label), ["E01", "E02", "E03"])

        // Follow marks matching episode, ignores repeated same path, and clears on unknown or empty path.
        model.follow("/m/S1/E02.mkv")
        model.follow("/m/S1/E02.mkv")
        XCTAssertEqual(model.markedVisualIndex, 1)
        XCTAssertEqual(model.episodes[1].id, "/m/S1/E02.mkv")
        XCTAssertEqual(model.episodes.map(\.isCurrent), [false, true, false])
        model.follow("/m/S2/E01.mkv")
        XCTAssertNil(model.markedVisualIndex)
        XCTAssertEqual(model.episodes.map(\.isCurrent), [false, false, false])
        model.follow(nil)
        XCTAssertNil(model.markedVisualIndex)

        // Stage labels and hasNoFindings cover every ScanStage and FileApply case.
        let cases: [(FileView, Bool, String)] = [
            (Self.file("a", stage: .done(findings: 0)), true, "No findings"),
            (Self.file("b", stage: .done(findings: 3)), false, "Checked"),
            (Self.applying("c", .done(kind: .apply, remuxed: true, counts: ApplyCounts(applied: 1, already: 0, byHand: 0, notFound: 0)), stage: .done(findings: 0)), false, "Applied"),
            (Self.applying("d", .queued(kind: .apply), stage: .done(findings: 0)), false, "Waiting to apply"),
            (Self.applying("d2", .at(kind: .apply, stage: .remux)), false, "Applying"),
            (Self.applying("d3", .failed(kind: .apply, error: "disk full")), false, "Apply failed"),
            (Self.applying("e1", .queued(kind: .dryRun)), false, "Waiting to preview"),
            (Self.applying("e2", .at(kind: .dryRun, stage: .plan)), false, "Previewing"),
            (Self.applying("e3", .done(kind: .dryRun, remuxed: false, counts: ApplyCounts(applied: 1, already: 0, byHand: 0, notFound: 0))), false, "Previewed"),
            (Self.applying("e4", .failed(kind: .dryRun, error: "err")), false, "Preview failed"),
            (Self.applying("f1", .queued(kind: .tracksOnly)), false, "Waiting to export"),
            (Self.applying("f2", .at(kind: .tracksOnly, stage: .plan)), false, "Exporting"),
            (Self.applying("f3", .done(kind: .tracksOnly, remuxed: false, counts: ApplyCounts(applied: 1, already: 0, byHand: 0, notFound: 0))), false, "Exported"),
            (Self.applying("f4", .failed(kind: .tracksOnly, error: "err")), false, "Export failed"),
            (Self.applying("g1", .queued(kind: .check)), false, "Waiting to check"),
            (Self.applying("g2", .at(kind: .check, stage: .check)), false, "Checking"),
            (Self.applying("g3", .done(kind: .check, remuxed: false, counts: ApplyCounts(applied: 1, already: 0, byHand: 0, notFound: 0))), false, "Checked OK"),
            (Self.applying("g4", .failed(kind: .check, error: "differs")), false, "Check failed"),
            (Self.file("h1", stage: .queued), false, "Waiting"),
            (Self.file("h2", stage: .queuedAgain), false, "Waiting to check again"),
            (Self.file("h3", stage: .reading), false, "Checking"),
            (Self.file("h4", stage: .asking(answered: 1, chunks: 3)), false, "Checking"),
            (Self.file("h5", stage: .failed(error: "bad EBML")), false, "Failed"),
        ]

        let allFiles = cases.map(\.0)
        XCTAssertTrue(
            model.applyFiles(
                FilesSplice(at: 0, removed: UInt64(model.episodes.count), inserted: allFiles),
                noFindingsLast: false
            )
        )
        for (index, expected) in cases.enumerated() {
            XCTAssertEqual(SidebarModels.hasNoFindings(expected.0), expected.1)
            XCTAssertEqual(SidebarModels.stageLabel(for: expected.0), expected.2)
            XCTAssertEqual(model.episodes[index].hasNoFindings, expected.1)
            XCTAssertEqual(model.episodes[index].stage, expected.2)
            XCTAssertEqual(model.hasNoFindings(atSourceIndex: index), expected.1)
        }
    }

    @MainActor
    func testNoFindingsLastVisualReorderingPreservesOriginalIndices() {
        let model = SidebarModels()
        XCTAssertTrue(
            model.applyFiles(FilesSplice(at: 0, removed: 0, inserted: Self.fiveEpisodes()), noFindingsLast: false)
        )
        XCTAssertFalse(model.noFindingsLast)
        XCTAssertEqual(model.episodes.map(\.label), ["E01", "E02", "E03", "E04", "E05"])
        XCTAssertEqual(model.episodes.map(\.sourceIndex), [0, 1, 2, 3, 4])

        // Mark E03 (sourceIndex 2, zero findings).
        model.follow("/m/S1/E03.mkv")
        XCTAssertEqual(model.markedVisualIndex, 2)

        model.setNoFindingsLast(true)
        XCTAssertTrue(model.noFindingsLast)
        XCTAssertEqual(model.episodes.map(\.label), ["E02", "E04", "E05", "E01", "E03"])
        XCTAssertEqual(model.episodes.map(\.sourceIndex), [1, 3, 4, 0, 2])
        XCTAssertEqual(model.markedVisualIndex, 4)
        XCTAssertEqual(model.sourceIndex(ofEpisodeAt: 0), 1)
        XCTAssertEqual(model.sourceIndex(ofEpisodeAt: 3), 0)
        XCTAssertNil(model.sourceIndex(ofEpisodeAt: -1))
        XCTAssertNil(model.sourceIndex(ofEpisodeAt: 5))

        // Idempotent call keeps state intact.
        model.setNoFindingsLast(true)
        XCTAssertEqual(model.episodes.map(\.sourceIndex), [1, 3, 4, 0, 2])

        // Re-checking E01 moves it back before zero-finding episodes; finishing E04 with 0 moves it to the end.
        XCTAssertTrue(
            model.applyFiles(FilesSplice(at: 0, removed: 1, inserted: [Self.file("E01", stage: .reading)]), noFindingsLast: true)
        )
        XCTAssertEqual(model.episodes.map(\.label), ["E01", "E02", "E04", "E05", "E03"])
        XCTAssertEqual(model.episodes.map(\.sourceIndex), [0, 1, 3, 4, 2])

        XCTAssertTrue(
            model.applyFiles(
                FilesSplice(at: 3, removed: 1, inserted: [Self.file("E04", stage: .done(findings: 0))]),
                noFindingsLast: true
            )
        )
        XCTAssertEqual(model.episodes.map(\.label), ["E01", "E02", "E05", "E03", "E04"])
        XCTAssertEqual(model.episodes.map(\.sourceIndex), [0, 1, 4, 2, 3])

        for visualIndex in model.episodes.indices {
            let source = model.sourceIndex(ofEpisodeAt: visualIndex)!
            XCTAssertEqual(model.episodes[visualIndex].path, model.filePath(atSourceIndex: source))
            XCTAssertEqual(model.episodes[visualIndex].label, model.fileLabel(atSourceIndex: source))
        }

        // Turning noFindingsLast off restores review order.
        model.setNoFindingsLast(false)
        XCTAssertFalse(model.noFindingsLast)
        XCTAssertEqual(model.episodes.map(\.label), ["E01", "E02", "E03", "E04", "E05"])
        XCTAssertEqual(model.episodes.map(\.sourceIndex), [0, 1, 2, 3, 4])
        XCTAssertEqual(model.markedVisualIndex, 2)
    }

    private static func file(_ name: String, stage: ScanStage = .done(findings: 2)) -> FileView {
        FileView(
            path: "/m/S1/\(name).mkv",
            label: name,
            stage: stage,
            applying: nil,
            lines: 400,
            timingOnly: false
        )
    }

    private static func applying(
        _ name: String,
        _ apply: FileApply,
        stage: ScanStage = .done(findings: 2)
    ) -> FileView {
        var view = file(name, stage: stage)
        view.applying = apply
        return view
    }

    private static func fiveEpisodes() -> [FileView] {
        [
            file("E01", stage: .done(findings: 0)),
            file("E02", stage: .done(findings: 2)),
            file("E03", stage: .done(findings: 0)),
            file("E04", stage: .reading),
            file("E05", stage: .done(findings: 1)),
        ]
    }

    private static func summary(filter: Filter, pending: UInt64, accepted: UInt64, rejected: UInt64) -> Summary {
        Summary(
            hasReview: true,
            title: "Show",
            selected: nil,
            status: nil,
            pending: pending,
            accepted: accepted,
            rejected: rejected,
            applyFiles: 0,
            applyAlready: 0,
            busy: false,
            stamping: false,
            openFollows: false,
            saving: false,
            videoOpen: false,
            videoRow: nil,
            held: false,
            wakeMs: nil,
            filter: filter,
            pane: .findings,
            edit: nil,
            canPreviewLineBreak: false,
            lineBreakPreview: nil,
            question: nil,
            job: nil,
            waiting: nil,
            fileSelected: nil,
            spent: Spent(calls: 0, unreported: 0, inputTokens: 0, outputTokens: 0, priced: 0, costUsd: 0),
            ofPaths: false,
            viewPaths: [],
            lastFind: nil,
            answered: 0
        )
    }
}
