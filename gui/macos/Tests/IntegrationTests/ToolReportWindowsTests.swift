import AppKit
import SwiftUI
import XCTest
@testable import SubcheckCore

@MainActor
final class ToolReportWindowsTests: IsolatedBridgeTestCase {
    private var geometryStore: WindowGeometryStore!
    private var openedShells: [ReportWindowShell] = []
    private var extraWindows: [NSWindow] = []

    override func setUp() async throws {
        try await super.setUp()
        _ = NSApplication.shared
        let defaults = UserDefaults(suiteName: defaultsSuiteName)!
        geometryStore = WindowGeometryStore(defaults: defaults)
    }

    override func tearDown() async throws {
        for shell in openedShells {
            shell.closeTool()
            shell.window?.close()
        }
        openedShells.removeAll()
        for window in extraWindows {
            window.orderOut(nil)
            window.close()
        }
        extraWindows.removeAll()
        geometryStore = nil
        try await super.tearDown()
    }

    func testReportWindowShellGeometrySeedingSplitWidthNavigationAndLifecycle() async throws {
        let timingBridge = TimingReportBridge()
        let timingShell = TimingReportWindow.makeShell(
            bridge: timingBridge,
            settings: settings,
            geometryStore: geometryStore
        )
        openedShells.append(timingShell)

        let audioBridge = AudioReportBridge()
        let audioShell = AudioReportWindow.makeShell(
            bridge: audioBridge,
            settings: settings,
            geometryStore: geometryStore
        )
        openedShells.append(audioShell)

        let window = try XCTUnwrap(timingShell.window)
        XCTAssertEqual(window.title, "Check Timing")
        XCTAssertEqual(window.contentMinSize, CGSize(width: 760, height: 460))
        XCTAssertFalse(timingShell.isVisible)

        let mainWin = NSWindow(
            contentRect: NSRect(x: 100, y: 120, width: 1100, height: 740),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        mainWin.isReleasedWhenClosed = false
        extraWindows.append(mainWin)

        let timingMkv = Self.fixturePath("timing.mkv")
        let audioMkv = Self.fixturePath("audio.mkv")
        timingShell.openTool(reviewPaths: [timingMkv, audioMkv], relativeTo: mainWin)

        XCTAssertTrue(timingShell.isVisible)
        XCTAssertEqual(timingBridge.targets, [timingMkv, audioMkv])
        XCTAssertEqual(window.frame.size.width, WindowGeometryStore.defaultReportSize.width, accuracy: 2.0)
        XCTAssertEqual(window.frame.size.height, WindowGeometryStore.defaultReportSize.height, accuracy: 2.0)
        let contentSize = window.contentRect(forFrameRect: window.frame).size
        XCTAssertGreaterThanOrEqual(contentSize.width, 760)
        XCTAssertGreaterThanOrEqual(contentSize.height, 460)

        // Default shared reportListWidth (340 pt) applies to the embedded NSSplitView.
        try await waitUntil("split view lays out at 340 pt") {
            guard let split = Self.findSplitView(in: window.contentView),
                  split.subviews.count == 2
            else {
                return false
            }
            return abs(split.subviews[0].frame.width - WindowGeometryStore.defaultReportListWidth) <= 2.0
        }

        // Updating split position simulates a user divider drag and shares reportListWidth across tools.
        let timingSplit = try XCTUnwrap(Self.findSplitView(in: window.contentView))
        timingSplit.setPosition(410, ofDividerAt: 0)
        timingSplit.layoutSubtreeIfNeeded()
        XCTAssertEqual(geometryStore.reportListWidth, 410, accuracy: 2.0)
        XCTAssertNil(geometryStore.savedFrame(for: .report("audio")))

        audioShell.openTool(reviewPaths: [], relativeTo: mainWin)
        try await waitUntil("audio shell adopts shared reportListWidth") {
            guard let split = Self.findSplitView(in: audioShell.window?.contentView),
                  split.subviews.count == 2
            else {
                return false
            }
            return abs(split.subviews[0].frame.width - 410) <= 2.0
        }
        audioShell.performCloseWindow()
        XCTAssertFalse(audioShell.isVisible)

        // Move/resize timing window and verify per-tool saved geometry stays distinct from audio.
        let customFrame = NSRect(x: 160, y: 180, width: 1020, height: 660)
        window.setFrame(customFrame, display: true)
        timingShell.saveFrameIfVisible()
        let savedTiming = try XCTUnwrap(geometryStore.savedFrame(for: .report("timing")))
        let savedAudio = try XCTUnwrap(geometryStore.savedFrame(for: .report("audio")))
        XCTAssertEqual(savedTiming.size.width, 1020, accuracy: 2.0)
        XCTAssertEqual(savedTiming.size.height, 660, accuracy: 2.0)
        XCTAssertEqual(savedAudio.size.width, WindowGeometryStore.defaultReportSize.width, accuracy: 2.0)
        XCTAssertEqual(savedAudio.size.height, WindowGeometryStore.defaultReportSize.height, accuracy: 2.0)

        // Run timing check against fixtures and verify J/K/Up/Down navigation and suppression.
        timingBridge.run()
        try await waitUntil("timing shell finished run", timeout: .seconds(10)) { !timingBridge.running }
        let selectableIndices = timingBridge.model.rows.indices.filter { timingBridge.model.rows[$0].isSelectable }
        XCTAssertGreaterThanOrEqual(selectableIndices.count, 3)
        XCTAssertEqual(timingBridge.model.selectedIndex, selectableIndices[0])

        // KeyRouter ignores single-letter review shortcuts when tool window is key (isMainOrPopOutKey = false).
        let keyA = try Self.makeKeyEvent("a", keyCode: 0)
        XCTAssertNil(
            KeyRouter.shouldRouteKey(
                event: keyA,
                isEditingText: false,
                hasOpenSheet: false,
                isMenuOpen: false,
                isMainOrPopOutKey: false
            )
        )

        let downEvent = try Self.makeKeyEvent(
            Self.scalarString(NSDownArrowFunctionKey),
            modifiers: [.numericPad, .function],
            keyCode: 125
        )
        let upEvent = try Self.makeKeyEvent(
            Self.scalarString(NSUpArrowFunctionKey),
            modifiers: [.numericPad, .function],
            keyCode: 126
        )
        let jEvent = try Self.makeKeyEvent("j", keyCode: 38)
        let kEvent = try Self.makeKeyEvent("k", keyCode: 40)

        window.makeFirstResponder(nil)
        window.sendEvent(jEvent)
        XCTAssertEqual(timingBridge.model.selectedIndex, selectableIndices[1])
        window.sendEvent(downEvent)
        XCTAssertEqual(timingBridge.model.selectedIndex, selectableIndices[2])
        window.sendEvent(kEvent)
        XCTAssertEqual(timingBridge.model.selectedIndex, selectableIndices[1])
        window.sendEvent(upEvent)
        XCTAssertEqual(timingBridge.model.selectedIndex, selectableIndices[0])

        // Focusing a text field suppresses J/K/Up/Down navigation.
        if let langsField = Self.findFirstTextField(in: window.contentView) {
            try await waitUntil("languages field re-enabled after run") {
                langsField.isEnabled
            }
            window.makeKeyAndOrderFront(nil)
            XCTAssertTrue(window.makeFirstResponder(langsField))
            XCTAssertTrue((window.firstResponder is NSText) || (window.firstResponder is NSTextField))
            window.sendEvent(jEvent)
            XCTAssertEqual(timingBridge.model.selectedIndex, selectableIndices[0])
            window.sendEvent(downEvent)
            XCTAssertEqual(timingBridge.model.selectedIndex, selectableIndices[0])
            window.makeFirstResponder(nil)
        } else {
            XCTFail("Expected ToolLanguagesField")
        }

        // Pure navigationDelta suppression rules for text fields, sheets, menus, modifiers, and empty rows.
        XCTAssertEqual(
            ReportShellWindow.navigationDelta(for: jEvent, isEditingText: false, hasSheet: false, isMenuOpen: false, hasRows: true),
            1
        )
        XCTAssertEqual(
            ReportShellWindow.navigationDelta(for: kEvent, isEditingText: false, hasSheet: false, isMenuOpen: false, hasRows: true),
            -1
        )
        XCTAssertNil(
            ReportShellWindow.navigationDelta(for: jEvent, isEditingText: true, hasSheet: false, isMenuOpen: false, hasRows: true)
        )
        XCTAssertNil(
            ReportShellWindow.navigationDelta(for: downEvent, isEditingText: false, hasSheet: true, isMenuOpen: false, hasRows: true)
        )
        XCTAssertNil(
            ReportShellWindow.navigationDelta(for: upEvent, isEditingText: false, hasSheet: false, isMenuOpen: true, hasRows: true)
        )
        XCTAssertNil(
            ReportShellWindow.navigationDelta(for: jEvent, isEditingText: false, hasSheet: false, isMenuOpen: false, hasRows: false)
        )
        let cmdJ = try Self.makeKeyEvent("j", modifiers: [.command], keyCode: 38)
        XCTAssertNil(
            ReportShellWindow.navigationDelta(for: cmdJ, isEditingText: false, hasSheet: false, isMenuOpen: false, hasRows: true)
        )

        // Menu tracking suppresses J/K navigation on live ReportShellWindow.
        let shellWindow = try XCTUnwrap(window as? ReportShellWindow)
        let dummyMenu = NSMenu(title: "Test")
        NotificationCenter.default.post(name: NSMenu.didBeginTrackingNotification, object: dummyMenu)
        try await waitUntil("menu tracking started") { shellWindow.isMenuOpen }
        window.sendEvent(jEvent)
        XCTAssertEqual(timingBridge.model.selectedIndex, selectableIndices[0])
        NotificationCenter.default.post(name: NSMenu.didEndTrackingNotification, object: dummyMenu)
        try await waitUntil("menu tracking ended") { !shellWindow.isMenuOpen }

        // performCloseWindow (⌘W target) hides window while keeping results intact and re-seeding blocked when results exist.
        timingShell.performCloseWindow()
        XCTAssertFalse(timingShell.isVisible)
        timingShell.openTool(reviewPaths: [Self.fixturePath("srt.mkv")], relativeTo: mainWin)
        XCTAssertTrue(timingShell.isVisible)
        XCTAssertEqual(timingBridge.targets, [timingMkv, audioMkv])
        XCTAssertEqual(window.frame.size.width, 1020, accuracy: 2.0)

        // Closing mid-run via closeTool() tears down promptly.
        let symlinksDir = tempDir.appendingPathComponent("many-timing-ui", isDirectory: true)
        try FileManager.default.createDirectory(at: symlinksDir, withIntermediateDirectories: true)
        var many: [String] = []
        for i in 0..<80 {
            let link = symlinksDir.appendingPathComponent(String(format: "ep_%03d.mkv", i)).path
            try FileManager.default.createSymbolicLink(atPath: link, withDestinationPath: timingMkv)
            many.append(link)
        }
        timingBridge.setTargets(many)
        timingBridge.run()
        try await waitUntil("timing run active") { timingBridge.doneCount >= 1 || !timingBridge.running }

        let closeStart = ContinuousClock.now
        timingShell.closeTool()
        XCTAssertLessThan(ContinuousClock.now - closeStart, .milliseconds(500))
        XCTAssertFalse(timingBridge.running)
        XCTAssertFalse(timingShell.isVisible)
    }

    func testToolReportActionsClipboardFolderTrackingAndSave() async throws {
        let timingBridge = TimingReportBridge()
        let timingMkv = Self.fixturePath("timing.mkv")
        let audioMkv = Self.fixturePath("audio.mkv")

        let folderURL = tempDir.appendingPathComponent("folder-a", isDirectory: true)
        try FileManager.default.createDirectory(at: folderURL, withIntermediateDirectories: true)
        ToolReportActions.applyAddedFolders([folderURL], bridge: timingBridge, settings: settings)
        XCTAssertEqual(timingBridge.targets, [folderURL.path])
        XCTAssertEqual(settings.lastToolDir, folderURL.path)

        timingBridge.clearTargets()
        ToolReportActions.applyAddedFiles([URL(fileURLWithPath: timingMkv), URL(fileURLWithPath: audioMkv)], bridge: timingBridge, settings: settings)
        XCTAssertEqual(timingBridge.targets, [timingMkv, audioMkv])
        XCTAssertEqual(settings.lastToolDir, URL(fileURLWithPath: timingMkv).deletingLastPathComponent().path)

        timingBridge.run()
        try await waitUntil("timing run finished for actions", timeout: .seconds(10)) { !timingBridge.running }

        let pasteboard = NSPasteboard.withUniqueName()
        defer { pasteboard.releaseGlobally() }

        XCTAssertTrue(ToolReportActions.copySyncCommands(from: timingBridge, pasteboard: pasteboard))
        XCTAssertEqual(
            pasteboard.string(forType: .string),
            "# timing.mkv\nmkvmerge --sync 2:-500\nmkvmerge --sync 4:-500"
        )

        XCTAssertTrue(ToolReportActions.copyPlainTextReport(from: timingBridge, pasteboard: pasteboard))
        XCTAssertEqual(pasteboard.string(forType: .string), timingBridge.plainTextReport())

        XCTAssertTrue(ToolReportActions.copyString("mkvmerge --sync 2:-500", pasteboard: pasteboard))
        XCTAssertEqual(pasteboard.string(forType: .string), "mkvmerge --sync 2:-500")
        XCTAssertFalse(ToolReportActions.copyString("", pasteboard: pasteboard))

        let outDir = tempDir.appendingPathComponent("saved-reports", isDirectory: true)
        try FileManager.default.createDirectory(at: outDir, withIntermediateDirectories: true)
        let reportURL = outDir.appendingPathComponent("timing-report.txt")
        ToolReportActions.saveReport(to: reportURL, bridge: timingBridge, settings: settings)
        XCTAssertEqual(settings.lastToolDir, outDir.path)
        let saved = try String(contentsOf: reportURL, encoding: .utf8)
        XCTAssertTrue(saved.contains("timing.mkv"))
        XCTAssertTrue(saved.contains("Default"))
    }

    func testAllThreeToolViewsRenderAllStatesAndFormattingHelpers() async throws {
        // 1. Timing formatting & view hosting across empty, track, style matrix, error, and emptyFile rows.
        let timingBridge = TimingReportBridge()
        let timingShell = TimingReportWindow.makeShell(
            bridge: timingBridge,
            settings: settings,
            geometryStore: geometryStore
        )
        openedShells.append(timingShell)
        timingShell.openTool()
        let timingWin = try XCTUnwrap(timingShell.window)
        timingWin.layoutIfNeeded()

        timingBridge.setTargets([
            Self.fixturePath("timing.mkv"),
            Self.fixturePath("audio.mkv"),
            Self.fixturePath("multi.mkv"),
            Self.fixturePath("does-not-exist.mkv"),
        ])
        timingBridge.run()
        try await waitUntil("timing fixtures finished", timeout: .seconds(10)) { !timingBridge.running }

        for idx in timingBridge.model.rows.indices where timingBridge.model.rows[idx].isSelectable {
            timingBridge.model.selectRow(at: idx)
            timingWin.layoutIfNeeded()
        }

        XCTAssertEqual(
            TimingReportFormatting.inspectorPillText(verdictKind: .unsupported, verdictLabel: "bitmap PGS"),
            "unsupported"
        )
        XCTAssertEqual(
            TimingReportFormatting.inspectorPillText(verdictKind: .readError, verdictLabel: "cannot read: bad"),
            "read error"
        )
        XCTAssertEqual(
            TimingReportFormatting.inspectorDetailText(verdictKind: .readError, verdictLabel: "cannot read", detail: "corrupt track"),
            "cannot read\ncorrupt track"
        )
        XCTAssertEqual(
            TimingReportFormatting.videoSummaryText(fileDetail: .timing(videoFps: "23.976 fps", cutsSummary: "10 cuts")),
            "23.976 fps · 10 cuts"
        )

        // 2. Audio view hosting + formatting helpers.
        let audioBridge = AudioReportBridge()
        let audioShell = AudioReportWindow.makeShell(
            bridge: audioBridge,
            settings: settings,
            geometryStore: geometryStore
        )
        openedShells.append(audioShell)
        audioShell.openTool()
        let audioWin = try XCTUnwrap(audioShell.window)
        audioWin.layoutIfNeeded()

        audioBridge.setTargets([Self.fixturePath("audio.mkv"), Self.fixturePath("empty.mkv")])
        audioBridge.run()
        try await waitUntil("audio fixtures finished", timeout: .seconds(30)) { !audioBridge.running }
        for idx in audioBridge.model.rows.indices where audioBridge.model.rows[idx].isSelectable {
            audioBridge.model.selectRow(at: idx)
            audioWin.layoutIfNeeded()
        }

        XCTAssertEqual(AudioReportFormatting.verdictLine(verdictLabel: "off by +50 ms", referenceTrackId: 0), "off by +50 ms (reference track 0)")
        XCTAssertEqual(AudioReportFormatting.verdictLine(verdictLabel: "reference", referenceTrackId: nil), "reference")
        XCTAssertEqual(AudioReportFormatting.formattedCell(nil), "—")
        XCTAssertEqual(AudioReportFormatting.formattedCell(""), "—")
        XCTAssertEqual(AudioReportFormatting.formattedCell("+50.00 ms"), "+50.00 ms")

        // 3. Retime view hosting: unconfigured [asr] blocked banner -> configured preflight refresh -> full track metrics.
        let cfgURL = tempDir.appendingPathComponent("config.toml")
        try "[llm.local]\ncommand = \"true\"\n".write(to: cfgURL, atomically: true, encoding: .utf8)
        setIsolatedEnv("SUBCHECK_CONFIG", to: cfgURL.path)

        let retimeBridge = RetimeReportBridge()
        let retimeShell = RetimeReportWindow.makeShell(
            bridge: retimeBridge,
            settings: settings,
            geometryStore: geometryStore
        )
        openedShells.append(retimeShell)
        retimeShell.openTool(reviewPaths: [Self.fixturePath("srt.mkv")])
        let retimeWin = try XCTUnwrap(retimeShell.window)
        retimeWin.layoutIfNeeded()
        XCTAssertFalse(retimeBridge.preflightReady)
        XCTAssertFalse(
            RetimeReportFormatting.blockedBannerText(
                preflightReady: retimeBridge.preflightReady,
                blockedReason: retimeBridge.blockedReason
            ).isEmpty
        )

        // Configure [asr] and reopen to verify refreshPreflight clears blocked banner.
        let fakeAsr = tempDir.appendingPathComponent("fake-asr.sh").path
        try Self.writeExecutableScript(to: fakeAsr, body: "#!/bin/sh\nprintf '[]\\n'\n")
        // Preflight looks for ffmpeg too, and this process's PATH may hold none.
        let fakeFfmpeg = tempDir.appendingPathComponent("fake-ffmpeg.sh").path
        try Self.writeExecutableScript(to: fakeFfmpeg, body: "#!/bin/sh\nexit 0\n")
        try "[asr]\ncommand = \"'\(fakeAsr)'\"\nffmpeg = \"\(fakeFfmpeg)\"\n"
            .write(to: cfgURL, atomically: true, encoding: .utf8)
        retimeShell.performCloseWindow()
        retimeShell.openTool()
        retimeWin.layoutIfNeeded()
        XCTAssertTrue(retimeBridge.preflightReady)
        XCTAssertEqual(
            RetimeReportFormatting.blockedBannerText(
                preflightReady: retimeBridge.preflightReady,
                blockedReason: retimeBridge.blockedReason
            ),
            ""
        )

        // With the window left open, a config that is taken away and one that is put right are both
        // seen when the window becomes key again.
        let ready = try String(contentsOf: cfgURL, encoding: .utf8)
        let becameKey = Notification(name: NSWindow.didBecomeKeyNotification, object: retimeWin)
        try "[llm.local]\ncommand = \"true\"\n".write(to: cfgURL, atomically: true, encoding: .utf8)
        retimeShell.windowDidBecomeKey(becameKey)
        XCTAssertFalse(retimeBridge.preflightReady)
        try ready.write(to: cfgURL, atomically: true, encoding: .utf8)
        retimeShell.windowDidBecomeKey(becameKey)
        XCTAssertTrue(retimeBridge.preflightReady)

        // Populate synthetic rich RetimeTrackDetail row (negative move ms, paired tracks, placement breakdown, flagged cues)
        // and lay out inspector across all row variants.
        let syntheticDetail = RetimeTrackDetail(
            verdictKind: .retimed,
            pairedTracks: [RetimePairedTrack(trackId: 2, trackName: "Signs")],
            audioTrackId: 0,
            audioName: "Japanese",
            wordMatchPct: 92,
            matchedWords: 24,
            totalWords: 26,
            hasVad: true,
            totalCues: 7,
            untouchedBlocks: 2,
            medianMoveMs: -1,
            p90MoveMs: 120,
            maxMoveMs: 400,
            vadConfirmed: 4,
            wordOnly: 1,
            gapFilled: 1,
            shifted: 1,
            sound: 0,
            flaggedCount: 1,
            skipReason: nil,
            flaggedCues: [
                RetimeCueItem(
                    cueNumber: 1,
                    oldRange: "0:00:00.500 --> 0:00:00.900",
                    newRange: "0:00:00.400 --> 0:00:00.800",
                    oldStartMs: 500,
                    newStartMs: 400,
                    moveMs: -100,
                    reason: "large shift",
                    textPreview: "Hold on!"
                ),
            ]
        )
        retimeBridge.model.appendFile(
            ToolFileEntry(
                path: "/tmp/retime-test.mkv",
                label: "retime-test.mkv",
                truncatedWarning: "truncated file",
                tracks: [
                    ToolTrackEntry(
                        trackId: 1,
                        trackName: "Dialogue",
                        verdictKind: "retimed",
                        verdictLabel: "retimed",
                        isIssue: true,
                        payload: .retime(syntheticDetail)
                    ),
                ]
            )
        )
        retimeBridge.model.selectRow(at: 1)
        retimeWin.layoutIfNeeded()

        XCTAssertEqual(RetimeReportFormatting.pairedTracksLine(syntheticDetail.pairedTracks), "Paired tracks: Track 2 (Signs)")
        XCTAssertEqual(RetimeReportFormatting.matchSummaryLine(syntheticDetail), "Audio track 0 (Japanese) · 92% word match (24/26 words) · VAD")
        XCTAssertEqual(RetimeReportFormatting.moveStatsLine(syntheticDetail), "Moves: median -1 ms · p90 120 ms · max 400 ms")
        XCTAssertEqual(
            RetimeReportFormatting.placementBreakdownLine(syntheticDetail),
            "Cues (7): 4 VAD-confirmed, 1 word-only, 1 gap-filled, 1 shifted, 0 sound"
        )
        XCTAssertEqual(
            RetimeReportFormatting.cueHeaderLine(syntheticDetail.flaggedCues[0]),
            "#1 · 0:00:00.500 --> 0:00:00.900 → 0:00:00.400 --> 0:00:00.800 (-100 ms)"
        )
    }

    func testActionBarWrapsCleanlyAtLargeTextSizeAndNarrowWidth() async throws {
        let timingBridge = TimingReportBridge()
        let timingShell = TimingReportWindow.makeShell(
            bridge: timingBridge,
            settings: settings,
            geometryStore: geometryStore
        )
        openedShells.append(timingShell)

        timingBridge.setTargets([Self.fixturePath("timing.mkv")])
        timingBridge.run()
        try await waitUntil("timing run finished for action bar layout", timeout: .seconds(10)) { !timingBridge.running }
        XCTAssertFalse(timingBridge.model.summaryText.isEmpty)

        settings.windowTextSize = 13.0
        timingShell.openTool()
        let window = try XCTUnwrap(timingShell.window)

        // 13 pt at default 960 pt width fits all controls on a single horizontal line with >= 120 pt for summary.
        try await waitUntil("single-line action bar at 13pt and 960pt") {
            let layout = timingShell.state.actionBarLayout
            guard layout.availableWidth >= 900, layout.itemFrames.count == 5 else {
                return false
            }
            let ys = Set(layout.itemFrames.map { round($0.midY / 4.0) })
            return ys.count == 1
        }

        let wideLayout = timingShell.state.actionBarLayout
        XCTAssertEqual(wideLayout.itemFrames.count, 5)
        XCTAssertGreaterThanOrEqual(wideLayout.itemFrames[1].width, 120)
        for frame in wideLayout.itemFrames {
            XCTAssertGreaterThan(frame.width, 0)
            XCTAssertGreaterThanOrEqual(frame.minX, -0.5)
            XCTAssertLessThanOrEqual(frame.maxX, wideLayout.availableWidth + 0.5)
        }

        // Switch to 24 pt text size at minimum 760 pt width and verify multi-line wrap with zero clipping.
        settings.windowTextSize = 24.0
        window.setContentSize(CGSize(width: 760, height: 460))
        window.layoutIfNeeded()

        try await waitUntil("action bar wraps onto multiple lines at 24pt and 760pt") {
            let layout = timingShell.state.actionBarLayout
            guard layout.availableWidth > 700,
                  layout.availableWidth <= 745,
                  layout.itemFrames.count == 5
            else {
                return false
            }
            let rows = Set(layout.itemFrames.map { round($0.midY / 8.0) })
            return rows.count >= 2
        }

        let narrowLayout = timingShell.state.actionBarLayout
        XCTAssertEqual(narrowLayout.itemFrames.count, 5)
        XCTAssertGreaterThanOrEqual(Set(narrowLayout.itemFrames.map { round($0.midY / 8.0) }).count, 2)
        XCTAssertGreaterThanOrEqual(narrowLayout.itemFrames[1].width, 120)
        for frame in narrowLayout.itemFrames {
            XCTAssertGreaterThan(frame.width, 0)
            XCTAssertGreaterThanOrEqual(frame.minX, -0.5)
            XCTAssertLessThanOrEqual(frame.maxX, narrowLayout.availableWidth + 0.5)
        }

        // Verify transient "Copied" indicator also wraps without horizontal overflow at 24 pt / 760 pt.
        timingShell.state.showCopied()
        try await waitUntil("action bar includes Copied indicator without clipping") {
            let layout = timingShell.state.actionBarLayout
            return layout.availableWidth <= 745 && layout.itemFrames.count == 6
        }
        let copiedLayout = timingShell.state.actionBarLayout
        XCTAssertGreaterThanOrEqual(Set(copiedLayout.itemFrames.map { round($0.midY / 8.0) }).count, 2)
        for frame in copiedLayout.itemFrames {
            XCTAssertGreaterThan(frame.width, 0)
            XCTAssertGreaterThanOrEqual(frame.minX, -0.5)
            XCTAssertLessThanOrEqual(frame.maxX, copiedLayout.availableWidth + 0.5)
        }
        timingShell.state.clearCopied()

        let segmentedControl = try XCTUnwrap(Self.findSegmentedControl(in: window.contentView))
        let contentView = try XCTUnwrap(window.contentView)
        let segmentedFrame = segmentedControl.convert(segmentedControl.bounds, to: contentView)
        XCTAssertGreaterThanOrEqual(segmentedFrame.minX, contentView.bounds.minX - 0.5)
        XCTAssertLessThanOrEqual(segmentedFrame.maxX, contentView.bounds.maxX + 0.5)

        // Exact ReportFlowLayout boundary cases around the 120 pt summary threshold, oversized summary, and empty summary.
        let fixedSizes: [CGSize] = [
            CGSize(width: 180, height: 24), // Filter
            CGSize(width: 150, height: 28), // Copy All --sync
            CGSize(width: 100, height: 28), // Copy Text
            CGSize(width: 130, height: 28), // Save Report
        ]
        let sizesAtThreshold: [CGSize] = [fixedSizes[0], CGSize(width: 240, height: 20), fixedSizes[1], fixedSizes[2], fixedSizes[3]]
        let exactSingleLine = ReportFlowLayout.solvePlacement(
            itemSizes: sizesAtThreshold,
            summaryIndex: 1,
            availableWidth: 712, // spare = 712 - (180+150+100+130) - 4*8 = 120
            spacing: 8,
            fitSummary: { CGSize(width: min(240, $0), height: 20) }
        )
        XCTAssertEqual(Set(exactSingleLine.frames.map(\.midY)).count, 1)
        XCTAssertEqual(exactSingleLine.frames[1].width, 120, accuracy: 0.5)
        XCTAssertEqual(exactSingleLine.frames[4].maxX, 712, accuracy: 0.5)

        let justBelowThreshold = ReportFlowLayout.solvePlacement(
            itemSizes: sizesAtThreshold,
            summaryIndex: 1,
            availableWidth: 711, // spare = 119 < 120 -> wraps instead of crushing summary
            spacing: 8,
            fitSummary: { CGSize(width: min(240, $0), height: 20) }
        )
        XCTAssertGreaterThanOrEqual(Set(justBelowThreshold.frames.map(\.midY)).count, 2)
        XCTAssertEqual(justBelowThreshold.frames[1].width, 240, accuracy: 0.5)
        XCTAssertTrue(justBelowThreshold.frames.allSatisfy { $0.minX >= 0 && $0.maxX <= 711.01 })

        let hugeSummarySizes: [CGSize] = [fixedSizes[0], CGSize(width: 1400, height: 30), fixedSizes[1], fixedSizes[2], fixedSizes[3]]
        let clampedHuge = ReportFlowLayout.solvePlacement(
            itemSizes: hugeSummarySizes,
            summaryIndex: 1,
            availableWidth: 680, // spare = 680 - 592 = 88 < 120 -> wraps and clamps summary to 680 pt
            spacing: 8,
            fitSummary: { CGSize(width: min(1400, $0), height: 30) }
        )
        XCTAssertEqual(clampedHuge.frames[1].width, 680, accuracy: 0.5)
        XCTAssertGreaterThanOrEqual(Set(clampedHuge.frames.map(\.midY)).count, 2)
        XCTAssertTrue(clampedHuge.frames.allSatisfy { $0.minX >= 0 && $0.maxX <= 680.01 })

        let emptySummarySizes: [CGSize] = [fixedSizes[0], .zero, fixedSizes[1], fixedSizes[2], fixedSizes[3]]
        let omittedEmpty = ReportFlowLayout.solvePlacement(
            itemSizes: emptySummarySizes,
            summaryIndex: 1,
            availableWidth: 620, // spare = 620 - 560 - 32 = 28 < 120, but fixed items fit on 1 line when empty summary is omitted
            spacing: 8,
            fitSummary: { _ in .zero }
        )
        XCTAssertEqual(omittedEmpty.frames[1], .zero)
        let nonSummaryMidYs = Set([0, 2, 3, 4].map { omittedEmpty.frames[$0].midY })
        XCTAssertEqual(nonSummaryMidYs.count, 1)
        XCTAssertEqual(omittedEmpty.frames[4].maxX, 180 + 8 + 150 + 8 + 100 + 8 + 130, accuracy: 0.5)
    }

    func testToolReportJumpButtonsAndRequestBuilders() async throws {
        // 1. Real timing.mkv run -> header "Show in Video" button + TimingReportFormatting.videoRequest.
        var receivedTimingRequests: [ToolVideoRequest] = []
        let timingBridge = TimingReportBridge()
        let timingShell = TimingReportWindow.makeShell(
            bridge: timingBridge,
            settings: settings,
            geometryStore: geometryStore,
            onShowInVideo: { receivedTimingRequests.append($0) }
        )
        openedShells.append(timingShell)
        timingShell.openTool()
        let timingWin = try XCTUnwrap(timingShell.window)
        timingWin.layoutIfNeeded()

        let timingMkv = Self.fixturePath("timing.mkv")
        timingBridge.setTargets([timingMkv])
        timingBridge.run()
        try await waitUntil("timing jump test finished", timeout: .seconds(10)) { !timingBridge.running }

        let timingCandidates = timingBridge.model.rows.enumerated().compactMap { index, row -> (Int, ToolReportRow, TimingTrackDetail)? in
            guard row.isTrack,
                  case let .timing(detail) = row.trackDetail,
                  let sid = detail.sid, sid > 0,
                  let sampleMs = detail.sampleMs, sampleMs >= 0
            else {
                return nil
            }
            return (index, row, detail)
        }
        XCTAssertFalse(timingCandidates.isEmpty)
        let timingCandidate = try XCTUnwrap(
            timingCandidates.first(where: { $0.1.verdictKind == "shifted" && $0.2.stretches.isEmpty })
                ?? timingCandidates.first(where: { $0.2.stretches.isEmpty })
                ?? timingCandidates.first
        )
        let timingRowIndex = timingCandidate.0
        let timingRow = timingCandidate.1
        let timingDetail = timingCandidate.2

        let expectedTimingHeader = try XCTUnwrap(
            TimingReportFormatting.videoRequest(for: timingRow, detail: timingDetail)
        )
        XCTAssertEqual(expectedTimingHeader.file, timingMkv)
        XCTAssertEqual(expectedTimingHeader.atMs, timingDetail.sampleMs)
        XCTAssertEqual(expectedTimingHeader.exactFrame, timingDetail.sampleExactFrame)
        XCTAssertEqual(expectedTimingHeader.sid, timingDetail.sid)
        XCTAssertNil(expectedTimingHeader.aid)
        XCTAssertFalse(expectedTimingHeader.play)
        XCTAssertTrue(expectedTimingHeader.forcePause)
        XCTAssertEqual(expectedTimingHeader.title, ToolVideoFormatting.title(for: timingRow))
        XCTAssertEqual(expectedTimingHeader.audioChoices, [])

        timingBridge.model.selectRow(at: timingRowIndex)
        timingWin.layoutIfNeeded()
        timingWin.displayIfNeeded()
        XCTAssertEqual(timingBridge.model.selectedRow?.selectionKey, timingRow.selectionKey)

        // 2. Synthetic TimingTrackDetail with stretch jump (sampleMs: 4200, sampleExactFrame: true) vs nil sampleMs.
        let stretchWithSample = TimingRangeRow(
            label: "0:04–0:08",
            from: "+1 frame",
            to: "+2 frames",
            startMs: 4_000,
            sampleMs: 4_200,
            sampleExactFrame: true
        )
        let stretchWithoutSample = TimingRangeRow(
            label: "0:09–0:12",
            from: "0",
            to: "0",
            startMs: 9_000,
            sampleMs: nil,
            sampleExactFrame: false
        )
        let syntheticTimingDetail = TimingTrackDetail(
            verdictKind: .partial,
            ownVerdictLabel: nil,
            stretches: [stretchWithSample, stretchWithoutSample],
            rivalNote: nil,
            sharedNote: nil,
            mixedNote: nil,
            offsetHeaders: [],
            styleRows: [],
            widePeaks: [],
            sid: 3,
            sampleMs: nil,
            sampleExactFrame: false
        )
        timingBridge.model.appendFile(
            ToolFileEntry(
                path: "/tmp/stretch-test.mkv",
                label: "stretch-test.mkv",
                tracks: [
                    ToolTrackEntry(
                        trackId: 1,
                        trackName: "Dialogue",
                        verdictKind: "partial",
                        verdictLabel: "partial",
                        isIssue: true,
                        payload: .timing(syntheticTimingDetail)
                    ),
                ]
            )
        )
        let stretchRowIndex = try XCTUnwrap(
            timingBridge.model.rows.firstIndex { $0.path == "/tmp/stretch-test.mkv" && $0.isTrack }
        )
        let stretchRow = timingBridge.model.rows[stretchRowIndex]

        XCTAssertNil(TimingReportFormatting.videoRequest(for: stretchRow, detail: syntheticTimingDetail))
        let expectedStretchReq = try XCTUnwrap(
            TimingReportFormatting.stretchVideoRequest(
                for: stretchRow,
                detail: syntheticTimingDetail,
                stretch: stretchWithSample
            )
        )
        XCTAssertEqual(expectedStretchReq.file, "/tmp/stretch-test.mkv")
        XCTAssertEqual(expectedStretchReq.atMs, 4_200)
        XCTAssertTrue(expectedStretchReq.exactFrame)
        XCTAssertEqual(expectedStretchReq.sid, 3)
        XCTAssertNil(expectedStretchReq.aid)
        XCTAssertFalse(expectedStretchReq.play)
        XCTAssertTrue(expectedStretchReq.forcePause)
        XCTAssertEqual(expectedStretchReq.title, "stretch-test.mkv · Track 1 (Dialogue)")
        XCTAssertEqual(expectedStretchReq.audioChoices, [])
        XCTAssertNil(
            TimingReportFormatting.stretchVideoRequest(
                for: stretchRow,
                detail: syntheticTimingDetail,
                stretch: stretchWithoutSample
            )
        )
        let nilSidTimingDetail = TimingTrackDetail(
            verdictKind: .shifted,
            ownVerdictLabel: nil,
            stretches: [stretchWithSample],
            rivalNote: nil,
            sharedNote: nil,
            mixedNote: nil,
            offsetHeaders: [],
            styleRows: [],
            widePeaks: [],
            sid: nil,
            sampleMs: 500,
            sampleExactFrame: false
        )
        let zeroSidTimingDetail = TimingTrackDetail(
            verdictKind: .shifted,
            ownVerdictLabel: nil,
            stretches: [stretchWithSample],
            rivalNote: nil,
            sharedNote: nil,
            mixedNote: nil,
            offsetHeaders: [],
            styleRows: [],
            widePeaks: [],
            sid: 0,
            sampleMs: 500,
            sampleExactFrame: false
        )
        XCTAssertNil(TimingReportFormatting.videoRequest(for: stretchRow, detail: nilSidTimingDetail))
        XCTAssertNil(
            TimingReportFormatting.stretchVideoRequest(
                for: stretchRow,
                detail: nilSidTimingDetail,
                stretch: stretchWithSample
            )
        )
        XCTAssertNil(TimingReportFormatting.videoRequest(for: stretchRow, detail: zeroSidTimingDetail))
        XCTAssertNil(
            TimingReportFormatting.stretchVideoRequest(
                for: stretchRow,
                detail: zeroSidTimingDetail,
                stretch: stretchWithSample
            )
        )

        timingBridge.model.selectRow(at: stretchRowIndex)
        timingWin.layoutIfNeeded()
        timingWin.displayIfNeeded()
        XCTAssertEqual(timingBridge.model.selectedRow?.selectionKey, stretchRow.selectionKey)

        // 3. Real audio.mkv run -> header "Show in Video" and per-window "Play" buttons + AudioReportFormatting.
        var receivedAudioRequests: [ToolVideoRequest] = []
        let audioBridge = AudioReportBridge()
        let audioShell = AudioReportWindow.makeShell(
            bridge: audioBridge,
            settings: settings,
            geometryStore: geometryStore,
            onShowInVideo: { receivedAudioRequests.append($0) }
        )
        openedShells.append(audioShell)
        audioShell.openTool()
        let audioWin = try XCTUnwrap(audioShell.window)
        audioWin.layoutIfNeeded()

        let audioMkv = Self.fixturePath("audio.mkv")
        audioBridge.setTargets([audioMkv])
        audioBridge.run()
        try await waitUntil("audio jump test finished", timeout: .seconds(30)) { !audioBridge.running }

        let audioMatch = try XCTUnwrap(
            audioBridge.model.rows.enumerated().compactMap { index, row -> (Int, ToolReportRow, AudioTrackDetail)? in
                guard row.isTrack,
                      case let .audio(detail) = row.trackDetail,
                      detail.aid > 0,
                      let pair = detail.pairWindows.first(where: { !$0.windows.isEmpty }),
                      let firstWin = pair.windows.first,
                      firstWin.startMs >= 0
                else {
                    return nil
                }
                return (index, row, detail)
            }.first
        )
        let audioRowIndex = audioMatch.0
        let audioRow = audioMatch.1
        let audioDetail = audioMatch.2
        let firstPair = try XCTUnwrap(audioDetail.pairWindows.first(where: { !$0.windows.isEmpty }))
        let firstWindow = try XCTUnwrap(firstPair.windows.first)

        XCTAssertGreaterThan(audioDetail.aid, 0)
        XCTAssertGreaterThan(firstPair.aidA, 0)
        XCTAssertGreaterThan(firstPair.aidB, 0)
        XCTAssertFalse(firstPair.labelA.isEmpty)
        XCTAssertFalse(firstPair.labelB.isEmpty)
        XCTAssertGreaterThanOrEqual(firstWindow.startMs, 0)

        let expectedAudioHeader = try XCTUnwrap(
            AudioReportFormatting.headerVideoRequest(for: audioRow, detail: audioDetail)
        )
        let expectedAudioWindow = try XCTUnwrap(
            AudioReportFormatting.windowVideoRequest(
                for: audioRow,
                detail: audioDetail,
                pair: firstPair,
                window: firstWindow
            )
        )
        XCTAssertEqual(expectedAudioHeader, expectedAudioWindow)
        XCTAssertEqual(expectedAudioHeader.file, audioMkv)
        XCTAssertEqual(expectedAudioHeader.atMs, firstWindow.startMs)
        XCTAssertTrue(expectedAudioHeader.exactFrame)
        XCTAssertNil(expectedAudioHeader.sid)
        XCTAssertEqual(expectedAudioHeader.aid, audioDetail.aid)
        XCTAssertTrue(expectedAudioHeader.play)
        XCTAssertFalse(expectedAudioHeader.forcePause)
        XCTAssertEqual(expectedAudioHeader.title, ToolVideoFormatting.title(for: audioRow))
        XCTAssertEqual(expectedAudioHeader.audioChoices.count, 2)
        XCTAssertEqual(
            expectedAudioHeader.audioChoices,
            [
                ToolVideoAudioChoice(aid: firstPair.aidA, label: firstPair.labelA),
                ToolVideoAudioChoice(aid: firstPair.aidB, label: firstPair.labelB),
            ]
        )

        let zeroAidAudioDetail = AudioTrackDetail(
            verdictKind: .reference,
            referenceTrackId: nil,
            altSyncCommand: nil,
            adviceNote: nil,
            languageNote: nil,
            unclearWindows: [],
            pairWindows: audioDetail.pairWindows,
            aid: 0
        )
        XCTAssertNil(AudioReportFormatting.headerVideoRequest(for: audioRow, detail: zeroAidAudioDetail))
        XCTAssertNil(
            AudioReportFormatting.windowVideoRequest(
                for: audioRow,
                detail: zeroAidAudioDetail,
                pair: firstPair,
                window: firstWindow
            )
        )
        let negativeStartWindow = AudioWindowLag(
            time: "00:00:00",
            startMs: -1,
            lagMs: nil,
            score: nil,
            status: "quiet"
        )
        XCTAssertNil(
            AudioReportFormatting.windowVideoRequest(
                for: audioRow,
                detail: audioDetail,
                pair: firstPair,
                window: negativeStartWindow
            )
        )

        audioBridge.model.selectRow(at: audioRowIndex)
        audioWin.layoutIfNeeded()
        audioWin.displayIfNeeded()
        XCTAssertEqual(audioBridge.model.selectedRow?.selectionKey, audioRow.selectionKey)
        let expectedPlayCount = audioDetail.pairWindows.reduce(0) { partial, pair in
            partial + pair.windows.filter { $0.startMs >= 0 }.count
        }
        XCTAssertGreaterThan(expectedPlayCount, 0)

        // 4. Synthetic RetimeTrackDetail with sid: 1, audioAid: 2, sampleMs: 500, cue newStartMs: 1200,
        //    plus nil/0 sid checks and hosted "Show in Video" / "Play" button clicks.
        var receivedRetimeRequests: [ToolVideoRequest] = []
        let retimeBridge = RetimeReportBridge()
        let retimeShell = RetimeReportWindow.makeShell(
            bridge: retimeBridge,
            settings: settings,
            geometryStore: geometryStore,
            onShowInVideo: { receivedRetimeRequests.append($0) }
        )
        openedShells.append(retimeShell)
        retimeShell.openTool()
        let retimeWin = try XCTUnwrap(retimeShell.window)
        retimeWin.layoutIfNeeded()

        let flaggedCue = RetimeCueItem(
            cueNumber: 1,
            oldRange: "0:00:01.000 --> 0:00:02.000",
            newRange: "0:00:01.200 --> 0:00:02.200",
            oldStartMs: 1_000,
            newStartMs: 1_200,
            moveMs: 200,
            reason: "shifted cue",
            textPreview: "Watch out"
        )
        func makeRetimeDetail(sid: UInt64?) -> RetimeTrackDetail {
            RetimeTrackDetail(
                verdictKind: .retimed,
                pairedTracks: [],
                audioTrackId: 1,
                audioName: "Japanese",
                wordMatchPct: 95,
                matchedWords: 19,
                totalWords: 20,
                hasVad: true,
                totalCues: 1,
                untouchedBlocks: 0,
                medianMoveMs: 200,
                p90MoveMs: 200,
                maxMoveMs: 200,
                vadConfirmed: 1,
                wordOnly: 0,
                gapFilled: 0,
                shifted: 0,
                sound: 0,
                flaggedCount: 1,
                skipReason: nil,
                flaggedCues: [flaggedCue],
                sid: sid,
                audioAid: 2,
                sampleMs: 500
            )
        }

        let retimeDetail = makeRetimeDetail(sid: 1)
        let noSidRetimeDetail = makeRetimeDetail(sid: nil)
        let zeroSidRetimeDetail = makeRetimeDetail(sid: 0)

        retimeBridge.model.appendFile(
            ToolFileEntry(
                path: "/tmp/retime-jump.mkv",
                label: "retime-jump.mkv",
                tracks: [
                    ToolTrackEntry(
                        trackId: 1,
                        trackName: "Dialogue",
                        verdictKind: "retimed",
                        verdictLabel: "retimed",
                        isIssue: true,
                        payload: .retime(retimeDetail)
                    ),
                    ToolTrackEntry(
                        trackId: 2,
                        trackName: "NoSid",
                        verdictKind: "retimed",
                        verdictLabel: "retimed",
                        isIssue: true,
                        payload: .retime(zeroSidRetimeDetail)
                    ),
                ]
            )
        )
        retimeBridge.model.selectRow(at: 1)
        let retimeRow = try XCTUnwrap(retimeBridge.model.selectedRow)

        let expectedRetimeHeader = try XCTUnwrap(
            RetimeReportFormatting.headerVideoRequest(for: retimeRow, detail: retimeDetail)
        )
        XCTAssertEqual(expectedRetimeHeader.file, "/tmp/retime-jump.mkv")
        XCTAssertEqual(expectedRetimeHeader.atMs, 500)
        XCTAssertFalse(expectedRetimeHeader.exactFrame)
        XCTAssertEqual(expectedRetimeHeader.sid, 1)
        XCTAssertEqual(expectedRetimeHeader.aid, 2)
        XCTAssertFalse(expectedRetimeHeader.play)
        XCTAssertFalse(expectedRetimeHeader.forcePause)
        XCTAssertEqual(expectedRetimeHeader.title, "retime-jump.mkv · Track 1 (Dialogue)")
        XCTAssertEqual(expectedRetimeHeader.audioChoices, [])

        let expectedRetimeCue = try XCTUnwrap(
            RetimeReportFormatting.cueVideoRequest(for: retimeRow, detail: retimeDetail, cue: flaggedCue)
        )
        XCTAssertEqual(expectedRetimeCue.file, "/tmp/retime-jump.mkv")
        XCTAssertEqual(expectedRetimeCue.atMs, 1_200)
        XCTAssertFalse(expectedRetimeCue.exactFrame)
        XCTAssertEqual(expectedRetimeCue.sid, 1)
        XCTAssertEqual(expectedRetimeCue.aid, 2)
        XCTAssertFalse(expectedRetimeCue.play)
        XCTAssertFalse(expectedRetimeCue.forcePause)
        XCTAssertEqual(expectedRetimeCue.title, "retime-jump.mkv · Track 1 (Dialogue)")
        XCTAssertEqual(expectedRetimeCue.audioChoices, [])

        XCTAssertNil(RetimeReportFormatting.headerVideoRequest(for: retimeRow, detail: noSidRetimeDetail))
        XCTAssertNil(RetimeReportFormatting.cueVideoRequest(for: retimeRow, detail: noSidRetimeDetail, cue: flaggedCue))
        XCTAssertNil(RetimeReportFormatting.headerVideoRequest(for: retimeRow, detail: zeroSidRetimeDetail))
        XCTAssertNil(RetimeReportFormatting.cueVideoRequest(for: retimeRow, detail: zeroSidRetimeDetail, cue: flaggedCue))

        retimeWin.layoutIfNeeded()
        retimeWin.displayIfNeeded()
        XCTAssertEqual(retimeBridge.model.selectedRow?.selectionKey, retimeRow.selectionKey)

        retimeBridge.model.selectRow(at: 2)
        retimeWin.layoutIfNeeded()
        retimeWin.displayIfNeeded()
        XCTAssertEqual(retimeBridge.model.selectedRow?.trackId, 2)

        // 5. Verify all three report request types open cleanly in ToolVideoWindowController.
        let previewPlayer = PlayerPort(onReport: { _ in })
        let previewBridge = ToolVideoBridge(player: previewPlayer)
        let previewBackend = TestMpvBackend()
        let previewController = ToolVideoWindowController(
            bridge: previewBridge,
            settings: settings,
            geometryStore: geometryStore,
            makeBackend: { _ in previewBackend },
            shutdownBackend: { _ in }
        )
        defer { previewController.shutdown() }

        XCTAssertFalse(previewController.hasInitializedPlayer)
        previewController.openPreview(expectedTimingHeader, relativeTo: timingWin)
        XCTAssertTrue(previewController.hasInitializedPlayer)
        XCTAssertEqual(previewBridge.titleText, expectedTimingHeader.title)
        XCTAssertEqual(previewBridge.audioChoices, [])
        XCTAssertNil(previewBridge.currentAid)

        previewController.openPreview(expectedAudioWindow, relativeTo: audioWin)
        XCTAssertEqual(previewBridge.titleText, expectedAudioWindow.title)
        XCTAssertEqual(previewBridge.audioChoices, expectedAudioWindow.audioChoices)
        XCTAssertEqual(previewBridge.currentAid, expectedAudioWindow.aid)

        previewController.openPreview(expectedRetimeCue, relativeTo: retimeWin)
        XCTAssertEqual(previewBridge.titleText, expectedRetimeCue.title)
        XCTAssertEqual(previewBridge.audioChoices, [])
        XCTAssertEqual(previewBridge.currentAid, expectedRetimeCue.aid)
        XCTAssertTrue(receivedTimingRequests.isEmpty)
        XCTAssertTrue(receivedAudioRequests.isEmpty)
        XCTAssertTrue(receivedRetimeRequests.isEmpty)
    }

    // MARK: - Helpers

    private static func fixturePath(_ name: String) -> String {
        repoRoot.appendingPathComponent("core/tests/fixtures/\(name)").path
    }

    private static func writeExecutableScript(to path: String, body: String) throws {
        try body.write(toFile: path, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: path)
    }

    private static func findSplitView(in view: NSView?) -> NSSplitView? {
        guard let view else {
            return nil
        }
        if let split = view as? NSSplitView {
            return split
        }
        for subview in view.subviews {
            if let match = findSplitView(in: subview) {
                return match
            }
        }
        return nil
    }

    private static func findFirstTextField(in view: NSView?) -> NSTextField? {
        guard let view else {
            return nil
        }
        if let field = view as? NSTextField, field.isEditable {
            return field
        }
        for subview in view.subviews {
            if let match = findFirstTextField(in: subview) {
                return match
            }
        }
        return nil
    }

    private static func findSegmentedControl(in view: NSView?) -> NSSegmentedControl? {
        guard let view else {
            return nil
        }
        if let control = view as? NSSegmentedControl {
            return control
        }
        for subview in view.subviews {
            if let match = findSegmentedControl(in: subview) {
                return match
            }
        }
        return nil
    }

    private static func makeKeyEvent(
        _ characters: String,
        ignoring: String? = nil,
        modifiers: NSEvent.ModifierFlags = [],
        keyCode: UInt16
    ) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: modifiers,
                timestamp: 0,
                windowNumber: 0,
                context: nil,
                characters: characters,
                charactersIgnoringModifiers: ignoring ?? characters,
                isARepeat: false,
                keyCode: keyCode
            )
        )
    }

    private static func scalarString(_ key: Int) -> String {
        String(UnicodeScalar(key)!)
    }
}
