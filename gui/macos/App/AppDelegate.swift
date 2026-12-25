import AppKit
import Darwin
import SubcheckCore
import SwiftUI

/// Coordinates application launch, CLI/Finder arguments, window lifecycle, menu bar, `KeyRouter`, and shutdown.
@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate, NSWindowDelegate {
    struct UIHooks {
        var hasOpenSheet: () -> Bool = { false }
        var isSettingsKey: () -> Bool = { false }
        var isToolWindowKey: () -> Bool = { false }
        var pageRows: () -> Int = { 10 }
        var openCheckFolder: () -> Void = {}
        var openCheckFolderWithPaths: ([String]) -> Void = { _ in }
        var openReviewPicker: () -> Void = {}
        var openApplyDialog: () -> Void = {}
        var openSettings: () -> Void = {}
        var focusFindBox: () -> Void = {}
        var openEditWording: () -> Void = {}
        var acceptEditWording: () -> Void = {}
        var openCheckTiming: () -> Void = {}
        var openCheckAudioSync: () -> Void = {}
        var openPreviewRetime: () -> Void = {}
        var openExtractSubtitle: () -> Void = {}
        var openAsrModels: () -> Void = {}
        var openKeyboardShortcuts: () -> Void = {}
        var openLlmCosts: () -> Void = {}
        var openApplyCommands: () -> Void = {}
        var closeToolWindows: () -> Void = {}
        var closeAuxiliaryWindows: () -> Void = {}
    }

    private static let mainWindowMinContentSize = CGSize(width: 760, height: 480)

    private let launchNote: String?
    private var pendingOpenPaths: [String] = []
    private var uiHooks = UIHooks()
    private var sheetObservers: [any NSObjectProtocol] = []

    private(set) var settings: AppSettings!
    private(set) var geometryStore: WindowGeometryStore!
    private(set) var player: PlayerPort!
    private(set) var bridge: SessionBridge!
    private(set) var metalVideoView: MetalVideoView!
    private(set) var mpvBackend: LibMpvBackend!
    private(set) var popOutController: PopOutVideoWindowController!
    private(set) var settingsWindowController: SettingsWindowController!
    private(set) var timingReportShell: ReportWindowShell!
    private(set) var audioReportShell: ReportWindowShell!
    private(set) var retimeReportShell: ReportWindowShell!
    private(set) var toolVideoPlayer: PlayerPort!
    private(set) var toolVideoBridge: ToolVideoBridge!
    private(set) var toolVideoWindowController: ToolVideoWindowController!
    private(set) var mainWindow: NSWindow!
    private(set) var menuBar: AppMenuBar!
    private(set) var keyRouter: KeyRouter!

    private(set) var isVideoOut = false {
        didSet {
            mainWindowState.isVideoOut = isVideoOut
        }
    }
    private(set) var mainWindowState = MainWindowState()
    private(set) var findBoxCoordinator = FindBoxCoordinator()
    private(set) var exitCode: Int32 = 0
    private var isTerminating = false
    private var allowsImmediateTermination = false
    private var suppressGeometrySave = false
    private var didCallFinish = false
    private var wasEditing = false
    private var lastBroughtForwardSheet: PresentedSheet?

    init(launchNote: String? = nil) {
        self.launchNote = launchNote
        super.init()
    }

    /// Parses CLI selector arguments, stripping Finder/LaunchServices `-psn_*` and Xcode debug flags.
    static func parseSelector(arguments: [String]) -> [String] {
        var selector: [String] = []
        var skipNext = false
        for arg in arguments.dropFirst() {
            if skipNext {
                skipNext = false
                continue
            }
            if arg.hasPrefix("-psn_") {
                continue
            }
            if arg == "-NSDocumentRevisionsDebugMode" {
                skipNext = true
                continue
            }
            selector.append(arg)
        }
        return selector
    }

    func updateUIHooks(_ hooks: UIHooks) {
        uiHooks = hooks
        menuBar?.updateHooks(makeMenuHooks())
        keyRouter?.updateEnvironment(makeKeyRouterEnvironment())
        syncKeysToReview()
    }

    // MARK: - NSApplicationDelegate

    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.setActivationPolicy(.regular)
        // Before any window exists: with "Prefer tabs when opening documents" set to Always, the
        // system would open the popped-out video or a report as a tab of the main window, and
        // each is placed, sized and closed here as a window of its own.
        NSWindow.allowsAutomaticWindowTabbing = false

        let cliSelector = Self.parseSelector(arguments: CommandLine.arguments)
        let initialSelector = cliSelector.isEmpty ? pendingOpenPaths : cliSelector
        pendingOpenPaths.removeAll()

        let settings = AppSettings()
        let geometryStore = WindowGeometryStore()
        let player = PlayerPort(
            settle: .seconds(1),
            answer: .seconds(2),
            ready: .seconds(10),
            onReport: { _ in }
        )
        let bridge = SessionBridge(
            selector: initialSelector,
            player: player,
            settings: settings,
            quitWait: .seconds(10),
            onStdout: { text in
                fputs(text, stdout)
            },
            onStderr: { text in
                fputs(text, stderr)
            },
            onFinished: { [weak self] status in
                self?.handleSessionFinished(status: status)
            }
        )
        if let launchNote, !launchNote.isEmpty {
            bridge.setLaunchNote(launchNote)
        }

        let metalVideoView = MetalVideoView(frame: .zero)
        let mpvBackend = LibMpvBackend(videoView: metalVideoView)
        player.attach(mpvBackend)

        let popOutControlBar = PopOutControlBarView.makeHostingView(
            bridge: bridge,
            settings: settings,
            state: mainWindowState,
            onPopIn: { [weak self] in
                self?.popInVideo()
            }
        )
        let popOutOverlay = PopOutVideoOverlayView.makeHostingView(
            bridge: bridge,
            settings: settings
        )

        let popOutController = PopOutVideoWindowController(
            videoView: metalVideoView,
            geometryStore: geometryStore,
            isEditing: { [weak bridge] in
                bridge?.editing ?? false
            },
            controlBarView: popOutControlBar,
            overlayView: popOutOverlay,
            onPopIn: { [weak self] in
                self?.isVideoOut = false
            },
            canAcceptDrop: { [weak self] in
                self?.canAcceptScanDrop() ?? false
            },
            windowTextSize: { [weak settings] in
                settings?.windowTextSize
            },
            onPathsDropped: { [weak self] paths in
                self?.uiHooks.openCheckFolderWithPaths(paths)
            }
        )

        self.settings = settings
        self.geometryStore = geometryStore
        self.player = player
        self.bridge = bridge
        self.metalVideoView = metalVideoView
        self.mpvBackend = mpvBackend
        self.popOutController = popOutController
        self.settingsWindowController = SettingsWindowController(settings: settings, bridge: bridge)

        let toolVideoPlayer = PlayerPort(
            settle: .seconds(1),
            answer: .seconds(2),
            ready: .seconds(10),
            onReport: { _ in }
        )
        let toolVideoBridge = ToolVideoBridge(player: toolVideoPlayer)
        let toolVideoWindowController = ToolVideoWindowController(
            bridge: toolVideoBridge,
            settings: settings,
            geometryStore: geometryStore
        )
        self.toolVideoPlayer = toolVideoPlayer
        self.toolVideoBridge = toolVideoBridge
        self.toolVideoWindowController = toolVideoWindowController

        let openToolVideoHandler: @MainActor (ToolVideoRequest) -> Void = { [weak self] request in
            self?.openToolVideo(request)
        }
        self.timingReportShell = TimingReportWindow.makeShell(
            settings: settings,
            geometryStore: geometryStore,
            onShowInVideo: openToolVideoHandler
        )
        self.audioReportShell = AudioReportWindow.makeShell(
            settings: settings,
            geometryStore: geometryStore,
            onShowInVideo: openToolVideoHandler
        )
        self.retimeReportShell = RetimeReportWindow.makeShell(
            settings: settings,
            geometryStore: geometryStore,
            onShowInVideo: openToolVideoHandler
        )
        updatePopOutMinimumSize()

        let mainWindow = buildMainWindow(
            geometryStore: geometryStore,
            bridge: bridge,
            settings: settings,
            metalVideoView: metalVideoView
        )
        self.mainWindow = mainWindow

        uiHooks.hasOpenSheet = { [weak self] in
            self?.mainWindowState.hasOpenSheet ?? false
        }
        uiHooks.isSettingsKey = { [weak self] in
            self?.settingsWindowController?.isKeyWindow ?? false
        }
        uiHooks.isToolWindowKey = { [weak self] in
            (self?.allToolShells.contains(where: \.isKeyWindow) ?? false)
                || (self?.toolVideoWindowController?.isKeyWindow ?? false)
        }
        uiHooks.openCheckFolder = { [weak self] in
            self?.presentLocalSheet(.checkFolder)
        }
        uiHooks.openCheckFolderWithPaths = { [weak self] paths in
            self?.presentCheckFolder(initialPaths: paths)
        }
        uiHooks.openReviewPicker = { [weak self] in
            self?.presentLocalSheet(.openReview)
        }
        uiHooks.openApplyDialog = { [weak self] in
            self?.presentLocalSheet(.applyFixes)
        }
        uiHooks.openApplyCommands = { [weak self] in
            self?.presentLocalSheet(.applyCommands)
        }
        uiHooks.openCheckTiming = { [weak self] in
            self?.openToolWindow(self?.timingReportShell)
        }
        uiHooks.openCheckAudioSync = { [weak self] in
            self?.openToolWindow(self?.audioReportShell)
        }
        uiHooks.openPreviewRetime = { [weak self] in
            self?.openToolWindow(self?.retimeReportShell)
        }
        uiHooks.openExtractSubtitle = { [weak self] in
            self?.presentLocalSheet(.extractSubtitle)
        }
        uiHooks.openAsrModels = { [weak self] in
            self?.presentLocalSheet(.asrModels)
        }
        uiHooks.openKeyboardShortcuts = { [weak self] in
            self?.presentLocalSheet(.shortcuts)
        }
        uiHooks.openLlmCosts = { [weak self] in
            self?.presentLocalSheet(.llmCosts)
        }
        uiHooks.openSettings = { [weak self] in
            self?.openSettingsWindow()
        }
        uiHooks.openEditWording = { [weak self, weak bridge] in
            self?.mainWindowState.externalEditRequestCount += 1
            bridge?.edit()
        }
        uiHooks.acceptEditWording = { [weak self] in
            self?.mainWindowState.acceptEditRequestCount += 1
        }
        uiHooks.pageRows = { [weak self] in
            self?.mainWindowState.pageRows ?? 10
        }
        uiHooks.closeToolWindows = { [weak self] in
            self?.closeAllToolWindows()
        }
        uiHooks.closeAuxiliaryWindows = { [weak self] in
            self?.closeAuxiliaryWindows()
        }

        let menuBar = AppMenuBar(bridge: bridge, settings: settings, hooks: makeMenuHooks())
        self.menuBar = menuBar
        NSApp.mainMenu = menuBar.mainMenu
        NSApp.servicesMenu = menuBar.servicesMenu
        NSApp.windowsMenu = menuBar.windowMenu
        NSApp.helpMenu = menuBar.helpMenu

        let keyRouter = KeyRouter(environment: makeKeyRouterEnvironment())
        self.keyRouter = keyRouter
        keyRouter.install()

        installSheetObservers()
        observeBridgeAndPlayer()
        syncObservedState()

        bridge.start()
        mainWindow.makeKeyAndOrderFront(nil)
        NSApp.activate()
    }

    func application(_ sender: NSApplication, open urls: [URL]) {
        let paths = urls
            .filter(\.isFileURL)
            .map(\.path)
            .filter { !$0.isEmpty }
        guard !paths.isEmpty, !isTerminating else {
            return
        }
        guard let bridge else {
            pendingOpenPaths.append(contentsOf: paths)
            return
        }
        guard bridge.fatalText.isEmpty, !bridge.editing, !bridge.jobRunning, !hasOpenSheet() else {
            return
        }
        bridge.openView(paths)
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        if allowsImmediateTermination {
            return .terminateNow
        }
        bridge?.quit()
        return bridge == nil ? .terminateNow : .terminateCancel
    }

    func applicationWillTerminate(_ notification: Notification) {
        persistWindowGeometryAndSettings()
        closeAllToolWindows()
        removeSheetObservers()
        keyRouter?.uninstall()
        toolVideoWindowController?.shutdown()
        toolVideoWindowController = nil
        toolVideoBridge = nil
        toolVideoPlayer = nil
        mpvBackend?.shutdown()
        bridge = nil
        player = nil
        callFFIFinishOnce()
    }

    // MARK: - NSWindowDelegate

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        guard sender === mainWindow else {
            return true
        }
        if allowsImmediateTermination {
            return true
        }
        bridge?.quit()
        return bridge == nil
    }

    func windowDidResize(_ notification: Notification) {
        saveMainFrameIfEligible(notification.object as? NSWindow)
    }

    func windowDidMove(_ notification: Notification) {
        saveMainFrameIfEligible(notification.object as? NSWindow)
    }

    // MARK: - Pop Out / Pop In

    func popOutVideo() {
        guard let bridge, bridge.hasReview, bridge.fatalText.isEmpty, !isVideoOut else {
            return
        }
        isVideoOut = true
        popOutController.popOut(from: mainWindow)
        popOutController.updateTitle(episodeLabel: bridge.videoLabel, isShowingVideo: player.isShowingVideo)
    }

    func popInVideo() {
        guard isVideoOut else {
            return
        }
        popOutController.popIn()
        isVideoOut = false
    }

    // MARK: - Key Action Dispatch

    private func handleKeyAction(_ action: KeyAction) -> Bool {
        guard let bridge, !isTerminating else {
            return false
        }
        if !bridge.fatalText.isEmpty {
            guard action == .quit else {
                return false
            }
            bridge.quit()
            return true
        }
        switch action {
        case .nextFinding:
            guard bridge.hasReview else { return true }
            bridge.move(by: 1)
            return true
        case .previousFinding:
            guard bridge.hasReview else { return true }
            bridge.move(by: -1)
            return true
        case .firstFinding:
            guard bridge.hasReview else { return true }
            bridge.select(index: 0)
            return true
        case .lastFinding:
            guard bridge.hasReview else { return true }
            let count = bridge.findings.rows.count
            if count > 0 {
                bridge.select(index: count - 1)
            }
            return true
        case .pageUp:
            guard bridge.hasReview else { return true }
            let step = max(1, uiHooks.pageRows())
            bridge.move(by: -step)
            return true
        case .pageDown:
            guard bridge.hasReview else { return true }
            let step = max(1, uiHooks.pageRows())
            bridge.move(by: step)
            return true
        case .nextEpisode:
            guard bridge.hasReview else { return true }
            bridge.nextEpisode()
            return true
        case .previousEpisode:
            guard bridge.hasReview else { return true }
            bridge.previousEpisode()
            return true
        case .toggleExpand:
            guard bridge.hasReview, !bridge.showingEpisode, bridge.canExpand else {
                return false
            }
            bridge.toggle()
            return true
        case .cycleFilter:
            guard bridge.hasReview else { return true }
            bridge.cycleFilter()
            return true

        case .accept:
            guard bridge.canDecide else { return true }
            bridge.accept()
            return true
        case .reject:
            guard bridge.canDecide else { return true }
            bridge.reject()
            return true
        case .edit:
            guard bridge.canDecide, bridge.canEdit else { return true }
            uiHooks.openEditWording()
            return true
        case .previewLineBreak:
            guard bridge.canDecide, bridge.canPreviewLineBreak else { return true }
            bridge.previewLineBreak()
            return true
        case .clear:
            guard bridge.canDecide else { return true }
            bridge.clear()
            return true
        case .undo:
            guard bridge.hasReview, !bridge.editing else { return true }
            bridge.undo()
            return true

        case .play:
            guard bridge.hasReview, !bridge.showingEpisode else { return true }
            bridge.play()
            return true
        case .playPause:
            guard bridge.canPlayPause else { return false }
            bridge.playPause()
            return true
        case .seekBack5:
            guard bridge.hasReview else { return true }
            bridge.seek(seconds: -5)
            return true
        case .seekForward5:
            guard bridge.hasReview else { return true }
            bridge.seek(seconds: 5)
            return true
        case .seekBack1:
            guard bridge.hasReview else { return true }
            bridge.seek(seconds: -1)
            return true
        case .seekForward1:
            guard bridge.hasReview else { return true }
            bridge.seek(seconds: 1)
            return true
        case .previousFrame:
            guard bridge.hasReview else { return true }
            bridge.previousFrame()
            return true
        case .nextFrame:
            guard bridge.hasReview else { return true }
            bridge.nextFrame()
            return true
        case .closeVideo:
            guard bridge.hasReview else { return true }
            bridge.closePlayer()
            return true
        case .popInVideo:
            guard isVideoOut else { return false }
            popInVideo()
            return true

        case .switchView:
            guard bridge.hasReview else { return true }
            bridge.switchView()
            return true
        case .recheckCurrent:
            guard bridge.canRecheck else { return true }
            bridge.recheckCurrent()
            return true
        case .openApply:
            guard bridge.canOpenApply else { return true }
            uiHooks.openApplyDialog()
            return true
        case .previewFixes:
            guard bridge.canApply else { return true }
            bridge.previewFixes(karaoke: settings.applyKaraoke)
            return true
        case .quit:
            bridge.quit()
            return true
        case .showShortcuts:
            uiHooks.openKeyboardShortcuts()
            return true
        }
    }

    // MARK: - Shutdown & Hung-Mount Teardown

    private func handleSessionFinished(status: Int32) {
        guard !isTerminating else {
            return
        }
        isTerminating = true
        uiHooks.closeAuxiliaryWindows()

        let keepSettings: () -> Void = { [weak self] in
            MainActor.assumeIsolated {
                self?.persistWindowGeometryAndSettings()
            }
        }
        let hideWindows: () -> Void = { [weak self] in
            MainActor.assumeIsolated {
                self?.hideAllWindows()
            }
        }
        let exitNormal: (Int32) -> Void = { [weak self] code in
            MainActor.assumeIsolated {
                self?.finishNormally(exitCode: code)
            }
        }
        let exitHard: (Int32) -> Void = { code in
            fflush(stdout)
            fflush(stderr)
            SubcheckCore.finish()
            Darwin._exit(code)
        }

        toolVideoWindowController?.releasePlayer()

        var playersToWait: [PlayerPort] = []
        if let player {
            playersToWait.append(player)
        }
        // Only await the dedicated tool player if a preview opened it and attached a backend.
        if toolVideoWindowController?.hasInitializedPlayer == true, let toolVideoPlayer {
            playersToWait.append(toolVideoPlayer)
        }

        endWindows(
            players: playersToWait,
            grace: .milliseconds(200),
            total: .seconds(2),
            status: status,
            keepSettings: keepSettings,
            hideWindows: hideWindows,
            exitNormal: exitNormal,
            exitHard: exitHard
        )
    }

    private func finishNormally(exitCode: Int32) {
        self.exitCode = exitCode
        allowsImmediateTermination = true
        persistWindowGeometryAndSettings()
        hideAllWindows()
        removeSheetObservers()
        keyRouter?.uninstall()
        toolVideoWindowController?.shutdown()
        toolVideoWindowController = nil
        toolVideoBridge = nil
        toolVideoPlayer = nil
        mpvBackend?.shutdown()
        bridge = nil
        player = nil
        callFFIFinishOnce()

        if NSApp.isRunning {
            NSApp.stop(nil)
            if let event = NSEvent.otherEvent(
                with: .applicationDefined,
                location: .zero,
                modifierFlags: [],
                timestamp: 0,
                windowNumber: 0,
                context: nil,
                subtype: 0,
                data1: 0,
                data2: 0
            ) {
                NSApp.postEvent(event, atStart: true)
            }
        }
    }

    private func callFFIFinishOnce() {
        guard !didCallFinish else {
            return
        }
        didCallFinish = true
        SubcheckCore.finish()
    }

    private func persistWindowGeometryAndSettings() {
        suppressGeometrySave = true
        defer { suppressGeometrySave = false }

        if let mainWindow, mainWindow.isVisible, !mainWindow.isMiniaturized {
            geometryStore?.saveFrame(mainWindow.frame, for: .main)
        }
        if isVideoOut, let popWindow = popOutController?.window, popWindow.isVisible, !popWindow.isMiniaturized {
            geometryStore?.saveFrame(popWindow.frame, for: .video)
        }
        for shell in allToolShells {
            shell.saveFrameIfVisible()
        }
        toolVideoWindowController?.saveFrameIfVisible()
        settings?.keep()
    }

    private func hideAllWindows() {
        suppressGeometrySave = true
        defer { suppressGeometrySave = false }

        popOutController?.hideWindow()
        isVideoOut = false
        uiHooks.closeAuxiliaryWindows()
        for window in NSApp.windows {
            window.orderOut(nil)
        }
    }

    // MARK: - Window & Hooks Construction

    private func buildMainWindow(
        geometryStore: WindowGeometryStore,
        bridge: SessionBridge,
        settings: AppSettings,
        metalVideoView: MetalVideoView
    ) -> NSWindow {
        let detailsLeastWidth = DetailsPanelMetrics.leastWidth(windowTextSize: settings.windowTextSize)
        let rootView = MainWindowView(
            bridge: bridge,
            settings: settings,
            geometryStore: geometryStore,
            state: mainWindowState,
            findBoxCoordinator: findBoxCoordinator,
            launchNote: launchNote,
            onOpenCheckFolder: { [weak self] in
                self?.uiHooks.openCheckFolder()
            },
            onOpenEditWording: { [weak self] in
                self?.uiHooks.openEditWording()
            },
            onViewCommands: { [weak self] in
                self?.uiHooks.openApplyCommands()
            },
            onBeforeFatalAlert: { [weak self] in
                self?.prepareForFatalAlert()
            },
            detailsContent: { [weak self, state = mainWindowState] in
                DetailsPanelView(
                    bridge: bridge,
                    settings: settings,
                    metalVideoView: metalVideoView,
                    state: state,
                    onPopOut: {
                        self?.popOutVideo()
                    },
                    onOpenEditWording: {
                        self?.uiHooks.openEditWording()
                    }
                )
            }
        )
        let hostingController = NSHostingController(rootView: rootView)
        hostingController.sizingOptions = []

        let initialMinSize = mainWindowMinContentSize(detailsLeastWidth: detailsLeastWidth)
        let window = ScanDropWindow(
            contentRect: NSRect(origin: .zero, size: WindowGeometryStore.defaultMainSize),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        window.title = bridge.title
        window.titleVisibility = .hidden
        window.toolbarStyle = .unified
        window.isReleasedWhenClosed = false
        window.contentMinSize = initialMinSize
        window.contentViewController = hostingController
        window.dropHandler.canAcceptDrop = { [weak self] in
            self?.canAcceptScanDrop() ?? false
        }
        window.dropHandler.onTargetedChange = { [weak self] targeted in
            self?.mainWindowState.isDropTargeted = targeted
        }
        window.dropHandler.onDropPaths = { [weak self] paths in
            self?.uiHooks.openCheckFolderWithPaths(paths)
        }

        let minFrameSize = window.frameRect(
            forContentRect: NSRect(origin: .zero, size: initialMinSize)
        ).size
        let restoredFrame = geometryStore.restoreFrame(
            for: .main,
            defaultSize: WindowGeometryStore.defaultMainSize,
            minimumSize: minFrameSize
        )
        window.setFrame(restoredFrame, display: false)
        window.delegate = self
        return window
    }

    private func makeMenuHooks() -> AppMenuBar.Hooks {
        AppMenuBar.Hooks(
            mainWindow: { [weak self] in self?.mainWindow },
            popOutWindow: { [weak self] in self?.popOutController?.window },
            isVideoOut: { [weak self] in self?.isVideoOut ?? false },
            hasOpenSheet: { [weak self] in self?.hasOpenSheet() ?? false },
            isSettingsKey: { [weak self] in self?.uiHooks.isSettingsKey() ?? false },
            isToolWindowKey: { [weak self] in self?.uiHooks.isToolWindowKey() ?? false },
            isToolVideoKey: { [weak self] in self?.toolVideoWindowController?.isKeyWindow ?? false },
            toolVideoHasFile: { [weak self] in self?.toolVideoBridge?.hasFile ?? false },
            openCheckFolder: { [weak self] in self?.uiHooks.openCheckFolder() },
            openReviewPicker: { [weak self] in self?.uiHooks.openReviewPicker() },
            openApplyDialog: { [weak self] in self?.uiHooks.openApplyDialog() },
            openSettings: { [weak self] in self?.uiHooks.openSettings() },
            focusFindBox: { [weak self] in
                self?.findBoxCoordinator.focus()
                self?.uiHooks.focusFindBox()
            },
            popOutVideo: { [weak self] in self?.popOutVideo() },
            popInVideo: { [weak self] in self?.popInVideo() },
            toolVideoPlayPause: { [weak self] in self?.toolVideoBridge?.togglePlayPause() },
            toolVideoSeek: { [weak self] seconds in self?.toolVideoBridge?.seek(by: seconds) },
            toolVideoStepFrame: { [weak self] delta in self?.toolVideoBridge?.stepFrame(delta) },
            toolVideoClose: { [weak self] in self?.toolVideoWindowController?.performCloseWindow() },
            openEditWording: { [weak self] in self?.uiHooks.openEditWording() },
            acceptEditWording: { [weak self] in self?.uiHooks.acceptEditWording() },
            openCheckTiming: { [weak self] in self?.uiHooks.openCheckTiming() },
            openCheckAudioSync: { [weak self] in self?.uiHooks.openCheckAudioSync() },
            openPreviewRetime: { [weak self] in self?.uiHooks.openPreviewRetime() },
            openExtractSubtitle: { [weak self] in self?.uiHooks.openExtractSubtitle() },
            openAsrModels: { [weak self] in self?.uiHooks.openAsrModels() },
            openKeyboardShortcuts: { [weak self] in self?.uiHooks.openKeyboardShortcuts() },
            openLlmCosts: { [weak self] in self?.uiHooks.openLlmCosts() }
        )
    }

    private func makeKeyRouterEnvironment() -> KeyRouter.Environment {
        KeyRouter.Environment(
            mainWindow: { [weak self] in self?.mainWindow },
            popOutWindow: { [weak self] in self?.popOutController?.window },
            isPopOutActive: { [weak self] in self?.isVideoOut ?? false },
            isEditingText: { [weak self] in
                guard let self else { return false }
                if self.findBoxCoordinator.isFocused {
                    return true
                }
                guard let bridge = self.bridge else { return false }
                return bridge.editing && !bridge.showingEpisode
            },
            hasOpenSheet: { [weak self] in self?.hasOpenSheet() ?? false },
            onAction: { [weak self] action in
                self?.handleKeyAction(action) ?? false
            }
        )
    }

    private func hasOpenSheet() -> Bool {
        if mainWindowState.hasOpenSheet || uiHooks.hasOpenSheet() {
            return true
        }
        if !(bridge?.fatalText.isEmpty ?? true) {
            return true
        }
        let keyWindow = NSApp.keyWindow
        if (mainWindow?.attachedSheet != nil)
            || (keyWindow?.attachedSheet != nil)
            || (keyWindow?.sheetParent != nil)
            || (NSApp.modalWindow != nil)
        {
            return true
        }
        return NSApp.windows.contains { window in
            window.isVisible && (window.attachedSheet != nil || window.sheetParent != nil)
        }
    }

    private func canAcceptScanDrop() -> Bool {
        !isTerminating
            && (bridge?.canStartScan ?? false)
            && !hasOpenSheet()
            && !(settingsWindowController?.isVisible ?? false)
    }

    private func presentCheckFolder(initialPaths: [String]) {
        guard let bridge,
              canAcceptScanDrop(),
              !initialPaths.isEmpty
        else {
            return
        }
        mainWindow.makeKeyAndOrderFront(nil)
        NSApp.activate()
        mainWindowState.sheetCoordinator.openCheckFolder(initialPaths: initialPaths, bridge: bridge)
        syncKeysToReview()
    }

    private func presentLocalSheet(_ kind: LocalSheetKind) {
        guard let bridge,
              bridge.fatalText.isEmpty,
              !hasOpenSheet(),
              !(settingsWindowController?.isKeyWindow ?? false)
        else {
            return
        }
        switch kind {
        case .checkFolder:
            guard bridge.canStartScan else { return }
        case .openReview:
            guard !bridge.editing && !bridge.jobRunning else { return }
        case .applyFixes:
            guard bridge.canOpenApply else { return }
        case .applyCommands:
            guard !bridge.applyCommands.isEmpty else { return }
        case .extractSubtitle:
            guard !bridge.editing else { return }
        case .asrModels, .shortcuts, .llmCosts:
            break
        }
        if isVideoOut || !mainWindow.isKeyWindow {
            mainWindow.makeKeyAndOrderFront(nil)
        }
        mainWindowState.sheetCoordinator.openLocalSheet(kind, bridge: bridge)
        syncKeysToReview()
    }

    private func openSettingsWindow() {
        guard let bridge, bridge.fatalText.isEmpty, !hasOpenSheet() else {
            return
        }
        settingsWindowController?.showWindow(relativeTo: mainWindow)
    }

    private var allToolShells: [ReportWindowShell] {
        [timingReportShell, audioReportShell, retimeReportShell].compactMap { $0 }
    }

    private func openToolWindow(_ shell: ReportWindowShell?) {
        guard let bridge,
              bridge.fatalText.isEmpty,
              !hasOpenSheet(),
              !(settingsWindowController?.isKeyWindow ?? false)
        else {
            return
        }
        shell?.openTool(reviewPaths: bridge.currentReviewPaths(), relativeTo: mainWindow)
    }

    private func openToolVideo(_ request: ToolVideoRequest) {
        guard !isTerminating,
              bridge?.fatalText.isEmpty == true,
              !hasOpenSheet()
        else {
            return
        }
        toolVideoWindowController?.openPreview(request, relativeTo: mainWindow)
    }

    private func closeAllToolWindows() {
        for shell in allToolShells {
            shell.closeTool()
        }
        toolVideoWindowController?.closeTool()
    }

    private func closeAuxiliaryWindows() {
        settingsWindowController?.closeWindow()
        uiHooks.closeToolWindows()
        if let bridge {
            mainWindowState.sheetCoordinator.closeAll(bridge: bridge)
        }
    }

    private func prepareForFatalAlert() {
        closeAuxiliaryWindows()
        if isVideoOut {
            popOutController?.hideWindow()
            isVideoOut = false
            mainWindow?.makeKeyAndOrderFront(nil)
        }
        syncKeysToReview()
    }

    private func installSheetObservers() {
        guard sheetObservers.isEmpty else {
            return
        }
        let center = NotificationCenter.default
        let beginObserver = center.addObserver(
            forName: NSWindow.willBeginSheetNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.syncKeysToReview()
            }
        }
        let endObserver = center.addObserver(
            forName: NSWindow.didEndSheetNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.syncKeysToReview()
            }
        }
        sheetObservers = [beginObserver, endObserver]
    }

    private func removeSheetObservers() {
        let center = NotificationCenter.default
        for observer in sheetObservers {
            center.removeObserver(observer)
        }
        sheetObservers.removeAll()
    }

    private func saveMainFrameIfEligible(_ window: NSWindow?) {
        guard !suppressGeometrySave,
              !isTerminating,
              let mainWindow,
              window === mainWindow,
              mainWindow.isVisible,
              !mainWindow.isMiniaturized
        else {
            return
        }
        geometryStore?.saveFrame(mainWindow.frame, for: .main)
    }

    private func observeBridgeAndPlayer() {
        guard let bridge, let player, !isTerminating else {
            return
        }
        withObservationTracking {
            _ = bridge.title
            _ = bridge.videoLabel
            _ = bridge.hasReview
            _ = bridge.fatalText
            _ = bridge.editing
            _ = bridge.activeQuestion
            _ = bridge.lineBreakPreview
            _ = player.isShowingVideo
            _ = settings?.windowTextSize
            _ = mainWindowState.hasOpenSheet
        } onChange: { [weak self] in
            Task { @MainActor [weak self] in
                guard let self, !self.isTerminating else {
                    return
                }
                self.syncObservedState()
                self.observeBridgeAndPlayer()
            }
        }
    }

    private func syncObservedState() {
        guard let bridge, let player else {
            return
        }
        if mainWindow.title != bridge.title {
            mainWindow.title = bridge.title
        }
        popOutController.updateTitle(
            episodeLabel: bridge.videoLabel,
            isShowingVideo: player.isShowingVideo
        )
        updatePopOutMinimumSize()
        let detailsLeastWidth = DetailsPanelMetrics.leastWidth(windowTextSize: settings?.windowTextSize)
        let nextMinSize = mainWindowMinContentSize(detailsLeastWidth: detailsLeastWidth)
        if mainWindow.contentMinSize != nextMinSize {
            mainWindow.contentMinSize = nextMinSize
        }
        if !bridge.fatalText.isEmpty {
            closeAuxiliaryWindows()
        }
        if (!bridge.hasReview || !bridge.fatalText.isEmpty) && isVideoOut {
            let wasOut = isVideoOut
            popOutController.hideWindow()
            isVideoOut = false
            if !bridge.fatalText.isEmpty && wasOut {
                mainWindow.makeKeyAndOrderFront(nil)
            }
        }
        if bridge.editing && !wasEditing && isVideoOut {
            popOutController.returnActivationIfEditing()
        }
        wasEditing = bridge.editing
        mainWindowState.sheetCoordinator.reconcile(with: bridge)
        let currentSheet = mainWindowState.sheetCoordinator.presentedSheet
        if MainSheetCoordinator.shouldBringMainWindowForward(
            previousSheet: lastBroughtForwardSheet,
            currentSheet: currentSheet,
            isVideoOut: isVideoOut,
            isMainWindowKey: mainWindow.isKeyWindow
        ) {
            mainWindow.makeKeyAndOrderFront(nil)
        }
        lastBroughtForwardSheet = currentSheet
        syncKeysToReview()
    }

    private func mainWindowMinContentSize(detailsLeastWidth: CGFloat) -> CGSize {
        let minWidth = max(Self.mainWindowMinContentSize.width, 160 + 260 + ceil(detailsLeastWidth) + 2)
        return CGSize(width: minWidth, height: Self.mainWindowMinContentSize.height)
    }

    private func updatePopOutMinimumSize() {
        let windowTextSize = settings?.windowTextSize
        let barMetrics = ControlBarMetrics.measure(
            windowTextSize: windowTextSize,
            isPoppedOut: true,
            embedded: false
        )
        let minWidth = max(barMetrics.leastWidth, 320)
        let minBarHeight = barMetrics.height(atWidth: minWidth)
        popOutController?.updateMinimumSize(minWidth: minWidth, minBarHeight: minBarHeight)
    }

    private func syncKeysToReview() {
        let next = !hasOpenSheet() && (bridge?.fatalText.isEmpty ?? true)
        if mainWindowState.keysToReview != next {
            mainWindowState.keysToReview = next
        }
    }
}
