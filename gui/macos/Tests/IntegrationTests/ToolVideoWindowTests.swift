import AppKit
import SwiftUI
import XCTest
@testable import SubcheckCore

@MainActor
final class ToolVideoWindowTests: IsolatedBridgeTestCase {
    @MainActor
    private final class SpyMpvBackend: MpvBackend {
        enum RequestKind: Equatable {
            case getProperty(String)
            case setProperty(String, MpvValue)
            case command([String])
        }

        struct Request: Equatable {
            let replyID: UInt64
            let kind: RequestKind
        }

        var isReady = true
        weak var delegate: (any MpvBackendDelegate)?

        private(set) var requests: [Request] = []
        private(set) var commands: [[String]] = []
        private(set) var pauseRefreshCount = 0
        private(set) var stopCount = 0

        var autoRespond = true
        var failNextLoad = false
        var loadedPath: String?
        var pausedState = true
        var timePosSeconds: Double = 1.0

        func getProperty(_ name: String, replyID: UInt64) {
            requests.append(Request(replyID: replyID, kind: .getProperty(name)))
            guard autoRespond else { return }

            switch name {
            case "path":
                if let loadedPath {
                    delegate?.mpvAnswered(replyID: replyID, error: nil, value: .string(loadedPath))
                } else {
                    delegate?.mpvAnswered(replyID: replyID, error: "property unavailable", value: nil)
                }
            case "pause":
                delegate?.mpvAnswered(replyID: replyID, error: nil, value: .bool(pausedState))
            case "time-pos":
                if loadedPath != nil {
                    delegate?.mpvAnswered(replyID: replyID, error: nil, value: .double(timePosSeconds))
                } else {
                    delegate?.mpvAnswered(replyID: replyID, error: "property unavailable", value: nil)
                }
            default:
                delegate?.mpvAnswered(replyID: replyID, error: nil, value: nil)
            }
        }

        func setProperty(_ name: String, value: MpvValue, replyID: UInt64) {
            requests.append(Request(replyID: replyID, kind: .setProperty(name, value)))
            if name == "pause", let flag = value.boolValue {
                pausedState = flag
            }
            guard autoRespond else { return }
            delegate?.mpvAnswered(replyID: replyID, error: nil, value: nil)
        }

        func command(_ args: [String], replyID: UInt64) {
            requests.append(Request(replyID: replyID, kind: .command(args)))
            commands.append(args)
            guard autoRespond else { return }

            switch args.first {
            case "loadfile":
                if failNextLoad {
                    failNextLoad = false
                    loadedPath = nil
                    delegate?.mpvAnswered(replyID: replyID, error: nil, value: nil)
                    delegate?.mpvEndFile(.error)
                    return
                }
                loadedPath = args.count > 1 ? args[1] : ""
                pausedState = !(args.last?.contains("pause=no") ?? false)
                delegate?.mpvAnswered(replyID: replyID, error: nil, value: nil)
                delegate?.mpvPlaybackRestart()
                delegate?.mpvVoConfiguredChanged(true)
                delegate?.mpvTimePosChanged(timePosSeconds)

            case "seek":
                delegate?.mpvAnswered(replyID: replyID, error: nil, value: nil)
                delegate?.mpvPlaybackRestart()

            case "frame-step":
                pausedState = true
                timePosSeconds += 0.04
                delegate?.mpvAnswered(replyID: replyID, error: nil, value: nil)
                delegate?.mpvTimePosChanged(timePosSeconds)

            case "frame-back-step":
                pausedState = true
                timePosSeconds = max(0.0, timePosSeconds - 0.04)
                delegate?.mpvAnswered(replyID: replyID, error: nil, value: nil)
                delegate?.mpvPlaybackRestart()

            case "cycle" where args == ["cycle", "pause"]:
                pausedState.toggle()
                delegate?.mpvAnswered(replyID: replyID, error: nil, value: nil)
                delegate?.mpvPauseChanged(pausedState)

            case "stop":
                loadedPath = nil
                delegate?.mpvAnswered(replyID: replyID, error: nil, value: nil)
                delegate?.mpvVoConfiguredChanged(false)
                delegate?.mpvEndFile(.stopped)

            default:
                delegate?.mpvAnswered(replyID: replyID, error: nil, value: nil)
            }
        }

        func refreshPauseObserve() {
            pauseRefreshCount += 1
        }

        func stop() {
            stopCount += 1
            loadedPath = nil
        }
    }

    private var geometryStore: WindowGeometryStore!
    private var controllers: [ToolVideoWindowController] = []
    private var extraWindows: [NSWindow] = []

    override func setUp() async throws {
        try await super.setUp()
        _ = NSApplication.shared
        let mpvConfigDir = tempDir.appendingPathComponent("mpv-config", isDirectory: true)
        try FileManager.default.createDirectory(at: mpvConfigDir, withIntermediateDirectories: true)
        setIsolatedEnv("SUBCHECK_MPV_CONFIG_DIR", to: mpvConfigDir.path)

        let defaults = UserDefaults(suiteName: defaultsSuiteName)!
        geometryStore = WindowGeometryStore(defaults: defaults)
    }

    override func tearDown() async throws {
        for controller in controllers {
            controller.shutdown()
            controller.window?.close()
        }
        controllers.removeAll()

        for window in extraWindows {
            window.orderOut(nil)
            window.close()
        }
        extraWindows.removeAll()
        geometryStore = nil
        try await super.tearDown()
    }

