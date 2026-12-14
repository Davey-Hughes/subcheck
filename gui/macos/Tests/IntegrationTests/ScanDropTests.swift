import AppKit
import SwiftUI
import XCTest
@testable import SubcheckCore

@MainActor
private final class FakeDraggingInfo: NSObject, NSDraggingInfo {
    private let pasteboard: NSPasteboard
    private let destinationWindow: NSWindow?
    private let sequenceNumber: Int
    private(set) var pasteboardReadCount: Int = 0

    init(urls: [URL], destinationWindow: NSWindow? = nil, sequenceNumber: Int = 1) {
        self.destinationWindow = destinationWindow
        self.sequenceNumber = sequenceNumber
        let pasteboard = NSPasteboard.withUniqueName()
        pasteboard.clearContents()
        pasteboard.writeObjects(urls as [NSURL])
        self.pasteboard = pasteboard
        super.init()
    }

    init(text: String, destinationWindow: NSWindow? = nil, sequenceNumber: Int = 1) {
        self.destinationWindow = destinationWindow
        self.sequenceNumber = sequenceNumber
        let pasteboard = NSPasteboard.withUniqueName()
        pasteboard.clearContents()
        pasteboard.setString(text, forType: .string)
        self.pasteboard = pasteboard
        super.init()
    }

    isolated deinit {
        pasteboard.releaseGlobally()
    }

    var draggingDestinationWindow: NSWindow? { destinationWindow }
    var draggingSourceOperationMask: NSDragOperation { .copy }
    var draggingLocation: NSPoint { .zero }
    var draggedImageLocation: NSPoint { .zero }
    nonisolated var draggedImage: NSImage? { nil }
    var draggingPasteboard: NSPasteboard {
        pasteboardReadCount += 1
        return pasteboard
    }
    var draggingSource: Any? { nil }
    var draggingSequenceNumber: Int { sequenceNumber }
    var draggingFormation: NSDraggingFormation {
        get { .default }
        set {}
    }
    var animatesToDestination: Bool {
        get { false }
        set {}
    }
    var numberOfValidItemsForDrop: Int {
        get { 0 }
        set {}
    }
    var springLoadingHighlight: NSSpringLoadingHighlight { .none }

    func slideDraggedImage(to screenPoint: NSPoint) {}

    nonisolated override func namesOfPromisedFilesDropped(atDestination dropDestination: URL) -> [String]? {
        nil
    }

    func enumerateDraggingItems(
        options enumOpts: NSDraggingItemEnumerationOptions,
        for view: NSView?,
        classes classArray: [AnyClass],
        searchOptions: [NSPasteboard.ReadingOptionKey: Any],
        using block: (NSDraggingItem, Int, UnsafeMutablePointer<ObjCBool>) -> Void
    ) {}

    func resetSpringLoading() {}
}

@MainActor
final class ScanDropTests: IsolatedBridgeTestCase {
    private var createdWindows: [NSWindow] = []

    override func setUp() async throws {
        try await super.setUp()
        _ = NSApplication.shared
    }

    override func tearDown() async throws {
        for window in createdWindows {
            if let sheet = window.attachedSheet {
                window.endSheet(sheet, returnCode: .cancel)
            }
            window.orderOut(nil)
            window.close()
        }
        createdWindows.removeAll()
        try await super.tearDown()
    }

