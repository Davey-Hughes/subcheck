import AppKit
import SwiftUI
import XCTest
@testable import SubcheckCore

@MainActor
final class DetailsPanelTests: IsolatedBridgeTestCase {
    private var createdWindows: [NSWindow] = []

    override func setUp() async throws {
        try await super.setUp()
        _ = NSApplication.shared
    }

    override func tearDown() async throws {
        for window in createdWindows {
            window.orderOut(nil)
            window.close()
        }
        createdWindows.removeAll()
        try await super.tearDown()
    }

    func testDecisionClickDebounceSwallowsRapidDoubleClickAndAllowsAfterInterval() {
        var currentTime: TimeInterval = 100.0
        let debounce = DecisionClickDebounce(
            now: { currentTime },
            interval: { 0.5 }
        )

        // First click accepted on trailing slot (e.g. edit Accept -> Accept swap).
        XCTAssertTrue(debounce.shouldAccept(slot: .trailing, clickCount: 1))
        // Rapid second click within double-click interval is swallowed even if clickCount == 1.
        currentTime = 100.2
        XCTAssertFalse(debounce.shouldAccept(slot: .trailing, clickCount: 1))
        // AppKit double-click event clickCount > 1 is always swallowed even later.
        currentTime = 101.0
        XCTAssertFalse(debounce.shouldAccept(slot: .trailing, clickCount: 2))
        // Clicking a different slot (e.g. Undo or Reject/Cancel) is accepted immediately.
        currentTime = 101.05
        XCTAssertTrue(debounce.shouldAccept(slot: .undo, clickCount: 1))
        XCTAssertTrue(debounce.shouldAccept(slot: .leading, clickCount: 1))
        // Rapid second click on leading slot (Cancel -> Reject) is swallowed.
        currentTime = 101.3
        XCTAssertFalse(debounce.shouldAccept(slot: .leading, clickCount: 1))
        // Once past interval, single click is accepted again.
        currentTime = 101.6
        XCTAssertTrue(debounce.shouldAccept(slot: .leading, clickCount: 1))
    }

    func testTextHitTesterMapsClickPointsAndPreservesSurrogateBoundaries() {
        let line = "𝄞 You're going there and back again soon"
        let segments = [
            TextSegment(text: "𝄞 ", highlighted: false),
            TextSegment(text: "You're", highlighted: true),
            TextSegment(text: " going there and back again soon", highlighted: false),
        ]

        let atStart = TextHitTester.characterIndex(
            at: CGPoint(x: -10, y: 8),
            lineWidth: 160,
            segments: segments,
            plainFallback: line,
            isRemoved: false,
            pointSize: 15
        )
        XCTAssertEqual(atStart, 0)

        let atEnd = TextHitTester.characterIndex(
            at: CGPoint(x: 500, y: 500),
            lineWidth: 160,
            segments: segments,
            plainFallback: line,
            isRemoved: false,
            pointSize: 15
        )
        XCTAssertEqual(atEnd, (line as NSString).length)

        // Clicking above the text clamps to the first line; clicking inside a surrogate pair never splits it.
        let nearMusicalClef = TextHitTester.characterIndex(
            at: CGPoint(x: 4, y: -20),
            lineWidth: 160,
            segments: segments,
            plainFallback: line,
            isRemoved: false,
            pointSize: 15
        )
        XCTAssertTrue(nearMusicalClef == 0 || nearMusicalClef >= 2, "Must not split UTF-16 surrogate pair: \(nearMusicalClef)")

        let middle = TextHitTester.characterIndex(
            at: CGPoint(x: 40, y: 8),
            lineWidth: 400,
            segments: segments,
            plainFallback: line,
            isRemoved: false,
            pointSize: 15
        )
        XCTAssertGreaterThan(middle, 0)
        XCTAssertLessThan(middle, (line as NSString).length)
    }