    func testLazyBackendInitializationTitleGeometryAndCloseWithoutQuitting() throws {
        let model = ToolReportModel()
        model.appendFile(
            ToolFileEntry(
                path: "/tmp/ep01.mkv",
                label: "ep01.mkv",
                tracks: [
                    ToolTrackEntry(trackId: 2, trackName: "Eng", verdictKind: "shifted", verdictLabel: "shifted", isIssue: true),
                    ToolTrackEntry(trackId: 2, trackName: "", verdictKind: "shifted", verdictLabel: "shifted", isIssue: true),
                ]
            )
        )
        XCTAssertEqual(ToolVideoFormatting.title(for: model.rows[1]), "ep01.mkv · Track 2 (Eng)")
        XCTAssertEqual(ToolVideoFormatting.title(for: model.rows[2]), "ep01.mkv · Track 2")
        XCTAssertEqual(ToolVideoFormatting.windowTitle(for: ""), "Video Preview · subcheck")
        XCTAssertEqual(
            ToolVideoFormatting.windowTitle(for: ToolVideoFormatting.title(for: model.rows[1])),
            "ep01.mkv · Track 2 (Eng) · subcheck"
        )

        // Independent Review player must stay untouched throughout all tool video actions.
        let reviewBackend = SpyMpvBackend()
        let reviewPlayer = PlayerPort(onReport: { _ in })
        reviewPlayer.attach(reviewBackend)
        reviewPlayer.run(.open(
            moment: Moment(file: "/review/episode.mkv", startUs: 2_000_000, sid: 1, aid: nil),
            how: .load,
            options: [],
            play: false,
            forcePause: false
        ))
        XCTAssertTrue(reviewPlayer.isShowingVideo)
        let baselineReviewRequests = reviewBackend.requests.count

        let mainWindow = makeWindow(frame: NSRect(x: 100, y: 120, width: 1000, height: 700))
        let toolPlayer = PlayerPort(onReport: { _ in })
        let toolBridge = ToolVideoBridge(player: toolPlayer)

        var makeBackendCount = 0
        var shutdownBackendCount = 0
        var spyBackend: SpyMpvBackend?
        let controller = ToolVideoWindowController(
            bridge: toolBridge,
            settings: settings,
            geometryStore: geometryStore,
            makeBackend: { _ in
                makeBackendCount += 1
                let spy = SpyMpvBackend()
                spyBackend = spy
                return spy
            },
            shutdownBackend: { _ in
                shutdownBackendCount += 1
            }
        )
        controllers.append(controller)

        let window = try XCTUnwrap(controller.window)
        XCTAssertEqual(makeBackendCount, 0)
        XCTAssertFalse(controller.hasInitializedPlayer)
        XCTAssertNil(controller.metalVideoView)
        XCTAssertFalse(controller.isVisible)
        XCTAssertNil(window.parent)
        XCTAssertEqual(window.title, "Video Preview · subcheck")
        XCTAssertEqual(window.contentMinSize, CGSize(width: 480, height: 320))

        // First openPreview lazily initializes MetalVideoView + backend and opens at default 800x500.
        let firstTitle = ToolVideoFormatting.title(for: model.rows[1])
        controller.openPreview(
            ToolVideoRequest(
                file: "/tmp/ep01.mkv",
                atMs: 1_500,
                exactFrame: true,
                sid: 2,
                aid: nil,
                play: false,
                forcePause: true,
                title: firstTitle,
                audioChoices: []
            ),
            relativeTo: mainWindow
        )

        XCTAssertEqual(makeBackendCount, 1)
        XCTAssertTrue(controller.hasInitializedPlayer)
        XCTAssertNotNil(controller.metalVideoView)
        XCTAssertTrue(controller.isVisible)
        XCTAssertNil(window.parent)
        XCTAssertEqual(window.title, "ep01.mkv · Track 2 (Eng) · subcheck")
        XCTAssertEqual(window.frame.size.width, WindowGeometryStore.defaultToolVideoSize.width, accuracy: 2.0)
        XCTAssertEqual(window.frame.size.height, WindowGeometryStore.defaultToolVideoSize.height, accuracy: 2.0)
        XCTAssertTrue(toolBridge.hasFile)
        XCTAssertTrue(toolBridge.showing)

        // Overlay slot above videoSlot must stay non-hit-testing so clicks reach MetalVideoView.
        if let contentView = window.contentView, let metalView = controller.metalVideoView {
            let centerInContent = contentView.convert(
                CGPoint(x: metalView.bounds.midX, y: metalView.bounds.midY),
                from: metalView
            )
            let hit = contentView.hitTest(centerInContent)
            XCTAssertTrue(hit === metalView || hit === metalView.superview)
        }

        // Second openPreview reuses the existing backend without calling makeBackend again, and syncs fallback title.
        controller.openPreview(
            ToolVideoRequest(
                file: "/tmp/ep01.mkv",
                atMs: 3_000,
                exactFrame: false,
                sid: 2,
                aid: nil,
                play: false,
                forcePause: true,
                title: "",
                audioChoices: []
            ),
            relativeTo: mainWindow
        )
        XCTAssertEqual(makeBackendCount, 1)
        XCTAssertEqual(window.title, "Video Preview · subcheck")
        XCTAssertEqual(spyBackend?.commands.filter { $0.first == "loadfile" }.count, 1)
        XCTAssertEqual(spyBackend?.commands.filter { $0.first == "seek" }.count, 1)

        // Custom frame persists under .toolVideo and restores after performCloseWindow().
        let customFrame = NSRect(x: 180, y: 160, width: 720, height: 440)
        window.setFrame(customFrame, display: true)
        controller.saveFrameIfVisible()
        let saved = try XCTUnwrap(geometryStore.savedFrame(for: .toolVideo))
        XCTAssertEqual(saved.size.width, 720, accuracy: 2.0)
        XCTAssertEqual(saved.size.height, 440, accuracy: 2.0)

        controller.performCloseWindow()
        XCTAssertFalse(controller.isVisible)
        XCTAssertFalse(toolBridge.hasFile)
        XCTAssertFalse(toolBridge.showing)
        XCTAssertTrue(spyBackend?.commands.contains(["stop"]) ?? false)

        // Review player was completely untouched.
        XCTAssertEqual(reviewBackend.requests.count, baselineReviewRequests)
        XCTAssertEqual(reviewBackend.stopCount, 0)
        XCTAssertTrue(reviewPlayer.isShowingVideo)

        // Reopening restores the custom .toolVideo frame without recreating the backend.
        controller.openPreview(
            ToolVideoRequest(
                file: "/tmp/ep01.mkv",
                atMs: 1_000,
                exactFrame: true,
                sid: 2,
                aid: nil,
                play: false,
                forcePause: true,
                title: firstTitle,
                audioChoices: []
            ),
            relativeTo: mainWindow
        )
        XCTAssertEqual(makeBackendCount, 1)
        XCTAssertTrue(controller.isVisible)
        XCTAssertEqual(window.title, "ep01.mkv · Track 2 (Eng) · subcheck")
        XCTAssertEqual(window.frame.size.width, 720, accuracy: 2.0)
        XCTAssertEqual(window.frame.size.height, 440, accuracy: 2.0)

        controller.closeTool()
        XCTAssertFalse(controller.isVisible)
        XCTAssertFalse(toolBridge.hasFile)

        controller.shutdown()
        controller.shutdown()
        XCTAssertEqual(shutdownBackendCount, 1)
        XCTAssertNil(controller.metalVideoView)
    }