    func testScanDropWindowAndContainerRejectInvalidToggleOverlayAndHandleMidDragGating() throws {
        let fm = FileManager.default
        let rootURL = fm.temporaryDirectory
            .appendingPathComponent("ScanDropTests-\(UUID().uuidString)", isDirectory: true)
        try fm.createDirectory(at: rootURL, withIntermediateDirectories: true)
        defer { try? fm.removeItem(at: rootURL) }

        let folderAURL = rootURL.appendingPathComponent("folderA", isDirectory: true)
        try fm.createDirectory(at: folderAURL, withIntermediateDirectories: true)

        let ep01URL = rootURL.appendingPathComponent("ep01.mkv")
        let notesURL = rootURL.appendingPathComponent("notes.txt")
        let missingMkvURL = rootURL.appendingPathComponent("missing.mkv")
        XCTAssertTrue(fm.createFile(atPath: ep01URL.path, contents: Data()))
        XCTAssertTrue(fm.createFile(atPath: notesURL.path, contents: Data()))

        let expectedEp01 = URL(fileURLWithPath: ep01URL.path).standardized.path
        let expectedFolderA = URL(fileURLWithPath: folderAURL.path).standardized.path
        let folderAWithSlashURL = URL(fileURLWithPath: expectedFolderA + "/")

        // Exercise ScanDropWindow
        let window = ScanDropWindow(
            contentRect: NSRect(x: 0, y: 0, width: 480, height: 320),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        window.isReleasedWhenClosed = false
        createdWindows.append(window)

        assertDropDestinationLifecycle(
            target: window,
            handler: window.dropHandler,
            destinationWindow: window,
            ep01URL: ep01URL,
            notesURL: notesURL,
            missingMkvURL: missingMkvURL,
            folderAURL: folderAWithSlashURL,
            expectedPaths: [expectedEp01, expectedFolderA]
        )

        // Exercise ScanDropContainerView
        let container = ScanDropContainerView(frame: NSRect(x: 0, y: 0, width: 480, height: 320))
        XCTAssertTrue(container.registeredDraggedTypes.contains(.fileURL))
        assertDropDestinationLifecycle(
            target: container,
            handler: container.dropHandler,
            destinationWindow: nil,
            ep01URL: ep01URL,
            notesURL: notesURL,
            missingMkvURL: missingMkvURL,
            folderAURL: folderAWithSlashURL,
            expectedPaths: [expectedEp01, expectedFolderA]
        )
    }

    func testScanDropHandlerCachesPasteboardPerSequenceNumberAndReadsFreshOnPerform() throws {
        let fm = FileManager.default
        let rootURL = fm.temporaryDirectory
            .appendingPathComponent("ScanDropCacheTests-\(UUID().uuidString)", isDirectory: true)
        try fm.createDirectory(at: rootURL, withIntermediateDirectories: true)
        defer { try? fm.removeItem(at: rootURL) }

        let ep01URL = rootURL.appendingPathComponent("ep01.mkv")
        let notesURL = rootURL.appendingPathComponent("notes.txt")
        XCTAssertTrue(fm.createFile(atPath: ep01URL.path, contents: Data()))
        XCTAssertTrue(fm.createFile(atPath: notesURL.path, contents: Data()))
        let expectedEp01 = URL(fileURLWithPath: ep01URL.path).standardized.path

        @MainActor
        final class CacheProbe {
            var allowDrop = true
            var dropped: [[String]] = []
        }

        let probe = CacheProbe()
        let handler = ScanDropHandler(
            canAcceptDrop: { probe.allowDrop },
            onTargetedChange: { _ in },
            onDropPaths: { probe.dropped.append($0) }
        )

        let dragA = FakeDraggingInfo(urls: [ep01URL], sequenceNumber: 42)
        XCTAssertEqual(handler.draggingEntered(dragA), .copy)
        XCTAssertTrue(handler.isTargeted)
        XCTAssertEqual(dragA.pasteboardReadCount, 1)

        // Repeated draggingUpdated with matching sequenceNumber reuses cached pasteboard check.
        XCTAssertEqual(handler.draggingUpdated(dragA), .copy)
        XCTAssertEqual(handler.draggingUpdated(dragA), .copy)
        XCTAssertEqual(dragA.pasteboardReadCount, 1)

        // canAcceptDrop is still re-checked on draggingUpdated even with matching sequenceNumber.
        probe.allowDrop = false
        XCTAssertEqual(handler.draggingUpdated(dragA), [])
        XCTAssertFalse(handler.isTargeted)
        XCTAssertEqual(dragA.pasteboardReadCount, 1)

        probe.allowDrop = true
        XCTAssertEqual(handler.draggingUpdated(dragA), .copy)
        XCTAssertTrue(handler.isTargeted)
        XCTAssertEqual(dragA.pasteboardReadCount, 1)

        // Changing sequenceNumber re-evaluates the pasteboard.
        let dragBInvalid = FakeDraggingInfo(urls: [notesURL], sequenceNumber: 43)
        XCTAssertEqual(handler.draggingUpdated(dragBInvalid), [])
        XCTAssertFalse(handler.isTargeted)
        XCTAssertEqual(dragBInvalid.pasteboardReadCount, 1)

        let dragCValid = FakeDraggingInfo(urls: [ep01URL], sequenceNumber: 44)
        XCTAssertEqual(handler.draggingUpdated(dragCValid), .copy)
        XCTAssertTrue(handler.isTargeted)
        XCTAssertEqual(dragCValid.pasteboardReadCount, 1)

        // draggingExited clears cache.
        handler.draggingExited(nil)
        XCTAssertFalse(handler.isTargeted)
        XCTAssertEqual(handler.draggingUpdated(dragCValid), .copy)
        XCTAssertEqual(dragCValid.pasteboardReadCount, 2)

        // draggingEnded clears cache.
        handler.draggingEnded(dragCValid)
        XCTAssertFalse(handler.isTargeted)
        XCTAssertEqual(handler.draggingUpdated(dragCValid), .copy)
        XCTAssertEqual(dragCValid.pasteboardReadCount, 3)

        // performDragOperation reads fresh paths and clears cache.
        XCTAssertTrue(handler.performDragOperation(dragCValid))
        XCTAssertEqual(probe.dropped, [[expectedEp01]])
        XCTAssertEqual(dragCValid.pasteboardReadCount, 4)
        XCTAssertEqual(handler.draggingUpdated(dragCValid), .copy)
        XCTAssertEqual(dragCValid.pasteboardReadCount, 5)
    }

    func testScanDropHostWiresClosuresSizingAndOverlays() throws {
        let fm = FileManager.default
        let rootURL = fm.temporaryDirectory
            .appendingPathComponent("ScanDropHostTests-\(UUID().uuidString)", isDirectory: true)
        try fm.createDirectory(at: rootURL, withIntermediateDirectories: true)
        defer { try? fm.removeItem(at: rootURL) }

        let folderURL = rootURL.appendingPathComponent("Show", isDirectory: true)
        try fm.createDirectory(at: folderURL, withIntermediateDirectories: true)
        let expectedFolder = URL(fileURLWithPath: folderURL.path).standardized.path

        var targetedChanges: [Bool] = []
        var droppedBatches: [[String]] = []

        let hostView = ScanDropHost(
            canAcceptDrop: { true },
            onTargetedChange: { targetedChanges.append($0) },
            onDropPaths: { droppedBatches.append($0) }
        ) {
            VStack(spacing: 8) {
                Text("Check Folder Content")
                ScanDropOverlayView(windowTextSize: 14)
                ScanDropHighlightOverlay()
            }
            .frame(width: 360, height: 180)
        }

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 420, height: 260),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        window.isReleasedWhenClosed = false
        createdWindows.append(window)

        let hosting = NSHostingView(rootView: hostView)
        window.contentView = hosting
        hosting.layoutSubtreeIfNeeded()

        let container = try XCTUnwrap(findFirstSubview(ofType: ScanDropContainerView.self, in: hosting))
        XCTAssertGreaterThanOrEqual(container.fittingSize.width, 360)
        XCTAssertGreaterThanOrEqual(container.fittingSize.height, 180)

        let dragInfo = FakeDraggingInfo(urls: [folderURL], destinationWindow: window)
        XCTAssertEqual(container.draggingEntered(dragInfo), .copy)
        XCTAssertTrue(container.dropHandler.isTargeted)
        XCTAssertTrue(container.prepareForDragOperation(dragInfo))
        XCTAssertTrue(container.performDragOperation(dragInfo))
        XCTAssertFalse(container.dropHandler.isTargeted)
        XCTAssertEqual(targetedChanges, [true, false])
        XCTAssertEqual(droppedBatches, [[expectedFolder]])
    }