    func testControlBarMetricsWrappingAndDetailsPanelOneByOneVideoCap() {
        let bar = ControlBarMetrics.measure(windowTextSize: nil, isPoppedOut: false, embedded: true)
        XCTAssertGreaterThan(bar.oneLineWidth, bar.leastWidth)
        let oneLineHeight = bar.height(atWidth: bar.oneLineWidth + 20)
        let wrappedTwoHeight = bar.height(atWidth: bar.oneLineWidth - 10)
        let wrappedThreeHeight = bar.height(atWidth: bar.leastWidth)
        XCTAssertGreaterThan(wrappedTwoHeight, oneLineHeight)
        XCTAssertGreaterThanOrEqual(wrappedThreeHeight, wrappedTwoHeight)

        let metricsDefault = DetailsPanelMetrics.measure(windowTextSize: nil)
        XCTAssertGreaterThanOrEqual(metricsDefault.leastWidth, 340)

        let metricsLarge = DetailsPanelMetrics.measure(windowTextSize: 24.0)
        XCTAssertGreaterThan(metricsLarge.leastWidth, metricsDefault.leastWidth)
        XCTAssertGreaterThan(metricsLarge.oneLineDecisionRowWidth, metricsDefault.oneLineDecisionRowWidth)

        // In One by One on a wide but short window, videoPlaceHeight caps below 16:9 to keep room under video,
        // and never drops below videoLeastHeight on an even shorter window.
        let widePanel: CGFloat = 900
        let whole16x9 = widePanel * 9.0 / 16.0
        let videoLeast = metricsDefault.leastWidth * 9.0 / 16.0
        let cappedHeight = metricsDefault.videoPlaceHeight(
            panelWidth: widePanel,
            panelHeight: 650,
            isOneByOne: true,
            isVideoOut: false,
            detailTextSize: nil
        )
        XCTAssertLessThan(cappedHeight, whole16x9)
        XCTAssertGreaterThan(cappedHeight, videoLeast)

        let flooredHeight = metricsDefault.videoPlaceHeight(
            panelWidth: widePanel,
            panelHeight: 280,
            isOneByOne: true,
            isVideoOut: false,
            detailTextSize: nil
        )
        XCTAssertEqual(flooredHeight, videoLeast, accuracy: 0.5)

        // In List mode, video always uses full 16:9 height regardless of panelHeight.
        let listHeight = metricsDefault.videoPlaceHeight(
            panelWidth: widePanel,
            panelHeight: 350,
            isOneByOne: false,
            isVideoOut: false,
            detailTextSize: nil
        )
        XCTAssertEqual(listHeight, whole16x9, accuracy: 0.5)
    }

    func testWordingNSTextFieldCaretPlacementKeyRouterSuppressionAndCommands() async throws {
        let window = NSWindow(
            contentRect: NSRect(x: 100, y: 100, width: 420, height: 120),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        window.isReleasedWhenClosed = false
        createdWindows.append(window)

        let host = NSView(frame: NSRect(x: 0, y: 0, width: 420, height: 120))
        window.contentView = host

        let field = WordingNSTextField(frame: NSRect(x: 16, y: 40, width: 380, height: 28))
        field.stringValue = "You're going there."
        field.pendingCaretUTF16Offset = 6
        host.addSubview(field)
        window.makeKeyAndOrderFront(nil)

        XCTAssertTrue(window.makeFirstResponder(field))
        field.applyPendingCaretIfNeeded()

        let editor = try XCTUnwrap(field.currentEditor())
        XCTAssertEqual(editor.selectedRange, NSRange(location: 6, length: 0))

        // Focusing again via makeFirstResponder alone (without explicit applyPendingCaretIfNeeded)
        // also lands on the requested offset after the runloop tick.
        XCTAssertTrue(window.makeFirstResponder(nil))
        field.pendingCaretUTF16Offset = 12
        XCTAssertTrue(window.makeFirstResponder(field))
        try await waitUntil("caret placed at offset 12 without explicit helper call") {
            field.currentEditor()?.selectedRange == NSRange(location: 12, length: 0)
        }

        // While field editor is first responder, KeyRouter suppresses single-letter review shortcuts.
        let keyA = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: [],
                timestamp: 0,
                windowNumber: window.windowNumber,
                context: nil,
                characters: "a",
                charactersIgnoringModifiers: "a",
                isARepeat: false,
                keyCode: 0
            )
        )
        let responder = window.firstResponder
        let responderIsText = (responder is NSText) || (responder is NSTextField)
        XCTAssertTrue(responderIsText)
        XCTAssertNil(
            KeyRouter.shouldRouteKey(
                event: keyA,
                isEditingText: responderIsText,
                hasOpenSheet: false,
                isMenuOpen: false,
                isMainOrPopOutKey: true
            )
        )