    func testToolVideoWindowShortcutsAndSuppression() async throws {
        let space = try Self.makeKeyEvent(" ", keyCode: 49)
        let left = try Self.makeKeyEvent(
            Self.scalarString(NSLeftArrowFunctionKey),
            modifiers: [.numericPad, .function],
            keyCode: 123
        )
        let right = try Self.makeKeyEvent(
            Self.scalarString(NSRightArrowFunctionKey),
            modifiers: [.numericPad, .function],
            keyCode: 124
        )
        let comma = try Self.makeKeyEvent(",", keyCode: 43)
        let period = try Self.makeKeyEvent(".", keyCode: 47)
        let leftBracket = try Self.makeKeyEvent("[", keyCode: 33)
        let rightBracket = try Self.makeKeyEvent("]", keyCode: 30)
        let escape = try Self.makeKeyEvent("\u{1B}", keyCode: 53)
        let unrelated = try Self.makeKeyEvent("a", keyCode: 0)

        let playbackCases: [(NSEvent, ToolVideoKeyAction)] = [
            (space, .togglePlayPause),
            (left, .seekBack5),
            (right, .seekForward5),
            (comma, .seekBack1),
            (period, .seekForward1),
            (leftBracket, .previousFrame),
            (rightBracket, .nextFrame),
        ]

        for (event, expected) in playbackCases {
            XCTAssertEqual(
                ToolVideoWindow.action(for: event, isEditingText: false, hasSheet: false, isMenuOpen: false, hasFile: true),
                expected
            )
            // Suppression while editing text, sheet active, menu open, or !hasFile.
            XCTAssertNil(ToolVideoWindow.action(for: event, isEditingText: true, hasSheet: false, isMenuOpen: false, hasFile: true))
            XCTAssertNil(ToolVideoWindow.action(for: event, isEditingText: false, hasSheet: true, isMenuOpen: false, hasFile: true))
            XCTAssertNil(ToolVideoWindow.action(for: event, isEditingText: false, hasSheet: false, isMenuOpen: true, hasFile: true))
            XCTAssertNil(ToolVideoWindow.action(for: event, isEditingText: false, hasSheet: false, isMenuOpen: false, hasFile: false))
        }

        // Escape still closes when !hasFile (e.g., error banner visible), unless editing, sheet, or menu is open.
        XCTAssertEqual(
            ToolVideoWindow.action(for: escape, isEditingText: false, hasSheet: false, isMenuOpen: false, hasFile: true),
            .close
        )
        XCTAssertEqual(
            ToolVideoWindow.action(for: escape, isEditingText: false, hasSheet: false, isMenuOpen: false, hasFile: false),
            .close
        )
        XCTAssertNil(ToolVideoWindow.action(for: escape, isEditingText: true, hasSheet: false, isMenuOpen: false, hasFile: false))
        XCTAssertNil(ToolVideoWindow.action(for: escape, isEditingText: false, hasSheet: true, isMenuOpen: false, hasFile: false))
        XCTAssertNil(ToolVideoWindow.action(for: escape, isEditingText: false, hasSheet: false, isMenuOpen: true, hasFile: false))

        XCTAssertNil(ToolVideoWindow.action(for: unrelated, isEditingText: false, hasSheet: false, isMenuOpen: false, hasFile: true))

        // Modified shortcuts and keyUp events are rejected.
        let cmdSpace = try Self.makeKeyEvent(" ", modifiers: [.command], keyCode: 49)
        let shiftLeftBracket = try Self.makeKeyEvent("[", modifiers: [.shift], keyCode: 33)
        let optionLeft = try Self.makeKeyEvent(
            Self.scalarString(NSLeftArrowFunctionKey),
            modifiers: [.option, .numericPad, .function],
            keyCode: 123
        )
        let controlPeriod = try Self.makeKeyEvent(".", modifiers: [.control], keyCode: 47)
        let cmdEscape = try Self.makeKeyEvent("\u{1B}", modifiers: [.command], keyCode: 53)
        let spaceUp = try Self.makeKeyEvent(" ", type: .keyUp, keyCode: 49)
        for event in [cmdSpace, shiftLeftBracket, optionLeft, controlPeriod, cmdEscape, spaceUp] {
            XCTAssertNil(ToolVideoWindow.action(for: event, isEditingText: false, hasSheet: false, isMenuOpen: false, hasFile: true))
        }

        // Live NSEvent dispatch through ToolVideoWindow.sendEvent into SpyMpvBackend.
        let toolPlayer = PlayerPort(onReport: { _ in })
        let toolBridge = ToolVideoBridge(player: toolPlayer)
        let spy = SpyMpvBackend()
        let controller = ToolVideoWindowController(
            bridge: toolBridge,
            settings: settings,
            geometryStore: geometryStore,
            makeBackend: { _ in spy },
            shutdownBackend: { _ in }
        )
        controllers.append(controller)

        controller.openPreview(
            ToolVideoRequest(
                file: "/tmp/ep01.mkv",
                atMs: 1_000,
                exactFrame: true,
                sid: 1,
                aid: nil,
                play: false,
                forcePause: true,
                title: "ep01.mkv",
                audioChoices: []
            )
        )
        let window = try XCTUnwrap(controller.window as? ToolVideoWindow)
        window.makeFirstResponder(nil)

        let baselineCommands = spy.commands.count
        window.sendEvent(space)
        window.sendEvent(left)
        window.sendEvent(right)
        window.sendEvent(comma)
        window.sendEvent(period)
        window.sendEvent(leftBracket)
        window.sendEvent(rightBracket)

        let dispatched = Array(spy.commands.dropFirst(baselineCommands))
        XCTAssertEqual(
            dispatched,
            [
                ["cycle", "pause"],
                ["seek", "-5", "relative+exact"],
                ["seek", "5", "relative+exact"],
                ["seek", "-1", "relative+exact"],
                ["seek", "1", "relative+exact"],
                ["frame-back-step"],
                ["frame-step"],
            ]
        )

        // Modified shortcut is not routed to mpv.
        let countBeforeMod = spy.commands.count
        window.sendEvent(cmdSpace)
        window.sendEvent(shiftLeftBracket)
        XCTAssertEqual(spy.commands.count, countBeforeMod)

        // Focusing an NSTextField suppresses both playback keys and Esc.
        let tempField = NSTextField(frame: NSRect(x: 10, y: 10, width: 120, height: 22))
        window.contentView?.addSubview(tempField)
        XCTAssertTrue(window.makeFirstResponder(tempField))
        window.sendEvent(space)
        window.sendEvent(escape)
        XCTAssertEqual(spy.commands.count, countBeforeMod)
        XCTAssertTrue(controller.isVisible)
        window.makeFirstResponder(nil)
        tempField.removeFromSuperview()

        // Tracking an NSMenu suppresses both playback keys and Esc, and resigning clears it.
        let dummyMenu = NSMenu(title: "Audio")
        NotificationCenter.default.post(name: NSMenu.didBeginTrackingNotification, object: dummyMenu)
        try await waitUntil("menu tracking started") { window.isMenuOpen }
        window.sendEvent(space)
        window.sendEvent(escape)
        XCTAssertEqual(spy.commands.count, countBeforeMod)
        XCTAssertTrue(controller.isVisible)
        NotificationCenter.default.post(name: NSMenu.didEndTrackingNotification, object: dummyMenu)
        try await waitUntil("menu tracking ended") { !window.isMenuOpen }

        NotificationCenter.default.post(name: NSMenu.didBeginTrackingNotification, object: dummyMenu)
        try await waitUntil("menu tracking restarted") { window.isMenuOpen }
        NotificationCenter.default.post(name: NSApplication.didResignActiveNotification, object: nil)
        try await waitUntil("resign active clears menu tracking") { !window.isMenuOpen }

        // With an error banner (!hasFile), playback shortcuts are ignored while Esc still closes the window.
        spy.failNextLoad = true
        controller.openPreview(
            ToolVideoRequest(
                file: "/missing.mkv",
                atMs: 0,
                exactFrame: true,
                sid: nil,
                aid: nil,
                play: false,
                forcePause: true,
                title: "missing.mkv",
                audioChoices: []
            )
        )
        XCTAssertFalse(toolBridge.hasFile)
        XCTAssertEqual(toolBridge.errorText, "The video could not open /missing.mkv")
        XCTAssertTrue(controller.isVisible)

        let countWithError = spy.commands.count
        for event in [space, left, right, comma, period, leftBracket, rightBracket] {
            window.sendEvent(event)
        }
        XCTAssertEqual(spy.commands.count, countWithError)
        XCTAssertTrue(controller.isVisible)

        window.sendEvent(escape)
        XCTAssertFalse(controller.isVisible)
        XCTAssertFalse(toolBridge.hasFile)
    }