    func testMainSheetCoordinatorCheckFolderInitialPathsClearsOnDismiss() async throws {
        let fm = FileManager.default
        let baselineDirURL = tempDir.appendingPathComponent("baseline", isDirectory: true)
        try fm.createDirectory(at: baselineDirURL, withIntermediateDirectories: true)
        let mkvAURL = tempDir.appendingPathComponent("ep01.mkv")
        XCTAssertTrue(fm.createFile(atPath: mkvAURL.path, contents: Data()))
        let mkvA = URL(fileURLWithPath: mkvAURL.path).standardized.path
        let baselineDir = URL(fileURLWithPath: baselineDirURL.path).standardized.path
        settings.lastScanDir = baselineDir

        let player = PlayerPort(onReport: { _ in })
        let bridge = SessionBridge(
            selector: [],
            player: player,
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { _ in }
        )
        let coordinator = MainSheetCoordinator()

        coordinator.openCheckFolder(initialPaths: [mkvA], bridge: bridge)
        XCTAssertEqual(coordinator.activeLocalSheet, .checkFolder)
        XCTAssertEqual(coordinator.pendingCheckFolderPaths, [mkvA])
        XCTAssertEqual(coordinator.presentedSheet, .local(.checkFolder))

        coordinator.dismissLocalSheet(bridge: bridge)
        XCTAssertNil(coordinator.activeLocalSheet)
        XCTAssertEqual(coordinator.pendingCheckFolderPaths, [])
        XCTAssertNil(coordinator.presentedSheet)

        coordinator.openLocalSheet(.checkFolder, bridge: bridge)
        XCTAssertEqual(coordinator.activeLocalSheet, .checkFolder)
        XCTAssertEqual(coordinator.pendingCheckFolderPaths, [])

        // Mount reopened CheckFolderSheet with pendingCheckFolderPaths and verify form.paths and lastScanDir stay untouched.
        let reopenedForm = CheckFolderFormModel()
        let config = ScanConfig(
            entries: ["fake"],
            defaultLlm: "fake",
            presets: [],
            configError: nil,
            asrConfigured: false,
            asrEnabled: false
        )
        let hostWindow = NSWindow(
            contentRect: NSRect(x: 100, y: 100, width: 640, height: 560),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        hostWindow.isReleasedWhenClosed = false
        createdWindows.append(hostWindow)
        hostWindow.contentViewController = NSHostingController(
            rootView: CheckFolderSheet(
                bridge: bridge,
                settings: settings,
                coordinator: coordinator,
                loadConfig: { config },
                onClose: {},
                initialPaths: coordinator.pendingCheckFolderPaths,
                form: reopenedForm
            )
        )
        hostWindow.makeKeyAndOrderFront(nil)
        hostWindow.layoutIfNeeded()
        try await waitUntil("reopened CheckFolderSheet loaded") {
            !reopenedForm.llmOptions.isEmpty
        }
        XCTAssertEqual(reopenedForm.paths, [])
        XCTAssertEqual(settings.lastScanDir, baselineDir)

        coordinator.closeAll(bridge: bridge)
        XCTAssertNil(coordinator.activeLocalSheet)
        XCTAssertEqual(coordinator.pendingCheckFolderPaths, [])
    }

    func testCheckFolderSheetAndCoordinatorGateFatalError() async throws {
        let fm = FileManager.default
        let mkvAURL = tempDir.appendingPathComponent("ep01.mkv")
        XCTAssertTrue(fm.createFile(atPath: mkvAURL.path, contents: Data()))
        let mkvA = URL(fileURLWithPath: mkvAURL.path).standardized.path

        let player = PlayerPort(onReport: { _ in })
        var exitStatus: Int32?
        let bridge = SessionBridge(
            selector: [],
            player: player,
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { exitStatus = $0 }
        )
        bridge.start()
        try await waitUntil("bridge opened") {
            !bridge.hasReview && bridge.canStartScan
        }

        let coordinator = MainSheetCoordinator()
        coordinator.openCheckFolder(initialPaths: [mkvA], bridge: bridge)
        XCTAssertEqual(coordinator.activeLocalSheet, .checkFolder)
        XCTAssertEqual(coordinator.pendingCheckFolderPaths, [mkvA])

        let form = CheckFolderFormModel()
        let config = ScanConfig(
            entries: ["fake"],
            defaultLlm: "fake",
            presets: [],
            configError: nil,
            asrConfigured: false,
            asrEnabled: false
        )
        let hostWindow = NSWindow(
            contentRect: NSRect(x: 100, y: 100, width: 640, height: 560),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        hostWindow.isReleasedWhenClosed = false
        createdWindows.append(hostWindow)
        hostWindow.contentViewController = NSHostingController(
            rootView: CheckFolderSheet(
                bridge: bridge,
                settings: settings,
                coordinator: coordinator,
                loadConfig: { config },
                onClose: {},
                initialPaths: coordinator.pendingCheckFolderPaths,
                form: form
            )
        )
        hostWindow.makeKeyAndOrderFront(nil)
        hostWindow.layoutIfNeeded()
        try await waitUntil("CheckFolderSheet loaded for fatal gate") {
            !form.llmOptions.isEmpty
        }

        let contentView = try XCTUnwrap(hostWindow.contentView)
        let container = try XCTUnwrap(findFirstSubview(ofType: ScanDropContainerView.self, in: contentView))
        let mkvDrag = FakeDraggingInfo(urls: [mkvAURL], destinationWindow: hostWindow)
        XCTAssertEqual(container.draggingEntered(mkvDrag), .copy)
        container.draggingExited(nil)

        bridge.apply(.ended(fatal: "fatal gate error", outro: []))
        try await waitUntil("fatalText populated") {
            !bridge.fatalText.isEmpty
        }

        XCTAssertEqual(container.draggingEntered(mkvDrag), [])
        XCTAssertFalse(container.dropHandler.isTargeted)

        coordinator.reconcile(with: bridge)
        XCTAssertEqual(coordinator.pendingCheckFolderPaths, [])
        XCTAssertNil(coordinator.activeLocalSheet)
        XCTAssertNil(coordinator.presentedSheet)
        XCTAssertTrue(coordinator.isFatalPresented)

        bridge.dismissFatal()
        try await waitUntil("dismissFatal finished") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 1)
    }

    func testCheckFolderSheetExpandsHostAndDropsGrowHeightWithoutClipping() async throws {
        let fm = FileManager.default
        let dropURLs = (1...4).map { tempDir.appendingPathComponent("ep0\($0).mkv") }
        for url in dropURLs {
            XCTAssertTrue(fm.createFile(atPath: url.path, contents: Data()))
        }

        let player = PlayerPort(onReport: { _ in })
        let bridge = SessionBridge(
            selector: [],
            player: player,
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { _ in }
        )
        let coordinator = MainSheetCoordinator()
        let form = CheckFolderFormModel()
        let config = ScanConfig(
            entries: ["fake"],
            defaultLlm: "ollama:qwen2.5:14b",
            presets: ["claude"],
            configError: "Config error: sample multiline warning text ensuring the scaffold expands well past minContentHeight.",
            asrConfigured: true,
            asrEnabled: true
        )

        let hostingController = NSHostingController(
            rootView: CheckFolderSheet(
                bridge: bridge,
                settings: settings,
                coordinator: coordinator,
                loadConfig: { config },
                onClose: {},
                form: form
            )
        )
        hostingController.sizingOptions = [.minSize, .intrinsicContentSize, .maxSize]

        let hostWindow = NSWindow(
            contentRect: NSRect(x: 100, y: 100, width: 320, height: 220),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        hostWindow.isReleasedWhenClosed = false
        createdWindows.append(hostWindow)
        hostWindow.contentViewController = hostingController
        hostWindow.makeKeyAndOrderFront(nil)
        hostWindow.layoutIfNeeded()

        let contentView = try XCTUnwrap(hostWindow.contentView)
        let container = try XCTUnwrap(findFirstSubview(ofType: ScanDropContainerView.self, in: contentView))
        let initialMinHeight: CGFloat = 280

        try await waitUntil("CheckFolderSheet expanded beyond minContentHeight") {
            guard !form.llmOptions.isEmpty, form.isOllama, form.asrConfigured, !form.configError.isEmpty else {
                return false
            }
            guard let scrollView = self.findFirstSubview(ofType: NSScrollView.self, in: contentView),
                  let documentView = scrollView.documentView
            else {
                return false
            }
            let targetHeight = ceil(
                hostingController.sizeThatFits(
                    in: CGSize(width: 540, height: CGFloat.greatestFiniteMagnitude)
                ).height
            )
            return scrollView.bounds.height > initialMinHeight + 40
                && documentView.bounds.height <= scrollView.contentView.bounds.height + 1.0
                && abs(container.bounds.height - targetHeight) <= 1.0
                && abs(hostWindow.contentLayoutRect.height - container.bounds.height) <= 1.0
        }

        let scrollView = try XCTUnwrap(findFirstSubview(ofType: NSScrollView.self, in: contentView))
        XCTAssertGreaterThan(scrollView.bounds.height, initialMinHeight + 40)
        XCTAssertLessThanOrEqual(
            try XCTUnwrap(scrollView.documentView).bounds.height,
            scrollView.contentView.bounds.height + 1.0
        )

        let heightBeforeDrop = container.bounds.height
        let windowHeightBeforeDrop = hostWindow.contentLayoutRect.height

        let multiDrop = FakeDraggingInfo(urls: dropURLs, destinationWindow: hostWindow)
        XCTAssertEqual(container.draggingEntered(multiDrop), .copy)
        XCTAssertTrue(container.performDragOperation(multiDrop))
        XCTAssertEqual(form.paths.count, 4)

        try await waitUntil("CheckFolderSheet expanded further after multi-path drop") {
            let targetHeight = ceil(
                hostingController.sizeThatFits(
                    in: CGSize(width: 540, height: CGFloat.greatestFiniteMagnitude)
                ).height
            )
            return container.bounds.height > heightBeforeDrop + 40
                && hostWindow.contentLayoutRect.height > windowHeightBeforeDrop + 40
                && abs(container.bounds.height - targetHeight) <= 1.0
                && abs(hostWindow.contentLayoutRect.height - container.bounds.height) <= 1.0
        }

        let afterDocumentHeight = try XCTUnwrap(scrollView.documentView).bounds.height
        let expectedScrollHeight = min(540, max(initialMinHeight, ceil(afterDocumentHeight)))
        XCTAssertEqual(scrollView.bounds.height, expectedScrollHeight, accuracy: 2.0)
        XCTAssertGreaterThanOrEqual(container.bounds.height, container.fittingSize.height - 1.0)
    }

    func testCheckFolderSheetInitialPathsAndInSheetDropPreservesFormAndGatesFilePanel() async throws {
        let fm = FileManager.default
        let folderAURL = tempDir.appendingPathComponent("folderA", isDirectory: true)
        let folderBURL = tempDir.appendingPathComponent("folderB", isDirectory: true)
        try fm.createDirectory(at: folderAURL, withIntermediateDirectories: true)
        try fm.createDirectory(at: folderBURL, withIntermediateDirectories: true)

        let mkvAURL = folderAURL.appendingPathComponent("ep01.mkv")
        let mkvBURL = folderBURL.appendingPathComponent("ep02.mkv")
        let txtURL = tempDir.appendingPathComponent("notes.txt")
        XCTAssertTrue(fm.createFile(atPath: mkvAURL.path, contents: Data()))
        XCTAssertTrue(fm.createFile(atPath: mkvBURL.path, contents: Data()))
        XCTAssertTrue(fm.createFile(atPath: txtURL.path, contents: Data()))

        let folderA = URL(fileURLWithPath: folderAURL.path).standardized.path
        let folderB = URL(fileURLWithPath: folderBURL.path).standardized.path
        let mkvA = URL(fileURLWithPath: mkvAURL.path).standardized.path
        let mkvB = URL(fileURLWithPath: mkvBURL.path).standardized.path
        let folderBWithSlashURL = URL(fileURLWithPath: folderB + "/")

        let player = PlayerPort(onReport: { _ in })
        let bridge = SessionBridge(
            selector: [],
            player: player,
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { _ in }
        )
        let coordinator = MainSheetCoordinator()
        let form = CheckFolderFormModel()
        let config = ScanConfig(
            entries: ["alt", "fake"],
            defaultLlm: "fake",
            presets: ["claude"],
            configError: nil,
            asrConfigured: true,
            asrEnabled: false
        )

        let hostWindow = NSWindow(
            contentRect: NSRect(x: 100, y: 100, width: 640, height: 560),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        hostWindow.isReleasedWhenClosed = false
        createdWindows.append(hostWindow)

        hostWindow.contentViewController = NSHostingController(
            rootView: CheckFolderSheet(
                bridge: bridge,
                settings: settings,
                coordinator: coordinator,
                loadConfig: { config },
                onClose: {},
                initialPaths: [mkvA, folderB],
                form: form
            )
        )
        hostWindow.makeKeyAndOrderFront(nil)
        hostWindow.layoutIfNeeded()

        try await waitUntil("CheckFolderSheet onAppear seeded form") {
            !form.llmOptions.isEmpty
        }
        XCTAssertEqual(form.paths, [mkvA, folderB])
        XCTAssertEqual(settings.lastScanDir, folderA)

        form.selectedLlmValue = "alt"
        form.langsText = "jpn, eng"
        form.force = true
        form.asrOnly = true

        let contentView = try XCTUnwrap(hostWindow.contentView)
        let container = try XCTUnwrap(findFirstSubview(ofType: ScanDropContainerView.self, in: contentView))

        let txtDrag = FakeDraggingInfo(urls: [txtURL], destinationWindow: hostWindow)
        XCTAssertEqual(container.draggingEntered(txtDrag), [])
        XCTAssertFalse(container.dropHandler.isTargeted)

        let mkvDrag = FakeDraggingInfo(urls: [mkvAURL, mkvBURL], destinationWindow: hostWindow)
        XCTAssertEqual(container.draggingEntered(mkvDrag), .copy)
        XCTAssertTrue(container.dropHandler.isTargeted)
        container.draggingExited(nil)
        XCTAssertFalse(container.dropHandler.isTargeted)

        XCTAssertEqual(container.draggingEntered(mkvDrag), .copy)
        XCTAssertTrue(container.dropHandler.isTargeted)
        XCTAssertTrue(container.performDragOperation(mkvDrag))
        XCTAssertFalse(container.dropHandler.isTargeted)
        XCTAssertEqual(form.paths, [mkvA, folderB, mkvB])
        XCTAssertEqual(form.selectedLlmValue, "alt")
        XCTAssertEqual(form.langsText, "jpn, eng")
        XCTAssertTrue(form.force)
        XCTAssertTrue(form.asrOnly)
        XCTAssertEqual(settings.lastScanDir, folderA)

        let folderDrag = FakeDraggingInfo(urls: [folderBWithSlashURL], destinationWindow: hostWindow)
        XCTAssertEqual(container.draggingEntered(folderDrag), .copy)
        XCTAssertTrue(container.performDragOperation(folderDrag))
        XCTAssertEqual(settings.lastScanDir, folderB)

        let dummyPanel = NSOpenPanel()
        coordinator.registerFilePanel(dummyPanel)
        XCTAssertEqual(coordinator.openFilePanelCount, 1)
        let panelGatedDrag = FakeDraggingInfo(urls: [mkvBURL], destinationWindow: hostWindow)
        XCTAssertEqual(container.draggingEntered(panelGatedDrag), [])
        XCTAssertFalse(container.dropHandler.isTargeted)
        coordinator.unregisterFilePanel(dummyPanel)
        XCTAssertEqual(coordinator.openFilePanelCount, 0)
        XCTAssertEqual(container.draggingEntered(panelGatedDrag), .copy)
        XCTAssertTrue(container.dropHandler.isTargeted)
        container.draggingExited(nil)
    }

    func testMainWindowDropOverlayGatingAndPopOutVideoDrops() async throws {
        let fm = FileManager.default
        let dropRootURL = tempDir.appendingPathComponent("drop-fixtures", isDirectory: true)
        let folderAURL = dropRootURL.appendingPathComponent("folderA", isDirectory: true)
        let folderBURL = dropRootURL.appendingPathComponent("folderB", isDirectory: true)
        try fm.createDirectory(at: folderAURL, withIntermediateDirectories: true)
        try fm.createDirectory(at: folderBURL, withIntermediateDirectories: true)

        let mkvAURL = folderAURL.appendingPathComponent("ep01.mkv")
        let txtURL = dropRootURL.appendingPathComponent("notes.txt")
        XCTAssertTrue(fm.createFile(atPath: mkvAURL.path, contents: Data()))
        XCTAssertTrue(fm.createFile(atPath: txtURL.path, contents: Data()))

        let folderA = URL(fileURLWithPath: folderAURL.path).standardized.path
        let folderB = URL(fileURLWithPath: folderBURL.path).standardized.path
        let mkvA = URL(fileURLWithPath: mkvAURL.path).standardized.path
        let folderAWithSlashURL = URL(fileURLWithPath: folderA + "/")

        let geometryDefaults = try XCTUnwrap(UserDefaults(suiteName: defaultsSuiteName))
        let geometryStore = WindowGeometryStore(defaults: geometryDefaults)

        // 1. Empty MainWindowView displays welcome copy inviting drops.
        let emptyPlayer = PlayerPort(onReport: { _ in })
        var emptyExitStatus: Int32?
        let emptyBridge = SessionBridge(
            selector: [],
            player: emptyPlayer,
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { emptyExitStatus = $0 }
        )
        let emptyState = MainWindowState()
        let emptyVideoView = MetalVideoView(frame: .zero)
        let testSettings = try XCTUnwrap(settings)
        let emptyMainView = MainWindowView(
            bridge: emptyBridge,
            settings: testSettings,
            geometryStore: geometryStore,
            state: emptyState,
            findBoxCoordinator: FindBoxCoordinator(),
            onOpenCheckFolder: {},
            onOpenEditWording: {},
            onViewCommands: {},
            detailsContent: {
                DetailsPanelView(
                    bridge: emptyBridge,
                    settings: testSettings,
                    metalVideoView: emptyVideoView,
                    state: emptyState,
                    onPopOut: {},
                    onOpenEditWording: {}
                )
            }
        )
        let emptyWindow = ScanDropWindow(
            contentRect: NSRect(x: 60, y: 60, width: 920, height: 600),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        emptyWindow.isReleasedWhenClosed = false
        createdWindows.append(emptyWindow)
        emptyWindow.contentViewController = NSHostingController(rootView: emptyMainView)
        emptyWindow.makeKeyAndOrderFront(nil)
        emptyWindow.layoutIfNeeded()

        emptyBridge.start()
        try await waitUntil("empty bridge opened") {
            !emptyBridge.hasReview && emptyBridge.canStartScan
        }
        emptyWindow.layoutIfNeeded()
        XCTAssertTrue(emptyMainView.showsEmptyWelcome)
        XCTAssertEqual(
            MainWindowView<DetailsPanelView>.emptyWelcomeDescription,
            "Pick or drop a folder or MKV files to check their subtitles."
        )
        emptyWindow.orderOut(nil)
        emptyWindow.close()
        emptyBridge.quit()
        try await waitUntil("empty bridge quit") { emptyExitStatus != nil }
        XCTAssertEqual(emptyExitStatus, 0)

        // 2. Seeded main ScanDropWindow + SettingsWindowController + PopOutVideoWindowController.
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

        let state = MainWindowState()
        let findBoxCoordinator = FindBoxCoordinator()
        let metalVideoView = MetalVideoView(frame: .zero)
        let settingsController = SettingsWindowController(settings: settings, bridge: bridge)
        if let settingsWindow = settingsController.window {
            createdWindows.append(settingsWindow)
        }

        let canAcceptDrop: @MainActor () -> Bool = {
            bridge.canStartScan && !state.hasOpenSheet && !settingsController.isVisible
        }
        let onPathsDropped: @MainActor ([String]) -> Void = { paths in
            state.sheetCoordinator.openCheckFolder(initialPaths: paths, bridge: bridge)
        }

        let popOutControlBar = PopOutControlBarView.makeHostingView(
            bridge: bridge,
            settings: settings,
            state: state,
            onPopIn: {}
        )
        let popOutOverlay = PopOutVideoOverlayView.makeHostingView(
            bridge: bridge,
            settings: testSettings
        )
        let popOutController = PopOutVideoWindowController(
            videoView: metalVideoView,
            geometryStore: geometryStore,
            isEditing: { [weak bridge] in bridge?.editing ?? false },
            controlBarView: popOutControlBar,
            overlayView: popOutOverlay,
            onPopIn: { state.isVideoOut = false },
            canAcceptDrop: canAcceptDrop,
            windowTextSize: { [weak testSettings] in testSettings?.windowTextSize },
            onPathsDropped: onPathsDropped
        )
        if let popOutWindow = popOutController.window {
            createdWindows.append(popOutWindow)
        }

        let mainWindow = ScanDropWindow(
            contentRect: NSRect(x: 80, y: 80, width: 1000, height: 680),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        mainWindow.isReleasedWhenClosed = false
        createdWindows.append(mainWindow)

        let mainView = MainWindowView(
            bridge: bridge,
            settings: testSettings,
            geometryStore: geometryStore,
            state: state,
            findBoxCoordinator: findBoxCoordinator,
            onOpenCheckFolder: {
                state.sheetCoordinator.openLocalSheet(.checkFolder, bridge: bridge)
            },
            onOpenEditWording: {
                bridge.edit()
            },
            onViewCommands: {},
            detailsContent: {
                DetailsPanelView(
                    bridge: bridge,
                    settings: testSettings,
                    metalVideoView: metalVideoView,
                    state: state,
                    onPopOut: {
                        state.isVideoOut = true
                        popOutController.popOut(from: mainWindow)
                    },
                    onOpenEditWording: {
                        bridge.edit()
                    }
                )
            }
        )
        let mainHosting = NSHostingController(rootView: mainView)
        mainHosting.sizingOptions = []
        mainWindow.contentViewController = mainHosting
        mainWindow.dropHandler.canAcceptDrop = canAcceptDrop
        mainWindow.dropHandler.onTargetedChange = { state.isDropTargeted = $0 }
        mainWindow.dropHandler.onDropPaths = onPathsDropped
        mainWindow.makeKeyAndOrderFront(nil)
        mainWindow.layoutIfNeeded()

        bridge.start()
        try await waitUntil("seeded main bridge ready") {
            bridge.hasReview && bridge.canStartScan && bridge.detail.shown && bridge.canEdit
        }
        XCTAssertFalse(mainView.showsEmptyWelcome)

        // Reject unsupported file and plain text on main ScanDropWindow.
        let txtDrag = FakeDraggingInfo(urls: [txtURL], destinationWindow: mainWindow)
        let plainTextDrag = FakeDraggingInfo(text: "hello world", destinationWindow: mainWindow)
        XCTAssertEqual(mainWindow.draggingEntered(txtDrag), [])
        XCTAssertEqual(mainWindow.draggingEntered(plainTextDrag), [])
        XCTAssertFalse(state.isDropTargeted)
        XCTAssertNil(state.sheetCoordinator.presentedSheet)

        // Hovering valid MKV toggles state.isDropTargeted and enables ScanDropOverlayView; exiting clears it.
        XCTAssertFalse(mainView.showsDropOverlay)
        let mkvDrag = FakeDraggingInfo(urls: [mkvAURL], destinationWindow: mainWindow)
        XCTAssertEqual(mainWindow.draggingEntered(mkvDrag), .copy)
        XCTAssertTrue(state.isDropTargeted)
        XCTAssertTrue(mainView.showsDropOverlay)
        mainWindow.layoutIfNeeded()
        mainWindow.draggingExited(nil)
        XCTAssertFalse(state.isDropTargeted)
        XCTAssertFalse(mainView.showsDropOverlay)

        // Dropping mixed [txtURL, mkvAURL, folderBURL] opens .checkFolder with [mkvA, folderB].
        let mixedDrag = FakeDraggingInfo(urls: [txtURL, mkvAURL, folderBURL], destinationWindow: mainWindow)
        XCTAssertEqual(mainWindow.draggingEntered(mixedDrag), .copy)
        XCTAssertTrue(state.isDropTargeted)
        XCTAssertTrue(mainWindow.prepareForDragOperation(mixedDrag))
        XCTAssertTrue(mainWindow.performDragOperation(mixedDrag))
        XCTAssertFalse(state.isDropTargeted)
        XCTAssertEqual(state.sheetCoordinator.presentedSheet, .local(.checkFolder))
        XCTAssertEqual(state.sheetCoordinator.pendingCheckFolderPaths, [mkvA, folderB])

        // While .checkFolder is open, main window rejects drags.
        XCTAssertEqual(mainWindow.draggingEntered(mkvDrag), [])
        XCTAssertFalse(state.isDropTargeted)
        state.sheetCoordinator.dismissLocalSheet(bridge: bridge)
        try await waitUntil("checkFolder sheet closed") {
            !state.hasOpenSheet && mainWindow.attachedSheet == nil
        }

        // While .openReview is open, main window rejects drags.
        state.sheetCoordinator.openLocalSheet(.openReview, bridge: bridge)
        XCTAssertEqual(state.sheetCoordinator.presentedSheet, .local(.openReview))
        XCTAssertEqual(mainWindow.draggingEntered(mkvDrag), [])
        XCTAssertFalse(state.isDropTargeted)
        state.sheetCoordinator.dismissLocalSheet(bridge: bridge)
        try await waitUntil("openReview sheet closed") {
            !state.hasOpenSheet && mainWindow.attachedSheet == nil
        }

        // While Settings is visible, main window rejects drags; closing re-enables drops.
        settingsController.showWindow(relativeTo: mainWindow)
        XCTAssertTrue(settingsController.isVisible)
        XCTAssertEqual(mainWindow.draggingEntered(mkvDrag), [])
        XCTAssertFalse(state.isDropTargeted)
        settingsController.closeWindow()
        XCTAssertFalse(settingsController.isVisible)
        XCTAssertEqual(mainWindow.draggingEntered(mkvDrag), .copy)
        XCTAssertTrue(state.isDropTargeted)
        mainWindow.draggingExited(nil)
        XCTAssertFalse(state.isDropTargeted)

        // While inline editing, !bridge.canStartScan and main window rejects drags; cancelEdit restores it.
        bridge.edit()
        try await waitUntil("editing started") {
            bridge.editing && !bridge.canStartScan
        }
        XCTAssertEqual(mainWindow.draggingEntered(mkvDrag), [])
        XCTAssertFalse(state.isDropTargeted)
        bridge.cancelEdit()
        try await waitUntil("editing cancelled") {
            !bridge.editing && bridge.canStartScan
        }
        XCTAssertEqual(mainWindow.draggingEntered(mkvDrag), .copy)
        mainWindow.draggingExited(nil)

        // While a scan job is running, !bridge.canStartScan and main window rejects drags.
        let busySummary = makeTestSummary(
            hasReview: true,
            title: bridge.title,
            selected: 0,
            pending: 2,
            busy: true,
            job: .preparingScan(stage: .starting, cancelling: false),
            fileSelected: 0,
            answered: bridge.asked
        )
        bridge.apply(.changed(rows: nil, summary: busySummary, detail: nil, files: nil, logs: nil, folders: nil))
        XCTAssertTrue(bridge.jobRunning)
        XCTAssertFalse(bridge.canStartScan)
        XCTAssertEqual(mainWindow.draggingEntered(mkvDrag), [])
        XCTAssertFalse(state.isDropTargeted)

        let idleSummary = makeTestSummary(
            hasReview: true,
            title: bridge.title,
            selected: 0,
            pending: 2,
            busy: false,
            job: nil,
            fileSelected: 0,
            answered: bridge.asked
        )
        bridge.apply(.changed(rows: nil, summary: idleSummary, detail: nil, files: nil, logs: nil, folders: nil))
        XCTAssertFalse(bridge.jobRunning)
        XCTAssertTrue(bridge.canStartScan)

        // 3. PopOutVideoWindowController popped out from mainWindow.
        state.isVideoOut = true
        try await waitUntil("embedded video host dismantled") {
            metalVideoView.superview == nil
        }
        popOutController.popOut(from: mainWindow)
        XCTAssertTrue(popOutController.isPoppedOut)
        let popOutWindow = try XCTUnwrap(popOutController.window)
        popOutWindow.layoutIfNeeded()

        let popContainer = popOutController.dropContainerView
        let dropOverlaySlot = try XCTUnwrap(popContainer.subviews.last)
        XCTAssertTrue(dropOverlaySlot.subviews.first is NSHostingView<ScanDropOverlayView>)
        XCTAssertTrue(dropOverlaySlot.isHidden)

        let popTxtDrag = FakeDraggingInfo(urls: [txtURL], destinationWindow: popOutWindow)
        XCTAssertEqual(popContainer.draggingEntered(popTxtDrag), [])
        XCTAssertFalse(popOutController.isDropTargeted)
        XCTAssertTrue(dropOverlaySlot.isHidden)

        let folderDrag = FakeDraggingInfo(urls: [folderAWithSlashURL], destinationWindow: popOutWindow)
        XCTAssertEqual(popContainer.draggingEntered(folderDrag), .copy)
        XCTAssertTrue(popOutController.isDropTargeted)
        XCTAssertFalse(dropOverlaySlot.isHidden)

        // Verify dropOverlaySlot stays non-hit-testing above videoSlot even while drop overlay is visible.
        let videoCenterInPopOut = popOutWindow.contentView!.convert(
            CGPoint(x: metalVideoView.bounds.midX, y: metalVideoView.bounds.midY),
            from: metalVideoView
        )
        let hitViewWhileVisible = popOutWindow.contentView?.hitTest(videoCenterInPopOut)
        XCTAssertTrue(hitViewWhileVisible === metalVideoView || hitViewWhileVisible === metalVideoView.superview)

        popContainer.draggingExited(nil)
        XCTAssertFalse(popOutController.isDropTargeted)
        XCTAssertTrue(dropOverlaySlot.isHidden)

        // Order a decoy window in front of mainWindow, drop folderA/ on popOut, and verify mainWindow comes forward.
        let decoyWindow = NSWindow(
            contentRect: NSRect(x: 40, y: 40, width: 320, height: 220),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        decoyWindow.isReleasedWhenClosed = false
        createdWindows.append(decoyWindow)
        decoyWindow.orderFront(nil)
        XCTAssertGreaterThan(mainWindow.orderedIndex, decoyWindow.orderedIndex)

        XCTAssertEqual(popContainer.draggingEntered(folderDrag), .copy)
        XCTAssertTrue(popOutController.isDropTargeted)
        XCTAssertTrue(popContainer.prepareForDragOperation(folderDrag))
        XCTAssertTrue(popContainer.performDragOperation(folderDrag))
        XCTAssertFalse(popOutController.isDropTargeted)
        XCTAssertEqual(state.sheetCoordinator.presentedSheet, .local(.checkFolder))
        XCTAssertEqual(state.sheetCoordinator.pendingCheckFolderPaths, [folderA])
        XCTAssertLessThan(mainWindow.orderedIndex, decoyWindow.orderedIndex)

        // While sheet is open, pop-out video window also rejects drags.
        XCTAssertEqual(popContainer.draggingEntered(folderDrag), [])
        XCTAssertFalse(popOutController.isDropTargeted)
        state.sheetCoordinator.dismissLocalSheet(bridge: bridge)
        try await waitUntil("checkFolder sheet dismissed after pop-out drop") {
            !state.hasOpenSheet && mainWindow.attachedSheet == nil
        }

        // While Settings is visible, pop-out rejects drags.
        settingsController.showWindow(relativeTo: mainWindow)
        XCTAssertEqual(popContainer.draggingEntered(folderDrag), [])
        XCTAssertFalse(popOutController.isDropTargeted)
        settingsController.closeWindow()

        // While editing, pop-out rejects drags.
        bridge.edit()
        try await waitUntil("editing active for pop-out gate check") {
            bridge.editing && !bridge.canStartScan
        }
        XCTAssertEqual(popContainer.draggingEntered(folderDrag), [])
        XCTAssertFalse(popOutController.isDropTargeted)
        bridge.cancelEdit()
        try await waitUntil("editing cleared for pop-out cleanup") {
            !bridge.editing && bridge.canStartScan
        }

        popOutController.popIn()
        state.isVideoOut = false
        bridge.quit()
        try await waitUntil("seeded bridge quit") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)
    }

    private func assertDropDestinationLifecycle(
        target: any NSDraggingDestination,
        handler: ScanDropHandler,
        destinationWindow: NSWindow?,
        ep01URL: URL,
        notesURL: URL,
        missingMkvURL: URL,
        folderAURL: URL,
        expectedPaths: [String]
    ) {
        @MainActor
        final class DropProbe {
            var allowDrop = true
            var targetedHistory: [Bool] = []
            var dropped: [[String]] = []
        }

        let probe = DropProbe()

        handler.canAcceptDrop = { probe.allowDrop }
        handler.onTargetedChange = { probe.targetedHistory.append($0) }
        handler.onDropPaths = { probe.dropped.append($0) }

        // 1. Plain text pasteboard is rejected
        let textDrag = FakeDraggingInfo(text: "not a file url", destinationWindow: destinationWindow)
        XCTAssertEqual(target.draggingEntered?(textDrag), [])
        XCTAssertFalse(handler.isTargeted)
        XCTAssertTrue(probe.dropped.isEmpty)

        // 2. Unsupported and missing URLs are rejected
        let invalidDrag = FakeDraggingInfo(urls: [notesURL, missingMkvURL], destinationWindow: destinationWindow)
        XCTAssertEqual(target.draggingEntered?(invalidDrag), [])
        XCTAssertFalse(handler.isTargeted)
        XCTAssertTrue(probe.dropped.isEmpty)

        // 3. Valid MKV toggles targeted state on enter and clears on exit / end
        let validMkvDrag = FakeDraggingInfo(urls: [ep01URL], destinationWindow: destinationWindow)
        XCTAssertEqual(target.draggingEntered?(validMkvDrag), .copy)
        XCTAssertTrue(handler.isTargeted)
        XCTAssertEqual(target.draggingUpdated?(validMkvDrag), .copy)
        XCTAssertEqual(probe.targetedHistory, [true])
        target.draggingExited?(nil)
        XCTAssertFalse(handler.isTargeted)
        XCTAssertTrue(probe.dropped.isEmpty)
        XCTAssertEqual(probe.targetedHistory, [true, false])

        XCTAssertEqual(target.draggingEntered?(validMkvDrag), .copy)
        XCTAssertTrue(handler.isTargeted)
        target.draggingEnded?(validMkvDrag)
        XCTAssertFalse(handler.isTargeted)
        XCTAssertEqual(probe.targetedHistory, [true, false, true, false])

        // 4. Valid hover then gate flips false mid-drag
        XCTAssertEqual(target.draggingEntered?(validMkvDrag), .copy)
        XCTAssertTrue(handler.isTargeted)
        probe.allowDrop = false
        XCTAssertEqual(target.draggingUpdated?(validMkvDrag), [])
        XCTAssertFalse(handler.isTargeted)
        XCTAssertEqual(target.prepareForDragOperation?(validMkvDrag), false)
        XCTAssertEqual(target.performDragOperation?(validMkvDrag), false)
        XCTAssertFalse(handler.isTargeted)
        XCTAssertTrue(probe.dropped.isEmpty)

        // 5. Gate true with mixed URLs filters, normalizes, and delivers in order
        probe.allowDrop = true
        let mixedDrag = FakeDraggingInfo(
            urls: [notesURL, ep01URL, folderAURL],
            destinationWindow: destinationWindow
        )
        XCTAssertEqual(target.draggingEntered?(mixedDrag), .copy)
        XCTAssertTrue(handler.isTargeted)
        XCTAssertEqual(target.prepareForDragOperation?(mixedDrag), true)
        XCTAssertEqual(target.performDragOperation?(mixedDrag), true)
        XCTAssertFalse(handler.isTargeted)
        XCTAssertEqual(probe.dropped, [expectedPaths])
    }

    private func findFirstSubview<T: NSView>(ofType type: T.Type, in view: NSView) -> T? {
        if let match = view as? T {
            return match
        }
        for subview in view.subviews {
            if let match = findFirstSubview(ofType: type, in: subview) {
                return match
            }
        }
        return nil
    }
}