        // Resigning first responder restores KeyRouter single-letter shortcuts.
        XCTAssertTrue(window.makeFirstResponder(nil))
        let afterResponder = window.firstResponder
        let afterIsText = (afterResponder is NSText) || (afterResponder is NSTextField)
        XCTAssertFalse(afterIsText)
        XCTAssertEqual(
            KeyRouter.shouldRouteKey(
                event: keyA,
                isEditingText: afterIsText,
                hasOpenSheet: false,
                isMenuOpen: false,
                isMainOrPopOutKey: true
            ),
            .accept
        )
    }

    func testDetailsPanelAndPopOutControlBarWithLiveBridgeEditingFlow() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 1)
        let player = PlayerPort(onReport: { _ in })
        var exitStatus: Int32?
        let bridge = SessionBridge(
            selector: [seeded.mediaDir],
            player: player,
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { exitStatus = $0 }
        )

        let metalVideoView = MetalVideoView(frame: .zero)
        let windowState = MainWindowState()
        let geometryStore = WindowGeometryStore(defaults: UserDefaults(suiteName: defaultsSuiteName)!)

        let popOutControlBar = PopOutControlBarView.makeHostingView(
            bridge: bridge,
            settings: settings,
            state: windowState,
            onPopIn: {}
        )
        let popOutOverlay = PopOutVideoOverlayView.makeHostingView(
            bridge: bridge,
            settings: settings
        )
        XCTAssertEqual(popOutControlBar.contentCompressionResistancePriority(for: .horizontal), .defaultLow)
        XCTAssertEqual(popOutControlBar.contentHuggingPriority(for: .horizontal), .defaultLow)
        XCTAssertEqual(popOutOverlay.contentCompressionResistancePriority(for: .horizontal), .defaultLow)
        XCTAssertEqual(popOutOverlay.contentHuggingPriority(for: .horizontal), .defaultLow)
        XCTAssertNil(popOutOverlay.hitTest(.zero))
        let popOutController = PopOutVideoWindowController(
            videoView: metalVideoView,
            geometryStore: geometryStore,
            isEditing: { [weak bridge] in bridge?.editing ?? false },
            controlBarView: popOutControlBar,
            overlayView: popOutOverlay
        )
        defer {
            popOutController.hideWindow()
        }

        let detailsView = DetailsPanelView(
            bridge: bridge,
            settings: settings,
            metalVideoView: metalVideoView,
            state: windowState,
            onPopOut: {},
            onOpenEditWording: { bridge.edit() }
        )

        let mainWindow = NSWindow(
            contentRect: NSRect(x: 100, y: 100, width: 520, height: 760),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        mainWindow.isReleasedWhenClosed = false
        mainWindow.contentViewController = NSHostingController(rootView: detailsView)
        createdWindows.append(mainWindow)
        mainWindow.makeKeyAndOrderFront(nil)

        bridge.start()
        try await waitUntil("finding loaded") { bridge.detail.shown && bridge.canEdit }

        // Open edit and verify PopOutVideoWindowController's isEditing tracks bridge.editing
        // and the hosted WordingNSTextField field editor becomes first responder.
        bridge.edit()
        try await waitUntil("editing started") { bridge.editing }
        XCTAssertFalse(popOutController.window?.canBecomeKey ?? true)
        try await waitUntil("inline wording field editor becomes first responder") {
            let responder = mainWindow.firstResponder
            return (responder is NSText) || (responder is NSTextField)
        }

        // Tab and Shift+Tab inside the hosted inline wording editor must be swallowed
        // and keep the field editor as first responder.
        let tabEvent = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: [],
                timestamp: 0,
                windowNumber: mainWindow.windowNumber,
                context: nil,
                characters: "\t",
                charactersIgnoringModifiers: "\t",
                isARepeat: false,
                keyCode: 48
            )
        )
        let shiftTabEvent = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: [.shift],
                timestamp: 0,
                windowNumber: mainWindow.windowNumber,
                context: nil,
                characters: "\t",
                charactersIgnoringModifiers: "\t",
                isARepeat: false,
                keyCode: 48
            )
        )
        mainWindow.sendEvent(tabEvent)
        mainWindow.sendEvent(shiftTabEvent)
        XCTAssertTrue((mainWindow.firstResponder is NSText) || (mainWindow.firstResponder is NSTextField))
        XCTAssertTrue(bridge.editing)

        // Empty wording is refused and keeps editing open with field editor still active.
        bridge.reword("")
        try await waitUntil("empty wording refused") { bridge.statusLine == "The wording cannot be empty" }
        XCTAssertTrue(bridge.editing)
        XCTAssertTrue((mainWindow.firstResponder is NSText) || (mainWindow.firstResponder is NSTextField))

        // Cancelling ends edit, resigns first responder, and allows pop-out window key status again.
        bridge.cancelEdit()
        try await waitUntil("edit cancelled") { !bridge.editing }
        XCTAssertTrue(popOutController.window?.canBecomeKey ?? false)
        try await waitUntil("first responder resigned after cancel") {
            let responder = mainWindow.firstResponder
            return !((responder is NSText) || (responder is NSTextField))
        }

        // Opening edit again and saving a valid wording accepts and resigns first responder cleanly.
        bridge.edit()
        try await waitUntil("second edit started") { bridge.editing }
        try await waitUntil("second inline editor focused") {
            let responder = mainWindow.firstResponder
            return (responder is NSText) || (responder is NSTextField)
        }
        bridge.reword("Custom fix wording.")
        try await waitUntil("reword saved and accepted") { !bridge.editing && bridge.findings.rows[0].stateWord == "Accepted" }
        try await waitUntil("first responder resigned after save") {
            let responder = mainWindow.firstResponder
            return !((responder is NSText) || (responder is NSTextField))
        }
        bridge.undo()
        try await waitUntil("undo restored row") { bridge.findings.rows[0].stateWord == "To review" }

        // Pop-out control bar hosting allows narrowing below oneLineWidth and wraps onto multiple lines.
        let barMetrics = ControlBarMetrics.measure(windowTextSize: nil, isPoppedOut: true, embedded: false)
        let minWidth = max(barMetrics.leastWidth, 320)
        XCTAssertLessThan(minWidth, barMetrics.oneLineWidth)
        popOutController.updateMinimumSize(
            minWidth: minWidth,
            minBarHeight: barMetrics.height(atWidth: minWidth)
        )
        let minSize = popOutController.window?.contentMinSize ?? .zero
        XCTAssertGreaterThanOrEqual(minSize.width, 320)
        XCTAssertGreaterThan(minSize.height, minWidth * 9.0 / 16.0)

        popOutController.popOut(from: mainWindow)
        let popOutWindow = try XCTUnwrap(popOutController.window)
        let wideWidth = ceil(barMetrics.oneLineWidth + 80)
        popOutWindow.setContentSize(CGSize(width: wideWidth, height: 420))
        popOutWindow.layoutIfNeeded()
        try await waitUntil("pop-out bar renders unwrapped at wide width") {
            popOutControlBar.frame.width >= wideWidth - 1 && popOutControlBar.frame.height > 10
        }
        let oneLineBarHeight = popOutControlBar.frame.height

        popOutWindow.setContentSize(CGSize(width: minWidth, height: 420))
        popOutWindow.layoutIfNeeded()
        try await waitUntil("pop-out window narrows to minWidth and wraps bar onto multiple lines") {
            let contentWidth = popOutWindow.contentView?.frame.width ?? 0
            return abs(contentWidth - minWidth) <= 1.0 && popOutControlBar.frame.height > oneLineBarHeight + 8
        }
        XCTAssertEqual(popOutOverlay.frame.size.width, metalVideoView.frame.size.width, accuracy: 1.0)
        XCTAssertEqual(popOutOverlay.frame.size.height, metalVideoView.frame.size.height, accuracy: 1.0)
        let videoCenterInContent = popOutWindow.contentView!.convert(
            CGPoint(x: metalVideoView.bounds.midX, y: metalVideoView.bounds.midY),
            from: metalVideoView
        )
        let hitView = popOutWindow.contentView?.hitTest(videoCenterInContent)
        XCTAssertNotNil(hitView)
        XCTAssertFalse(hitView === popOutOverlay || (hitView?.isDescendant(of: popOutOverlay) ?? false))

        bridge.quit()
        try await waitUntil("quit finished") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)
    }

    func testRewordClickPassThroughAndUnlatchedDetailsMinWidth() throws {
        func makeMouseEvent(_ type: NSEvent.EventType, modifiers: NSEvent.ModifierFlags = []) throws -> NSEvent {
            try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: type,
                    location: .zero,
                    modifierFlags: modifiers,
                    timestamp: 0,
                    windowNumber: 0,
                    context: nil,
                    eventNumber: 0,
                    clickCount: 1,
                    pressure: 1
                )
            )
        }

        let leftClick = try makeMouseEvent(.leftMouseDown)
        let ctrlLeftClick = try makeMouseEvent(.leftMouseDown, modifiers: [.control])
        let shiftLeftClick = try makeMouseEvent(.leftMouseDown, modifiers: [.shift])
        let rightClick = try makeMouseEvent(.rightMouseDown)
        XCTAssertFalse(RewordClickNSView.shouldPassThrough(event: nil))
        XCTAssertFalse(RewordClickNSView.shouldPassThrough(event: leftClick))
        XCTAssertFalse(RewordClickNSView.shouldPassThrough(event: shiftLeftClick))
        XCTAssertTrue(RewordClickNSView.shouldPassThrough(event: ctrlLeftClick))
        XCTAssertTrue(RewordClickNSView.shouldPassThrough(event: rightClick))

        let largeMin = MainWindowView<EmptyView>.effectiveDetailsMinWidth(windowTextSize: 24.0)
        let defaultMin = MainWindowView<EmptyView>.effectiveDetailsMinWidth(windowTextSize: nil)
        let systemMin = MainWindowView<EmptyView>.effectiveDetailsMinWidth(windowTextSize: Double(NSFont.systemFontSize))
        XCTAssertGreaterThan(largeMin, defaultMin)
        XCTAssertGreaterThanOrEqual(defaultMin, 340)
        XCTAssertEqual(systemMin, defaultMin, accuracy: 0.5)
    }

    func testFindingAcceptMenuSavesOpenEditRefusesEmptyWordingSuppressesKeyAAndDisablesOnQuietEpisode() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 2)
        let cleanFile = "\(seeded.cleanDir)/typos.mkv"
        let player = PlayerPort(onReport: { _ in })
        var exitStatus: Int32?
        let bridge = SessionBridge(
            selector: [seeded.cleanDir, seeded.mediaDir],
            player: player,
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { exitStatus = $0 }
        )

        var recordedActions: [String] = []
        bridge.actionInterceptor = { action in
            recordedActions.append(formatAction(action))
            return true
        }

        let metalVideoView = MetalVideoView(frame: .zero)
        let windowState = MainWindowState()
        let detailsView = DetailsPanelView(
            bridge: bridge,
            settings: settings,
            metalVideoView: metalVideoView,
            state: windowState,
            onPopOut: {},
            onOpenEditWording: {
                windowState.externalEditRequestCount += 1
                bridge.edit()
            }
        )

        let mainWindow = NSWindow(
            contentRect: NSRect(x: 100, y: 100, width: 520, height: 760),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        mainWindow.isReleasedWhenClosed = false
        mainWindow.contentViewController = NSHostingController(rootView: detailsView)
        createdWindows.append(mainWindow)
        mainWindow.makeKeyAndOrderFront(nil)

        let menuBar = AppMenuBar(
            bridge: bridge,
            settings: settings,
            hooks: AppMenuBar.Hooks(
                mainWindow: { mainWindow },
                openEditWording: {
                    windowState.externalEditRequestCount += 1
                    bridge.edit()
                },
                acceptEditWording: {
                    windowState.acceptEditRequestCount += 1
                }
            )
        )

        let findingMenu = try XCTUnwrap(menuBar.mainMenu.item(withTitle: "Finding")?.submenu)
        let acceptItem = try XCTUnwrap(findingMenu.item(withTitle: "Accept"))
        let rejectItem = try XCTUnwrap(findingMenu.item(withTitle: "Reject"))
        let editWordingItem = try XCTUnwrap(findingMenu.item(withTitle: "Edit Wording…"))
        let keepLineBreakItem = try XCTUnwrap(findingMenu.item(withTitle: "Keep the line break…"))
        let backToUndecidedItem = try XCTUnwrap(findingMenu.item(withTitle: "Back to Undecided"))

        func triggerMenuItem(_ item: NSMenuItem) {
            guard let action = item.action else {
                XCTFail("Menu item \(item.title) has no action")
                return
            }
            _ = (item.target as AnyObject?)?.perform(action, with: item)
        }

        bridge.start()
        try await waitUntil("findings loaded") { bridge.findings.rows.count == 2 && bridge.detail.shown && bridge.canEdit }

        XCTAssertTrue(menuBar.validateMenuItem(acceptItem))
        XCTAssertTrue(menuBar.validateMenuItem(rejectItem))
        XCTAssertTrue(menuBar.validateMenuItem(editWordingItem))
        XCTAssertTrue(menuBar.validateMenuItem(backToUndecidedItem))
        XCTAssertEqual(acceptItem.keyEquivalent, "")

        // 0. Outside an edit, Finding ▸ Accept sends plain Accept.
        let fromPlain = recordedActions.count
        triggerMenuItem(acceptItem)
        try await waitUntil("plain Finding ▸ Accept accepted row 0") {
            bridge.findings.rows[0].stateWord == "Accepted"
        }
        XCTAssertEqual(Array(recordedActions.dropFirst(fromPlain)), ["Accept"])
        bridge.undo()
        try await waitUntil("undo restored row 0 after plain accept") {
            bridge.selected == 0 && bridge.findings.rows[0].stateWord == "To review"
        }

        // 1. Triggering Finding ▸ Accept during an open edit saves the typed wording (not the plain
        // suggestion) and closes the edit.
        let fromEdit1 = recordedActions.count
        bridge.edit()
        try await waitUntil("edit 1 opened") { bridge.editing }
        try await waitUntil("edit 1 field focused") { mainWindow.firstResponder is NSTextView }

        XCTAssertTrue(menuBar.validateMenuItem(acceptItem))
        XCTAssertFalse(menuBar.validateMenuItem(rejectItem))
        XCTAssertFalse(menuBar.validateMenuItem(editWordingItem))
        XCTAssertFalse(menuBar.validateMenuItem(keepLineBreakItem))
        XCTAssertFalse(menuBar.validateMenuItem(backToUndecidedItem))
        XCTAssertEqual(acceptItem.keyEquivalent, "")

        let originalWording = bridge.editText
        let editor1 = try XCTUnwrap(mainWindow.firstResponder as? NSTextView)
        editor1.insertText("x", replacementRange: NSRange(location: (editor1.string as NSString).length, length: 0))
        XCTAssertEqual(editor1.string, originalWording + "x")

        triggerMenuItem(acceptItem)
        try await waitUntil("Finding ▸ Accept saved edited wording") {
            !bridge.editing
                && bridge.findings.rows[0].stateWord == "Accepted"
                && bridge.findings.rows[0].entry.wording == originalWording + "x"
        }
        XCTAssertEqual(Array(recordedActions.dropFirst(fromEdit1)), ["Edit", "Reword \(originalWording)x"])

        bridge.undo()
        try await waitUntil("undo restored row 0") {
            bridge.selected == 0
                && bridge.findings.rows[0].stateWord == "To review"
                && bridge.findings.rows[0].entry.wording == originalWording
        }

        // 2. Empty wording is refused on status, the edit stays open, and the field keeps focus
        // (and regains it if focus had moved off the field).
        bridge.edit()
        try await waitUntil("edit 2 opened") { bridge.editing }
        try await waitUntil("edit 2 field focused") { mainWindow.firstResponder is NSTextView }

        let editor2 = try XCTUnwrap(mainWindow.firstResponder as? NSTextView)
        editor2.selectAll(nil)
        editor2.deleteBackward(nil)
        XCTAssertEqual(editor2.string, "")

        let fromEmpty = recordedActions.count
        triggerMenuItem(acceptItem)
        try await waitUntil("empty wording refused") { bridge.statusLine == "The wording cannot be empty" }
        XCTAssertTrue(bridge.editing)
        XCTAssertTrue(mainWindow.firstResponder is NSTextView)

        XCTAssertTrue(mainWindow.makeFirstResponder(nil))
        XCTAssertFalse((mainWindow.firstResponder is NSText) || (mainWindow.firstResponder is NSTextField))
        triggerMenuItem(acceptItem)
        try await waitUntil("empty wording refusal restored field focus") {
            mainWindow.firstResponder is NSTextView
        }
        XCTAssertTrue(bridge.editing)
        XCTAssertEqual(Array(recordedActions.dropFirst(fromEmpty)), ["Reword ", "Reword "])

        bridge.cancelEdit()
        try await waitUntil("edit 2 cancelled") { !bridge.editing }

        // 3. Moving focus off the edit field and pressing A leaves the edit open with nothing
        // accepted (matching AppDelegate's KeyRouter suppression and empty NSMenuItem keyEquivalent).
        bridge.edit()
        try await waitUntil("edit 3 opened") { bridge.editing }
        try await waitUntil("edit 3 field focused") { mainWindow.firstResponder is NSTextView }
        XCTAssertEqual(acceptItem.keyEquivalent, "")

        XCTAssertTrue(mainWindow.makeFirstResponder(nil))
        XCTAssertFalse((mainWindow.firstResponder is NSText) || (mainWindow.firstResponder is NSTextField))
        let keyA = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: [],
                timestamp: 0,
                windowNumber: mainWindow.windowNumber,
                context: nil,
                characters: "a",
                charactersIgnoringModifiers: "a",
                isARepeat: false,
                keyCode: 0
            )
        )
        let isEditingText = bridge.editing && !bridge.showingEpisode
        XCTAssertTrue(isEditingText)
        XCTAssertNil(
            KeyRouter.shouldRouteKey(
                event: keyA,
                isEditingText: isEditingText,
                hasOpenSheet: false,
                isMenuOpen: false,
                isMainOrPopOutKey: true
            )
        )
        XCTAssertFalse(bridge.canDecide)
        XCTAssertTrue(bridge.editing)
        XCTAssertEqual(bridge.findings.rows[0].stateWord, "To review")

        // 4. Clicking a greyed episode while an edit is open disables Finding ▸ Accept.
        bridge.selectEpisode(path: cleanFile)
        try await waitUntil("quiet episode shown over open edit") { bridge.showingEpisode }
        XCTAssertTrue(bridge.editing)
        XCTAssertFalse(menuBar.validateMenuItem(acceptItem))

        bridge.select(index: 0)
        try await waitUntil("returned to finding from quiet episode") { !bridge.showingEpisode }
        XCTAssertTrue(menuBar.validateMenuItem(acceptItem))
        try await waitUntil("edit field regained focus on return") { mainWindow.firstResponder is NSTextView }

        bridge.cancelEdit()
        try await waitUntil("edit 3 cancelled") { !bridge.editing }
        XCTAssertTrue(menuBar.validateMenuItem(acceptItem))
        XCTAssertTrue(menuBar.validateMenuItem(rejectItem))
        XCTAssertTrue(menuBar.validateMenuItem(editWordingItem))
        XCTAssertTrue(menuBar.validateMenuItem(backToUndecidedItem))

        bridge.quit()
        try await waitUntil("quit finished") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)
    }

    // Scrolled down, the details stay there while they show the same finding: checked again, which
    // gives it another ID, and from its row to the member it is of. Another finding opens at its
    // top, and so does an episode's log in a finding's place, and the finding as it comes back.
    func testDetailsStayScrolledForTheSameFindingAndOpenAnotherAtItsTop() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 2)
        var exitStatus: Int32?
        let bridge = SessionBridge(
            selector: [seeded.cleanDir, seeded.mediaDir],
            player: PlayerPort(onReport: { _ in }),
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { exitStatus = $0 }
        )
        let window = showLowDetails(bridge: bridge)
        bridge.start()
        try await waitUntil("findings loaded") { bridge.findings.rows.count == 2 && bridge.canEdit }
        XCTAssertEqual(bridge.selected, 0)

        try await scrollDetailsDown(in: window)
        let unchecked = bridge.findings.key(at: 0)
        bridge.recheckPath("\(seeded.mediaDir)/typos - E01.mkv")
        try await waitUntil("recheck asked") { bridge.activeQuestion?.kind == .recheck }
        bridge.answerQuestion(true)
        try await waitUntil("recheck done", timeout: .seconds(15)) {
            bridge.activeQuestion == nil && !bridge.jobRunning && bridge.findings.key(at: 0) != unchecked
        }
        XCTAssertEqual(bridge.selected, 0)
        try await assertDetailsStayDown(in: window, "checked again")

        bridge.toggle()
        try await waitUntil("expanded") { bridge.findings.rows.count == 4 }
        bridge.move(by: 1)
        try await waitUntil("on the first member") { bridge.selected == 1 }
        try await assertDetailsStayDown(in: window, "from the row to its first member")

        bridge.move(by: 1)
        try await waitUntil("on the second member") { bridge.selected == 2 }
        try await waitUntil("another member's finding at its top") { self.detailsAtTop(in: window) }

        try await scrollDetailsDown(in: window)
        bridge.selectEpisode(path: "\(seeded.cleanDir)/typos.mkv")
        try await waitUntil("log alone") { bridge.showingEpisode }
        try await waitUntil("log at its top") { (self.detailsOffset(in: window) ?? .infinity) < Self.scrolledDown }
        bridge.select(index: 2)
        try await waitUntil("back from the log") { !bridge.showingEpisode }
        try await waitUntil("the finding at its top again") { self.detailsAtTop(in: window) }

        bridge.quit()
        try await waitUntil("quit finished") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)
    }

    // Where the fix was clicked is where the cursor goes, if the edit that opens is of the finding
    // clicked, whatever names it by then; in another finding's wording it goes to the end.
    func testAClicksCursorStaysWithTheFindingClicked() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 2)
        var exitStatus: Int32?
        let bridge = SessionBridge(
            selector: [seeded.mediaDir],
            player: PlayerPort(onReport: { _ in }),
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { exitStatus = $0 }
        )
        let window = showLowDetails(bridge: bridge)
        bridge.start()
        try await waitUntil("findings loaded") { bridge.findings.rows.count == 2 && bridge.canEdit }

        // Review answers nothing from here on: the events below stand in for its answers.
        var asked: [String] = []
        bridge.actionInterceptor = { action in
            asked.append(formatAction(action))
            return false
        }
        var row = bridge.findings.rows[0].entry
        let wording = row.wording
        var summary = makeTestSummary(
            hasReview: true,
            title: "media",
            selected: 0,
            pending: 4,
            ofPaths: true,
            viewPaths: [seeded.mediaDir],
            answered: bridge.asked,
            finding: 1_000_000
        )
        func answer() {
            bridge.apply(
                .changed(
                    rows: Splice(at: 0, removed: 1, inserted: [row]),
                    summary: summary,
                    detail: nil,
                    files: nil,
                    logs: nil,
                    folders: nil
                )
            )
        }
        func clickBeforeTheFixsFirstCharacter() async throws {
            try await waitUntil("fix can be clicked") {
                window.contentView.flatMap { self.firstSubview(RewordClickNSView.self, in: $0) }?.onLeftClick != nil
            }
            let fix = try XCTUnwrap(firstSubview(RewordClickNSView.self, in: try XCTUnwrap(window.contentView)))
            asked.removeAll()
            fix.onLeftClick?(.zero, 1)
            XCTAssertEqual(asked, ["Edit"])
        }
        func cursorOnceOpen(_ what: String) async throws -> NSRange {
            try await waitUntil(what) { (window.firstResponder as? NSTextView)?.string == wording }
            try await settle(window)
            return try XCTUnwrap(window.firstResponder as? NSTextView).selectedRange()
        }
        answer()
        try await settle(window)

        try await clickBeforeTheFixsFirstCharacter()
        row.key = .row([900, 901])
        summary.edit = Editing(entry: row.key, wording: wording)
        answer()
        let same = try await cursorOnceOpen("edit of the finding clicked")
        XCTAssertEqual(same, NSRange(location: 0, length: 0))
        summary.edit = nil
        answer()
        try await waitUntil("edit ended") { !(window.firstResponder is NSTextView) }

        try await clickBeforeTheFixsFirstCharacter()
        summary.finding += 1
        summary.edit = Editing(entry: row.key, wording: wording)
        answer()
        let other = try await cursorOnceOpen("edit of another finding")
        XCTAssertEqual(other, NSRange(location: wording.utf16.count, length: 0))

        bridge.actionInterceptor = nil
        bridge.quit()
        try await waitUntil("quit finished") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)
    }

    private static let scrolledDown: CGFloat = 60

    // The video is out and the text large, so that the details are taller than their room in any font.
    private func showLowDetails(bridge: SessionBridge) -> NSWindow {
        settings.detailTextSize = 24
        let state = MainWindowState()
        state.isVideoOut = true
        let window = NSWindow(
            contentRect: NSRect(x: 100, y: 100, width: 520, height: 260),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.isReleasedWhenClosed = false
        let controller = NSHostingController(
            rootView: DetailsPanelView(
                bridge: bridge,
                settings: settings,
                metalVideoView: MetalVideoView(frame: .zero),
                state: state,
                onPopOut: {},
                onOpenEditWording: { bridge.edit() }
            )
        )
        controller.sizingOptions = []
        window.contentViewController = controller
        window.setContentSize(NSSize(width: 520, height: 260))
        createdWindows.append(window)
        window.makeKeyAndOrderFront(nil)
        return window
    }

    private func detailsScroll(in window: NSWindow) -> NSScrollView? {
        window.contentView.flatMap { firstSubview(NSScrollView.self, in: $0) }
    }

    private func detailsOffset(in window: NSWindow) -> CGFloat? {
        detailsScroll(in: window)?.contentView.bounds.minY
    }

    private func detailsAtTop(in window: NSWindow) -> Bool {
        (detailsOffset(in: window) ?? .infinity) <= DetailsPanelMetrics.scrollTopPadding
    }

    private func scrollDetailsDown(in window: NSWindow) async throws {
        try await waitUntil("details taller than their room") {
            guard let scroll = self.detailsScroll(in: window), let content = scroll.documentView else {
                return false
            }
            return content.frame.height - scroll.contentView.bounds.height > Self.scrolledDown
        }
        let scroll = try XCTUnwrap(detailsScroll(in: window))
        // SwiftUI is a frame or so at a `scrollTo`, and one still under way takes the place of this.
        for _ in 0..<10 {
            try await settle(window)
            scroll.contentView.scroll(to: NSPoint(x: 0, y: Self.scrolledDown))
            scroll.reflectScrolledClipView(scroll.contentView)
            try await settle(window)
            if detailsOffset(in: window) == Self.scrolledDown {
                return
            }
        }
        XCTFail("the details do not stay scrolled down")
    }

    private func assertDetailsStayDown(
        in window: NSWindow,
        _ what: String,
        file: StaticString = #filePath,
        line: UInt = #line
    ) async throws {
        try await settle(window)
        XCTAssertEqual(detailsOffset(in: window), Self.scrolledDown, what, file: file, line: line)
    }

    // Long enough for SwiftUI to draw what the bridge last said, and to scroll for it.
    private func settle(_ window: NSWindow) async throws {
        window.layoutIfNeeded()
        try await Task.sleep(for: .milliseconds(200))
    }

    private func firstSubview<T: NSView>(_ type: T.Type, in view: NSView) -> T? {
        if let match = view as? T {
            return match
        }
        for subview in view.subviews {
            if let match = firstSubview(type, in: subview) {
                return match
            }
        }
        return nil
    }
}