    func testAudioSwitcherVisibilityAndLiveLibMpvVoNullLifecycle() async throws {
        TestAccessibility.setEnhancedUI(true)
        defer { TestAccessibility.setEnhancedUI(false) }

        // 1. Audio switcher visibility, selection updates, and narrow/large-text layout in hosted transport bar.
        let spyPlayer = PlayerPort(onReport: { _ in })
        let spyBridge = ToolVideoBridge(player: spyPlayer)
        let spy = SpyMpvBackend()
        let spyController = ToolVideoWindowController(
            bridge: spyBridge,
            settings: settings,
            geometryStore: geometryStore,
            makeBackend: { _ in spy },
            shutdownBackend: { _ in }
        )
        controllers.append(spyController)

        let choices = [
            ToolVideoAudioChoice(aid: 1, label: "Track 1 · Eng"),
            ToolVideoAudioChoice(aid: 2, label: "Track 2 · Jpn"),
        ]

        // Zero choices keeps the Audio switcher hidden.
        spyController.openPreview(
            ToolVideoRequest(
                file: "/tmp/a.mkv",
                atMs: 0,
                exactFrame: true,
                sid: 1,
                aid: nil,
                play: false,
                forcePause: true,
                title: "a.mkv",
                audioChoices: []
            )
        )
        let spyWindow = try XCTUnwrap(spyController.window)
        let contentView = try XCTUnwrap(spyWindow.contentView)
        spyWindow.layoutIfNeeded()
        try await waitUntil("transport bar hides audio switcher when there are no choices") {
            Self.isAudioSwitcherHidden(in: contentView)
        }

        // Two choices shows the Audio switcher and keeps it synced with currentAid.
        spyController.openPreview(
            ToolVideoRequest(
                file: "/tmp/a.mkv",
                atMs: 500,
                exactFrame: true,
                sid: nil,
                aid: 1,
                play: true,
                forcePause: false,
                title: "a.mkv",
                audioChoices: choices
            )
        )
        try await waitUntil("audio switcher renders for > 1 choices") {
            Self.selectedAudioTrack(in: contentView) == "Track 1 · Eng"
        }

        // Wait for the new selection after resizing so the layout check reads the redrawn picker.
        settings.windowTextSize = 24.0
        spyWindow.setContentSize(CGSize(width: 480, height: 320))
        spyBridge.selectAudioTrack(2)
        XCTAssertEqual(spyBridge.currentAid, 2)
        XCTAssertTrue(spy.requests.contains { $0.kind == .setProperty("aid", .int(2)) })
        try await waitUntil("audio switcher updates to Track 2 · Jpn") {
            Self.selectedAudioTrack(in: contentView) == "Track 2 · Jpn"
        }

        // Large text size at minimum 480x320 wraps cleanly without clipping horizontally.
        spyWindow.layoutIfNeeded()
        try await waitUntil("wrapped transport bar fits within 480pt min width") {
            guard abs(contentView.bounds.width - 480) <= 0.5,
                  let picker = Self.audioPicker(in: contentView),
                  let screenFrame = (picker as AnyObject).accessibilityFrame?()
            else {
                return false
            }
            let frame = contentView.convert(spyWindow.convertFromScreen(screenFrame), from: nil)
            return frame.width > 0
                && frame.minX >= contentView.bounds.minX - 0.5
                && frame.maxX <= contentView.bounds.maxX + 0.5
        }

        spyBridge.closePreview()
        try await waitUntil("audio switcher hides after closePreview") {
            Self.isAudioSwitcherHidden(in: contentView)
        }
        spyController.shutdown()
        spyWindow.close()

        // 2. Live LibMpvBackend(ao=null, vo=null) lifecycle + endWindows teardown.
        settings.windowTextSize = nil
        let livePlayer = PlayerPort(
            settle: .seconds(2),
            answer: .seconds(2),
            ready: .seconds(5),
            onReport: { _ in }
        )
        let liveBridge = ToolVideoBridge(player: livePlayer)
        var liveBackend: LibMpvBackend?
        let liveController = ToolVideoWindowController(
            bridge: liveBridge,
            settings: settings,
            geometryStore: geometryStore,
            makeBackend: { videoView in
                let backend = LibMpvBackend(
                    videoView: videoView,
                    extraOptions: [("ao", "null"), ("vo", "null")],
                    logLevel: "warn"
                )
                liveBackend = backend
                return backend
            },
            shutdownBackend: { backend in
                (backend as? LibMpvBackend)?.shutdown()
            }
        )
        controllers.append(liveController)

        let timingMkv = Self.fixturePath("timing.mkv")
        liveController.openPreview(
            ToolVideoRequest(
                file: timingMkv,
                atMs: 500,
                exactFrame: true,
                sid: 2,
                aid: nil,
                play: false,
                forcePause: true,
                title: "timing.mkv · Track 2 (Dialogue a frame late)",
                audioChoices: []
            )
        )
        XCTAssertTrue(
            liveBackend?.isReady ?? false,
            "LibMpvBackend(vo=null) failed to initialize: \(liveBackend?.initError ?? "unknown")"
        )
        try await waitUntil("live vo=null preview opens timing.mkv", timeout: .seconds(10)) {
            liveBridge.showing && liveBridge.hasFile
        }
        XCTAssertTrue(liveBridge.paused)
        XCTAssertEqual(liveBridge.errorText, "")

        liveBridge.togglePlayPause()
        try await waitUntil("live vo=null preview unpauses", timeout: .seconds(5)) {
            !liveBridge.paused
        }

        liveBridge.closePreview()
        try await waitUntil("live vo=null closePreview clears showing", timeout: .seconds(5)) {
            !liveBridge.hasFile && !liveBridge.showing && !liveBridge.player.isShowingVideo
        }

        // Reopen so releasePlayer() + endWindows tears down an active file cleanly within grace.
        liveController.openPreview(
            ToolVideoRequest(
                file: timingMkv,
                atMs: 1_000,
                exactFrame: true,
                sid: 2,
                aid: nil,
                play: false,
                forcePause: true,
                title: "timing.mkv · Track 2 (Dialogue a frame late)",
                audioChoices: []
            )
        )
        try await waitUntil("live vo=null reopens timing.mkv", timeout: .seconds(10)) {
            liveBridge.showing && liveBridge.hasFile
        }

        liveController.releasePlayer()
        let endExpectation = expectation(description: "endWindows exits normally within grace")
        var didKeepSettings = false
        var didHideWindows = false
        var normalStatus: Int32?
        endWindows(
            players: [liveController.bridge.player],
            grace: .seconds(2),
            total: .seconds(4),
            status: 0,
            keepSettings: { didKeepSettings = true },
            hideWindows: { didHideWindows = true },
            exitNormal: { status in
                normalStatus = status
                endExpectation.fulfill()
            },
            exitHard: { status in
                XCTFail("Unexpected exitHard(\(status))")
                endExpectation.fulfill()
            }
        )
        await fulfillment(of: [endExpectation], timeout: 5.0)
        XCTAssertEqual(normalStatus, 0)
        XCTAssertFalse(didKeepSettings)
        XCTAssertFalse(didHideWindows)

        liveController.shutdown()
    }

    func testDualTargetVideoMenuValidationAndDispatch() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 1)
        let cleanFile = "\(seeded.cleanDir)/typos.mkv"
        let mediaFile = "\(seeded.mediaDir)/typos.mkv"

        let reviewPlayer = PlayerPort(onReport: { _ in })
        var reviewExitStatus: Int32?
        let bridge = SessionBridge(
            selector: [seeded.cleanDir, seeded.mediaDir],
            player: reviewPlayer,
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { reviewExitStatus = $0 }
        )

        let mainWindow = makeWindow(frame: NSRect(x: 100, y: 120, width: 1000, height: 700))
        let toolPlayer = PlayerPort(onReport: { _ in })
        let toolBridge = ToolVideoBridge(player: toolPlayer)
        let spyBackend = SpyMpvBackend()
        let toolController = ToolVideoWindowController(
            bridge: toolBridge,
            settings: settings,
            geometryStore: geometryStore,
            makeBackend: { _ in spyBackend },
            shutdownBackend: { _ in }
        )
        controllers.append(toolController)

        var isToolWindowKey = false
        var isToolVideoKey = false
        var hasOpenSheet = false
        var recordedBridgeActions: [String] = []
        var toolVideoActions: [String] = []

        let menuBar = AppMenuBar(
            bridge: bridge,
            settings: settings,
            hooks: AppMenuBar.Hooks(
                mainWindow: { mainWindow },
                hasOpenSheet: { hasOpenSheet },
                isToolWindowKey: { isToolWindowKey },
                isToolVideoKey: { isToolVideoKey },
                toolVideoHasFile: { toolBridge.hasFile },
                toolVideoPlayPause: {
                    toolVideoActions.append("playPause")
                    toolBridge.togglePlayPause()
                },
                toolVideoSeek: { seconds in
                    toolVideoActions.append("seek(\(seconds))")
                    toolBridge.seek(by: seconds)
                },
                toolVideoStepFrame: { delta in
                    toolVideoActions.append("step(\(delta))")
                    toolBridge.stepFrame(delta)
                },
                toolVideoClose: {
                    toolVideoActions.append("close")
                    toolController.performCloseWindow()
                }
            )
        )

        let videoMenu = try XCTUnwrap(menuBar.mainMenu.item(withTitle: "Video")?.submenu)
        let findingMenu = try XCTUnwrap(menuBar.mainMenu.item(withTitle: "Finding")?.submenu)
        let videoItemTitles = [
            "Play/Pause",
            "Back 5 s",
            "Forward 5 s",
            "Back 1 s",
            "Forward 1 s",
            "Previous Frame",
            "Next Frame",
            "Close Video",
        ]
        let reviewFindingTitles = [
            "Accept",
            "Reject",
            "Edit Wording…",
            "Back to Undecided",
            "Show in Video",
            "Next Episode",
            "Previous Episode",
        ]

        func assertVideoItems(
            enabled expectedEnabled: Set<String>,
            file: StaticString = #filePath,
            line: UInt = #line
        ) throws {
            videoMenu.update()
            for title in videoItemTitles {
                let item = try XCTUnwrap(videoMenu.item(withTitle: title), file: file, line: line)
                let expected = expectedEnabled.contains(title)
                XCTAssertEqual(
                    menuBar.validateMenuItem(item),
                    expected,
                    "validateMenuItem mismatch for \(title)",
                    file: file,
                    line: line
                )
                XCTAssertEqual(
                    item.isEnabled,
                    expected,
                    "isEnabled mismatch for \(title)",
                    file: file,
                    line: line
                )
            }
        }

        func assertAllFindingItemsDisabled(
            file: StaticString = #filePath,
            line: UInt = #line
        ) {
            findingMenu.update()
            for item in findingMenu.items where !item.isSeparatorItem {
                XCTAssertFalse(
                    menuBar.validateMenuItem(item),
                    "Finding item '\(item.title)' should be disabled",
                    file: file,
                    line: line
                )
                XCTAssertFalse(
                    item.isEnabled,
                    "Finding item '\(item.title)' should be disabled",
                    file: file,
                    line: line
                )
            }
        }

        func triggerVideoItem(
            _ title: String,
            file: StaticString = #filePath,
            line: UInt = #line
        ) throws {
            let item = try XCTUnwrap(videoMenu.item(withTitle: title), file: file, line: line)
            let index = videoMenu.index(of: item)
            XCTAssertGreaterThanOrEqual(index, 0, file: file, line: line)
            videoMenu.update()
            XCTAssertTrue(item.isEnabled, "Expected '\(title)' to be enabled before trigger", file: file, line: line)
            videoMenu.performActionForItem(at: index)
        }

        // Before Review loads (!hasReview, !canPlayPause), all 8 Video items are disabled.
        try assertVideoItems(enabled: [])

        bridge.start()
        try await waitUntil("seeded review loaded for menu test") {
            bridge.hasReview && bridge.canPlayPause && bridge.canDecide && bridge.canEdit && !bridge.showingEpisode
        }

        // 1. Review is key (isToolWindowKey = false, isToolVideoKey = false):
        //    Video items validate against SessionBridge and dispatch to bridge (not tool hooks).
        try assertVideoItems(enabled: Set(videoItemTitles))
        findingMenu.update()
        for title in reviewFindingTitles {
            let item = try XCTUnwrap(findingMenu.item(withTitle: title))
            XCTAssertTrue(menuBar.validateMenuItem(item), "Expected Finding item '\(title)' enabled")
            XCTAssertTrue(item.isEnabled, "Expected Finding item '\(title)' enabled")
        }

        // Exercise quiet-episode validation before installing the swallowing interceptor so
        // `SessionBridge.asked` stays in sync with `summary.answered` during episode switches.
        bridge.selectEpisode(path: cleanFile)
        try await waitUntil("quiet episode disables canPlayPause") {
            bridge.showingEpisode && !bridge.canPlayPause
        }
        try assertVideoItems(enabled: Set(videoItemTitles.dropFirst()))

        bridge.selectEpisode(path: mediaFile)
        try await waitUntil("returned from quiet episode") {
            !bridge.showingEpisode && bridge.canPlayPause && bridge.canDecide
        }

        bridge.actionInterceptor = { action in
            recordedBridgeActions.append(formatAction(action))
            return false
        }
        for title in videoItemTitles {
            try triggerVideoItem(title)
        }
        XCTAssertEqual(
            recordedBridgeActions,
            [
                "PlayPause Play",
                "Playback Seek -5",
                "Playback Seek 5",
                "Playback Seek -1",
                "Playback Seek 1",
                "Playback PreviousFrame",
                "Playback NextFrame",
                "ClosePlayer",
            ]
        )
        XCTAssertTrue(toolVideoActions.isEmpty)
        XCTAssertTrue(spyBackend.commands.isEmpty)
        recordedBridgeActions.removeAll()

        // 2. Tools Video Preview is key with hasFile = true (isToolWindowKey = true, isToolVideoKey = true):
        //    All 8 Video items enable and route to toolVideo* hooks/controller; Finding items remain disabled.
        toolController.openPreview(
            ToolVideoRequest(
                file: "/tmp/ep01.mkv",
                atMs: 1_500,
                exactFrame: true,
                sid: 2,
                aid: nil,
                play: false,
                forcePause: true,
                title: "ep01.mkv · Track 2",
                audioChoices: []
            ),
            relativeTo: mainWindow
        )
        XCTAssertTrue(toolBridge.hasFile)
        XCTAssertTrue(toolController.isVisible)

        isToolWindowKey = true
        isToolVideoKey = true
        try assertVideoItems(enabled: Set(videoItemTitles))
        assertAllFindingItemsDisabled()

        let baselineSpyCommands = spyBackend.commands.count
        for title in videoItemTitles {
            try triggerVideoItem(title)
        }
        XCTAssertTrue(recordedBridgeActions.isEmpty)
        XCTAssertEqual(
            toolVideoActions,
            ["playPause", "seek(-5)", "seek(5)", "seek(-1)", "seek(1)", "step(-1)", "step(1)", "close"]
        )
        XCTAssertEqual(
            Array(spyBackend.commands.dropFirst(baselineSpyCommands)),
            [
                ["cycle", "pause"],
                ["seek", "-5", "relative+exact"],
                ["seek", "5", "relative+exact"],
                ["seek", "-1", "relative+exact"],
                ["seek", "1", "relative+exact"],
                ["frame-back-step"],
                ["frame-step"],
                ["stop"],
            ]
        )
        XCTAssertFalse(toolController.isVisible)
        XCTAssertFalse(toolBridge.hasFile)

        // 3. Tools Video Preview is key with hasFile = false (error state):
        //    7 playback items disable while Close Video stays enabled and invokes toolVideoClose.
        spyBackend.failNextLoad = true
        toolController.openPreview(
            ToolVideoRequest(
                file: "/missing.mkv",
                atMs: 0,
                exactFrame: true,
                sid: nil,
                aid: nil,
                play: false,
                forcePause: true,
                title: "missing.mkv",
                audioChoices: []
            ),
            relativeTo: mainWindow
        )
        XCTAssertFalse(toolBridge.hasFile)
        XCTAssertTrue(toolController.isVisible)
        XCTAssertEqual(toolBridge.errorText, "The video could not open /missing.mkv")

        toolVideoActions.removeAll()
        try assertVideoItems(enabled: ["Close Video"])
        assertAllFindingItemsDisabled()
        try triggerVideoItem("Close Video")
        XCTAssertEqual(toolVideoActions, ["close"])
        XCTAssertTrue(recordedBridgeActions.isEmpty)
        XCTAssertFalse(toolController.isVisible)

        // 4. Tool report window is key (isToolWindowKey = true, isToolVideoKey = false):
        //    All 8 Video items and all Finding items are disabled even while toolBridge.hasFile == true.
        toolController.openPreview(
            ToolVideoRequest(
                file: "/tmp/ep01.mkv",
                atMs: 2_000,
                exactFrame: true,
                sid: 2,
                aid: nil,
                play: false,
                forcePause: true,
                title: "ep01.mkv · Track 2",
                audioChoices: []
            ),
            relativeTo: mainWindow
        )
        XCTAssertTrue(toolBridge.hasFile)

        isToolWindowKey = true
        isToolVideoKey = false
        try assertVideoItems(enabled: [])
        assertAllFindingItemsDisabled()

        // When only isToolVideoKey is true (without isToolWindowKey), Video items target tool
        // preview, Review menus remain disabled, and Close remains enabled for a closable key window.
        isToolWindowKey = false
        isToolVideoKey = true
        try assertVideoItems(enabled: Set(videoItemTitles))
        assertAllFindingItemsDisabled()
        let fileMenu = try XCTUnwrap(menuBar.mainMenu.item(withTitle: "File")?.submenu)
        let openReviewItem = try XCTUnwrap(fileMenu.item(withTitle: "Open Review…"))
        XCTAssertFalse(menuBar.validateMenuItem(openReviewItem))
        if NSApp.keyWindow?.styleMask.contains(.closable) == true {
            let closeItem = try XCTUnwrap(fileMenu.item(withTitle: "Close"))
            XCTAssertTrue(menuBar.validateMenuItem(closeItem))
        }

        // 5. hasOpenSheet = true disables all 8 Video items even when Tools Video Preview or Review is key.
        isToolWindowKey = true
        isToolVideoKey = true
        hasOpenSheet = true
        try assertVideoItems(enabled: [])
        assertAllFindingItemsDisabled()

        isToolWindowKey = false
        isToolVideoKey = false
        try assertVideoItems(enabled: [])
        assertAllFindingItemsDisabled()

        // Clearing sheet and returning focus to Review re-enables Video items against SessionBridge.
        hasOpenSheet = false
        try assertVideoItems(enabled: Set(videoItemTitles))

        bridge.actionInterceptor = nil
        bridge.quit()
        try await waitUntil("menu test bridge quit") { reviewExitStatus != nil }
        XCTAssertEqual(reviewExitStatus, 0)
    }

    // MARK: - Helpers

    private func makeWindow(frame: NSRect) -> NSWindow {
        let window = NSWindow(
            contentRect: frame,
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.isReleasedWhenClosed = false
        extraWindows.append(window)
        return window
    }

    private static func fixturePath(_ name: String) -> String {
        repoRoot.appendingPathComponent("core/tests/fixtures/\(name)").path
    }

    private static func audioPicker(in root: NSView) -> NSObject? {
        TestAccessibility.elements(in: root) { element in
            let label = TestAccessibility.text("accessibilityLabel", of: element)
            return TestAccessibility.text("accessibilityRole", of: element) == NSAccessibility.Role.popUpButton.rawValue
                && (label == "Audio track" || label == "Audio track, Audio track")
        }.first
    }

    private static func selectedAudioTrack(in root: NSView) -> String? {
        guard let picker = audioPicker(in: root) else {
            return nil
        }
        return (picker as? NSPopUpButton)?.titleOfSelectedItem
            ?? TestAccessibility.text("accessibilityValue", of: picker)
    }

    private static func isAudioSwitcherHidden(in root: NSView) -> Bool {
        // The transport stays accessible after closePreview; an empty tree cannot prove absence.
        let transportButtons = TestAccessibility.elements(in: root) { element in
            TestAccessibility.text("accessibilityRole", of: element) == NSAccessibility.Role.button.rawValue
                && TestAccessibility.text("accessibilityLabel", of: element) == "Play/Pause"
        }
        return !transportButtons.isEmpty && audioPicker(in: root) == nil
    }

    private static func makeKeyEvent(
        _ characters: String,
        ignoring: String? = nil,
        type: NSEvent.EventType = .keyDown,
        modifiers: NSEvent.ModifierFlags = [],
        keyCode: UInt16
    ) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: type,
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
