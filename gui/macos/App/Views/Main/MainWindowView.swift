import AppKit
import Observation
import SubcheckCore
import SwiftUI
import UniformTypeIdentifiers

/// Local modal sheets presented from menus, toolbar, sidebar, or status bar actions.
enum LocalSheetKind: String, Identifiable, Equatable, Sendable {
    case checkFolder
    case openReview
    case applyFixes
    case applyCommands
    case extractSubtitle
    case asrModels
    case shortcuts
    case llmCosts

    var id: String { rawValue }
}

/// Unified sheet identity ensuring at most one SwiftUI sheet is active on `MainWindowView`.
enum PresentedSheet: Identifiable, Equatable, Sendable {
    case local(LocalSheetKind)
    case question(id: Int)
    case lineBreak(id: UInt64)

    var id: String {
        switch self {
        case let .local(kind): "local-\(kind.rawValue)"
        case let .question(id): "question-\(id)"
        case let .lineBreak(id): "linebreak-\(id)"
        }
    }
}

/// Coordinates modal sheets, file pickers, and fatal alert presentation across `MainWindowView` and `AppDelegate`.
@MainActor
@Observable
final class MainSheetCoordinator {
    private(set) var activeLocalSheet: LocalSheetKind?
    private(set) var pendingCheckFolderPaths: [String] = []
    private(set) var activeQuestion: ActiveQuestion?
    private(set) var activeLineBreak: LineBreakPreviewState?
    var presentedSheet: PresentedSheet?
    private(set) var openFilePanelCount: Int = 0
    private(set) var isFatalPresented: Bool = false

    @ObservationIgnored private weak var activeFilePanel: NSSavePanel?
    @ObservationIgnored private var offeredQuestionId: Int?
    @ObservationIgnored private var dismissedQuestionId: Int?
    @ObservationIgnored private var offeredLineBreakId: UInt64?
    @ObservationIgnored private var dismissedLineBreakId: UInt64?

    var hasOpenSheet: Bool {
        activeLocalSheet != nil
            || presentedSheet != nil
            || openFilePanelCount > 0
            || isFatalPresented
    }

    func openLocalSheet(_ kind: LocalSheetKind, bridge: SessionBridge) {
        guard bridge.fatalText.isEmpty, !hasOpenSheet else {
            return
        }
        if !pendingCheckFolderPaths.isEmpty {
            pendingCheckFolderPaths = []
        }
        if activeLocalSheet != kind {
            activeLocalSheet = kind
        }
        reconcile(with: bridge)
    }

    func openCheckFolder(initialPaths: [String], bridge: SessionBridge) {
        guard bridge.fatalText.isEmpty, !hasOpenSheet else {
            return
        }
        pendingCheckFolderPaths = initialPaths
        activeLocalSheet = .checkFolder
        reconcile(with: bridge)
    }

    func dismissLocalSheet(bridge: SessionBridge) {
        if !pendingCheckFolderPaths.isEmpty {
            pendingCheckFolderPaths = []
        }
        if activeLocalSheet != nil {
            activeLocalSheet = nil
        }
        reconcile(with: bridge)
    }

    func reconcile(with bridge: SessionBridge) {
        if !bridge.fatalText.isEmpty {
            offeredQuestionId = nil
            offeredLineBreakId = nil
            if !pendingCheckFolderPaths.isEmpty {
                pendingCheckFolderPaths = []
            }
            if activeLocalSheet != nil {
                activeLocalSheet = nil
            }
            if activeQuestion != nil {
                activeQuestion = nil
            }
            if activeLineBreak != nil {
                activeLineBreak = nil
            }
            if presentedSheet != nil {
                presentedSheet = nil
            }
            cancelActiveFilePanel()
            if !isFatalPresented {
                isFatalPresented = true
            }
            return
        }

        if isFatalPresented {
            isFatalPresented = false
        }
        if bridge.activeQuestion == nil {
            dismissedQuestionId = nil
        }
        if bridge.lineBreakPreview == nil {
            dismissedLineBreakId = nil
        }

        if let activeLocalSheet {
            offeredQuestionId = nil
            offeredLineBreakId = nil
            if activeQuestion != nil {
                activeQuestion = nil
            }
            if activeLineBreak != nil {
                activeLineBreak = nil
            }
            let target = PresentedSheet.local(activeLocalSheet)
            if presentedSheet != target {
                presentedSheet = target
            }
            return
        }

        if let question = bridge.activeQuestion, question.id != dismissedQuestionId {
            offeredLineBreakId = nil
            if activeLineBreak != nil {
                activeLineBreak = nil
            }
            if activeQuestion != question {
                activeQuestion = question
            }
            offeredQuestionId = question.id
            let target = PresentedSheet.question(id: question.id)
            if presentedSheet != target {
                presentedSheet = target
            }
            return
        }

        if let preview = bridge.lineBreakPreview, preview.id != dismissedLineBreakId {
            offeredQuestionId = nil
            if activeQuestion != nil {
                activeQuestion = nil
            }
            if activeLineBreak != preview {
                activeLineBreak = preview
            }
            offeredLineBreakId = preview.id
            let target = PresentedSheet.lineBreak(id: preview.id)
            if presentedSheet != target {
                presentedSheet = target
            }
            return
        }

        offeredQuestionId = nil
        offeredLineBreakId = nil
        if activeQuestion != nil {
            activeQuestion = nil
        }
        if activeLineBreak != nil {
            activeLineBreak = nil
        }
        if presentedSheet != nil {
            presentedSheet = nil
        }
    }

    func acceptQuestion(bridge: SessionBridge) {
        guard let question = activeQuestion ?? bridge.activeQuestion else {
            return
        }
        dismissedQuestionId = question.id
        offeredQuestionId = nil
        if activeQuestion != nil {
            activeQuestion = nil
        }
        if presentedSheet != nil {
            presentedSheet = nil
        }
        bridge.answerQuestion(true)
        reconcile(with: bridge)
    }

    func previewQuestion(bridge: SessionBridge) {
        guard let question = activeQuestion ?? bridge.activeQuestion else {
            return
        }
        dismissedQuestionId = question.id
        offeredQuestionId = nil
        if activeQuestion != nil {
            activeQuestion = nil
        }
        if presentedSheet != nil {
            presentedSheet = nil
        }
        bridge.previewFromApplyQuestion()
        reconcile(with: bridge)
    }

    func cancelQuestion(bridge: SessionBridge) {
        guard let questionId = offeredQuestionId ?? activeQuestion?.id ?? bridge.activeQuestion?.id else {
            return
        }
        dismissedQuestionId = questionId
        offeredQuestionId = nil
        if activeQuestion != nil {
            activeQuestion = nil
        }
        if presentedSheet != nil {
            presentedSheet = nil
        }
        bridge.answerQuestion(false)
        reconcile(with: bridge)
    }

    func handleQuestionSheetDismissed(id: Int, bridge: SessionBridge) {
        if offeredQuestionId == id {
            dismissedQuestionId = id
            offeredQuestionId = nil
            if activeQuestion != nil {
                activeQuestion = nil
            }
            bridge.answerQuestion(false)
        }
        reconcile(with: bridge)
    }

    func useLineBreak(bridge: SessionBridge) {
        guard let preview = activeLineBreak ?? bridge.lineBreakPreview else {
            return
        }
        dismissedLineBreakId = preview.id
        offeredLineBreakId = nil
        if activeLineBreak != nil {
            activeLineBreak = nil
        }
        if presentedSheet != nil {
            presentedSheet = nil
        }
        bridge.useLineBreak(preview.id)
        reconcile(with: bridge)
    }

    func cancelLineBreak(bridge: SessionBridge) {
        guard let previewId = offeredLineBreakId ?? activeLineBreak?.id ?? bridge.lineBreakPreview?.id else {
            return
        }
        dismissedLineBreakId = previewId
        offeredLineBreakId = nil
        if activeLineBreak != nil {
            activeLineBreak = nil
        }
        if presentedSheet != nil {
            presentedSheet = nil
        }
        bridge.cancelLineBreak(previewId)
        reconcile(with: bridge)
    }

    func handleLineBreakSheetDismissed(id: UInt64, bridge: SessionBridge) {
        if offeredLineBreakId == id {
            dismissedLineBreakId = id
            offeredLineBreakId = nil
            if activeLineBreak != nil {
                activeLineBreak = nil
            }
            bridge.cancelLineBreak(id)
        }
        reconcile(with: bridge)
    }

    func handleSheetDismissedBySystem(_ sheet: PresentedSheet, bridge: SessionBridge) {
        switch sheet {
        case .local:
            dismissLocalSheet(bridge: bridge)
        case let .question(id):
            handleQuestionSheetDismissed(id: id, bridge: bridge)
        case let .lineBreak(id):
            handleLineBreakSheetDismissed(id: id, bridge: bridge)
        }
    }

    static func shouldBringMainWindowForward(
        previousSheet: PresentedSheet?,
        currentSheet: PresentedSheet?,
        isVideoOut: Bool,
        isMainWindowKey: Bool
    ) -> Bool {
        guard let currentSheet, currentSheet != previousSheet else {
            return false
        }
        switch currentSheet {
        case .question, .lineBreak:
            return isVideoOut || !isMainWindowKey
        case .local:
            return false
        }
    }

    func registerFilePanel(_ panel: NSSavePanel) {
        openFilePanelCount += 1
        activeFilePanel = panel
    }

    func unregisterFilePanel(_ panel: NSSavePanel) {
        let nextCount = max(0, openFilePanelCount - 1)
        if openFilePanelCount != nextCount {
            openFilePanelCount = nextCount
        }
        if activeFilePanel === panel {
            activeFilePanel = nil
        }
    }

    func cancelActiveFilePanel() {
        guard let panel = activeFilePanel else {
            return
        }
        activeFilePanel = nil
        if let parent = panel.sheetParent {
            parent.endSheet(panel, returnCode: .cancel)
        } else {
            panel.cancel(nil)
        }
    }

    func closeAll(bridge: SessionBridge) {
        offeredQuestionId = nil
        offeredLineBreakId = nil
        if !pendingCheckFolderPaths.isEmpty {
            pendingCheckFolderPaths = []
        }
        if activeLocalSheet != nil {
            activeLocalSheet = nil
        }
        if activeQuestion != nil {
            activeQuestion = nil
        }
        if activeLineBreak != nil {
            activeLineBreak = nil
        }
        if presentedSheet != nil {
            presentedSheet = nil
        }
        cancelActiveFilePanel()
        let nextFatal = !bridge.fatalText.isEmpty
        if isFatalPresented != nextFatal {
            isFatalPresented = nextFatal
        }
    }
}

/// Captures the enclosing AppKit `NSWindow` for modal sheet pickers and alerts.
struct WindowReader: NSViewRepresentable {
    let onWindowChange: (NSWindow?) -> Void

    func makeNSView(context _: Context) -> WindowObserverNSView {
        let view = WindowObserverNSView(frame: .zero)
        view.onWindowChange = onWindowChange
        return view
    }

    func updateNSView(_ nsView: WindowObserverNSView, context _: Context) {
        nsView.onWindowChange = onWindowChange
        nsView.reportCurrentWindow()
    }
}

final class WindowObserverNSView: NSView {
    var onWindowChange: ((NSWindow?) -> Void)?
    private weak var lastWindow: NSWindow?

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        reportCurrentWindow()
    }

    func reportCurrentWindow() {
        let current = window
        guard current !== lastWindow else {
            return
        }
        lastWindow = current
        DispatchQueue.main.async { [weak self] in
            MainActor.assumeIsolated {
                guard let self else { return }
                self.onWindowChange?(self.window)
            }
        }
    }
}

/// Presents native `NSOpenPanel` and `NSSavePanel` sheets while tracking modal state on `MainSheetCoordinator`.
@MainActor
enum FilePanelPresenter {
    static func openFolder(
        title: String,
        initialDirectory: URL,
        allowsMultiple: Bool,
        canCreateDirectories: Bool = false,
        hostWindow: NSWindow?,
        coordinator: MainSheetCoordinator,
        onSelect: @escaping ([URL]) -> Void
    ) {
        let panel = NSOpenPanel()
        panel.title = title
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = allowsMultiple
        panel.canCreateDirectories = canCreateDirectories
        panel.directoryURL = initialDirectory
        present(panel, hostWindow: hostWindow, coordinator: coordinator) { response, chosen in
            guard response == .OK, let openPanel = chosen as? NSOpenPanel else {
                return
            }
            onSelect(openPanel.urls)
        }
    }

    static func openMKVFiles(
        title: String,
        initialDirectory: URL,
        allowsMultiple: Bool,
        hostWindow: NSWindow?,
        coordinator: MainSheetCoordinator,
        onSelect: @escaping ([URL]) -> Void
    ) {
        let panel = NSOpenPanel()
        panel.title = title
        panel.canChooseDirectories = false
        panel.canChooseFiles = true
        panel.allowsMultipleSelection = allowsMultiple
        panel.allowedContentTypes = mkvContentTypes()
        panel.directoryURL = initialDirectory
        present(panel, hostWindow: hostWindow, coordinator: coordinator) { response, chosen in
            guard response == .OK, let openPanel = chosen as? NSOpenPanel else {
                return
            }
            onSelect(openPanel.urls)
        }
    }

    static func saveSubtitle(
        title: String,
        initialDirectory: URL,
        initialFilename: String,
        preferredExtension: String,
        hostWindow: NSWindow?,
        coordinator: MainSheetCoordinator,
        onSelect: @escaping (URL) -> Void
    ) {
        let panel = NSSavePanel()
        panel.title = title
        panel.canCreateDirectories = true
        panel.allowsOtherFileTypes = true
        panel.directoryURL = initialDirectory
        if !initialFilename.isEmpty {
            panel.nameFieldStringValue = initialFilename
        }
        let types = subtitleContentTypes(for: preferredExtension)
        if !types.isEmpty {
            panel.allowedContentTypes = types
        }
        present(panel, hostWindow: hostWindow, coordinator: coordinator) { response, chosen in
            guard response == .OK, let url = chosen.url else {
                return
            }
            onSelect(url)
        }
    }

    static func mkvContentTypes() -> [UTType] {
        let tagged = UTType.types(tag: "mkv", tagClass: .filenameExtension, conformingTo: nil)
        if !tagged.isEmpty {
            return tagged
        }
        return [UTType(filenameExtension: "mkv")].compactMap { $0 }
    }

    static func subtitleContentTypes(for ext: String) -> [UTType] {
        let normalized = ext.lowercased()
        let extensions = ["ass", "ssa", "srt"].contains(normalized)
            ? [normalized]
            : ["ass", "ssa", "srt"]
        return extensions.compactMap { UTType(filenameExtension: $0) }
    }

    private static func present(
        _ panel: NSSavePanel,
        hostWindow: NSWindow?,
        coordinator: MainSheetCoordinator,
        completion: @escaping @MainActor (NSApplication.ModalResponse, NSSavePanel) -> Void
    ) {
        let targetWindow = resolveTargetWindow(hostWindow: hostWindow)
        coordinator.registerFilePanel(panel)
        let handler: @Sendable (NSApplication.ModalResponse) -> Void = { response in
            MainActor.assumeIsolated {
                coordinator.unregisterFilePanel(panel)
                completion(response, panel)
            }
        }
        if let targetWindow, targetWindow.attachedSheet == nil {
            panel.beginSheetModal(for: targetWindow, completionHandler: handler)
        } else {
            panel.begin(completionHandler: handler)
        }
    }

    private static func resolveTargetWindow(hostWindow: NSWindow?) -> NSWindow? {
        if let hostWindow, hostWindow.isVisible {
            return hostWindow
        }
        if let keyWindow = NSApp.keyWindow, keyWindow.isVisible {
            return keyWindow
        }
        if let mainWindow = NSApp.mainWindow, mainWindow.isVisible {
            return mainWindow
        }
        return nil
    }
}

/// Standard native macOS sheet layout scaffold with title header, optional scrolling body, and footer actions.
struct DialogSheetScaffold<Content: View, Footer: View>: View {
    let title: String
    let windowTextSize: Double?
    let baseWidth: CGFloat
    let minContentHeight: CGFloat
    let maxContentHeight: CGFloat
    let scrollable: Bool
    @ViewBuilder let content: () -> Content
    @ViewBuilder let footer: () -> Footer

    @SwiftUI.State private var measuredContentHeight: CGFloat = 120

    init(
        title: String,
        windowTextSize: Double?,
        baseWidth: CGFloat = 540,
        minContentHeight: CGFloat = 60,
        maxContentHeight: CGFloat = 520,
        scrollable: Bool = true,
        @ViewBuilder content: @escaping () -> Content,
        @ViewBuilder footer: @escaping () -> Footer
    ) {
        self.title = title
        self.windowTextSize = windowTextSize
        self.baseWidth = baseWidth
        self.minContentHeight = minContentHeight
        self.maxContentHeight = maxContentHeight
        self.scrollable = scrollable
        self.content = content
        self.footer = footer
    }

    var body: some View {
        let pointSize = windowTextSize ?? Double(NSFont.systemFontSize)
        let scale = max(1.0, pointSize / 13.0)
        let sheetWidth = min(760.0, ceil(baseWidth * scale))

        VStack(spacing: 0) {
            Text(title)
                .font(FindingRowFormatting.font(size: pointSize + 2.0, weight: .semibold))
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 20)
                .padding(.top, 16)
                .padding(.bottom, 12)

            Divider()

            if scrollable {
                ScrollView(.vertical) {
                    content()
                        .padding(.horizontal, 20)
                        .padding(.vertical, 16)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .onGeometryChange(for: CGFloat.self) { proxy in
                            proxy.size.height
                        } action: { newHeight in
                            if abs(newHeight - measuredContentHeight) > 0.5 {
                                measuredContentHeight = newHeight
                            }
                        }
                }
                .frame(height: min(maxContentHeight, max(minContentHeight, ceil(measuredContentHeight))))
            } else {
                content()
                    .padding(.horizontal, 20)
                    .padding(.vertical, 16)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }

            Divider()

            HStack(spacing: 8) {
                footer()
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 12)
        }
        .frame(width: sheetWidth)
        .font(FindingRowFormatting.font(size: windowTextSize))
    }
}

/// Radio option button row supporting subtitles and child controls under each radio choice.
struct RadioOptionButton: View {
    let title: String
    let isSelected: Bool
    let font: Font
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 7) {
                Image(systemName: isSelected ? "largecircle.fill.circle" : "circle")
                    .font(font)
                    .foregroundStyle(isSelected ? Color.accentColor : Color.secondary)
                Text(title)
                    .font(font)
                    .foregroundStyle(.primary)
                Spacer(minLength: 0)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(title)
        .accessibilityAddTraits(isSelected ? [.isButton, .isSelected] : [.isButton])
    }
}

/// Observable window coordination state shared between `AppDelegate` and `MainWindowView`.
@MainActor
@Observable
final class MainWindowState {
    var isVideoOut: Bool = false
    var pageRows: Int = 10
    var keysToReview: Bool = true
    var isDropTargeted: Bool = false
    var externalEditRequestCount: Int = 0
    var acceptEditRequestCount: Int = 0
    let sheetCoordinator = MainSheetCoordinator()

    var hasOpenSheet: Bool {
        sheetCoordinator.hasOpenSheet
    }
}

/// Primary review window hosting `NavigationSplitView`, unified toolbar (`FindBoxView`), empty welcome, and `StatusBarView`.
struct MainWindowView<DetailsContent: View>: View {
    let bridge: SessionBridge
    let settings: AppSettings
    let geometryStore: WindowGeometryStore
    let state: MainWindowState
    let findBoxCoordinator: FindBoxCoordinator
    let launchNote: String?
    let onOpenCheckFolder: () -> Void
    let onOpenEditWording: () -> Void
    let onViewCommands: () -> Void
    let onBeforeFatalAlert: () -> Void
    let detailsContent: () -> DetailsContent

    @SwiftUI.State private var columnVisibility: NavigationSplitViewVisibility
    @SwiftUI.State private var sidebarFrame: CGRect = .zero
    @SwiftUI.State private var isSuppressingWidthPersistence = false
    @SwiftUI.State private var isWindowLiveResizing = false

    init(
        bridge: SessionBridge,
        settings: AppSettings,
        geometryStore: WindowGeometryStore,
        state: MainWindowState,
        findBoxCoordinator: FindBoxCoordinator,
        launchNote: String? = nil,
        onOpenCheckFolder: @escaping () -> Void,
        onOpenEditWording: @escaping () -> Void,
        onViewCommands: @escaping () -> Void,
        onBeforeFatalAlert: @escaping () -> Void = {},
        @ViewBuilder detailsContent: @escaping () -> DetailsContent
    ) {
        self.bridge = bridge
        self.settings = settings
        self.geometryStore = geometryStore
        self.state = state
        self.findBoxCoordinator = findBoxCoordinator
        self.launchNote = launchNote
        self.onOpenCheckFolder = onOpenCheckFolder
        self.onOpenEditWording = onOpenEditWording
        self.onViewCommands = onViewCommands
        self.onBeforeFatalAlert = onBeforeFatalAlert
        self.detailsContent = detailsContent
        _columnVisibility = SwiftUI.State(
            initialValue: settings.layout == .oneByOne ? .doubleColumn : .all
        )
    }

    static var emptyWelcomeDescription: String {
        "Pick or drop a folder or MKV files to check their subtitles."
    }

    var showsEmptyWelcome: Bool {
        !bridge.hasReview && bridge.fatalText.isEmpty
    }

    var showsDropOverlay: Bool {
        state.isDropTargeted && state.keysToReview && bridge.canStartScan
    }

    private var isOneByOne: Bool {
        settings.layout == .oneByOne
    }

    static func effectiveDetailsMinWidth(windowTextSize: Double?) -> CGFloat {
        let measuredLeast = DetailsPanelMetrics.leastWidth(windowTextSize: windowTextSize)
        return max(340, ceil(measuredLeast))
    }

    private var effectiveDetailsMinWidth: CGFloat {
        Self.effectiveDetailsMinWidth(windowTextSize: settings.windowTextSize)
    }

    private var sheetBinding: Binding<PresentedSheet?> {
        Binding(
            get: { state.sheetCoordinator.presentedSheet },
            set: { next in
                if next == nil, let current = state.sheetCoordinator.presentedSheet {
                    state.sheetCoordinator.handleSheetDismissedBySystem(current, bridge: bridge)
                }
            }
        )
    }

    var body: some View {
        NavigationSplitView(columnVisibility: $columnVisibility) {
            SidebarView(
                bridge: bridge,
                keysToReview: state.keysToReview,
                windowTextSize: settings.windowTextSize,
                onCheckFolder: onOpenCheckFolder
            )
            .navigationSplitViewColumnWidth(
                min: 160,
                ideal: geometryStore.sidebarWidth,
                max: 480
            )
            .onGeometryChange(for: CGRect.self) { proxy in
                proxy.frame(in: .named("MainWindowSplitSpace"))
            } action: { newFrame in
                sidebarFrame = newFrame
                persistSidebarWidthIfEligible(newFrame.width)
            }
        } content: {
            FindingsListView(
                bridge: bridge,
                settings: settings,
                keysToReview: state.keysToReview,
                onEditWording: onOpenEditWording,
                onPageRowsChanged: { rows in
                    state.pageRows = rows
                }
            )
            .navigationSplitViewColumnWidth(
                min: 260,
                ideal: isOneByOne ? max(260, geometryStore.oneByOneListWidth) : 380,
                max: isOneByOne ? 520 : nil
            )
            .onGeometryChange(for: CGFloat.self) { proxy in
                proxy.size.width
            } action: { newWidth in
                persistFindingsWidthIfEligible(newWidth)
            }
            .opacity(bridge.hasReview && bridge.fatalText.isEmpty ? 1 : 0)
            .allowsHitTesting(bridge.hasReview && bridge.fatalText.isEmpty)
        } detail: {
            detailsContent()
                .navigationSplitViewColumnWidth(
                    min: effectiveDetailsMinWidth,
                    ideal: max(effectiveDetailsMinWidth, geometryStore.detailsWidth)
                )
                .onGeometryChange(for: CGFloat.self) { proxy in
                    proxy.size.width
                } action: { newWidth in
                    persistDetailsWidthIfEligible(newWidth)
                }
                .opacity(bridge.hasReview && bridge.fatalText.isEmpty ? 1 : 0)
                .allowsHitTesting(bridge.hasReview && bridge.fatalText.isEmpty)
        }
        .coordinateSpace(name: "MainWindowSplitSpace")
        .toolbar(removing: .sidebarToggle)
        .toolbar {
            ToolbarItem(placement: .navigation) {
                toolbarTitleBlock
            }
            .sharedBackgroundVisibility(.hidden)
            ToolbarItem(placement: .primaryAction) {
                FindBoxView(
                    bridge: bridge,
                    coordinator: findBoxCoordinator,
                    windowTextSize: settings.windowTextSize
                )
            }
            .sharedBackgroundVisibility(.hidden)
        }
        .overlay(alignment: .topLeading) {
            if showsEmptyWelcome {
                emptyWelcomeOverlay
            }
        }
        .overlay {
            if !bridge.fatalText.isEmpty {
                Color(nsColor: .windowBackgroundColor)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            StatusBarView(
                bridge: bridge,
                keysToReview: state.keysToReview,
                windowTextSize: settings.windowTextSize,
                onViewCommands: onViewCommands
            )
        }
        .overlay {
            if showsDropOverlay {
                ScanDropOverlayView(windowTextSize: settings.windowTextSize)
            }
        }
        .sheet(item: sheetBinding) { sheet in
            sheetView(for: sheet)
        }
        .fatalErrorAlert(
            fatalText: bridge.fatalText,
            launchNote: launchNote,
            onBeforePresent: {
                state.sheetCoordinator.closeAll(bridge: bridge)
                onBeforeFatalAlert()
            },
            onDismiss: {
                bridge.dismissFatal()
            }
        )
        .onAppear {
            state.sheetCoordinator.reconcile(with: bridge)
        }
        .onChange(of: bridge.activeQuestion) { _, _ in
            state.sheetCoordinator.reconcile(with: bridge)
        }
        .onChange(of: bridge.lineBreakPreview) { _, _ in
            state.sheetCoordinator.reconcile(with: bridge)
        }
        .onChange(of: bridge.fatalText) { _, _ in
            state.sheetCoordinator.reconcile(with: bridge)
        }
        .onChange(of: settings.layout) { _, newLayout in
            syncColumnVisibility(for: newLayout)
        }
        .onChange(of: columnVisibility) { _, newValue in
            let expected: NavigationSplitViewVisibility = isOneByOne ? .doubleColumn : .all
            if newValue != expected {
                columnVisibility = expected
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: NSWindow.willStartLiveResizeNotification)) { _ in
            isWindowLiveResizing = true
        }
        .onReceive(NotificationCenter.default.publisher(for: NSWindow.didEndLiveResizeNotification)) { _ in
            DispatchQueue.main.async {
                isWindowLiveResizing = false
            }
        }
    }

    @ViewBuilder
    private func sheetView(for sheet: PresentedSheet) -> some View {
        switch sheet {
        case .local(.checkFolder):
            CheckFolderSheet(
                bridge: bridge,
                settings: settings,
                coordinator: state.sheetCoordinator,
                onClose: {
                    state.sheetCoordinator.dismissLocalSheet(bridge: bridge)
                },
                initialPaths: state.sheetCoordinator.pendingCheckFolderPaths
            )
        case .local(.openReview):
            OpenReviewSheet(
                bridge: bridge,
                settings: settings,
                onClose: {
                    state.sheetCoordinator.dismissLocalSheet(bridge: bridge)
                }
            )
        case .local(.applyFixes):
            ApplyFixesSheet(
                bridge: bridge,
                settings: settings,
                coordinator: state.sheetCoordinator,
                onClose: {
                    state.sheetCoordinator.dismissLocalSheet(bridge: bridge)
                }
            )
        case .local(.applyCommands):
            ApplyCommandsSheet(
                bridge: bridge,
                settings: settings,
                onClose: {
                    state.sheetCoordinator.dismissLocalSheet(bridge: bridge)
                }
            )
        case .local(.extractSubtitle):
            ExtractSubtitleSheet(
                bridge: bridge,
                settings: settings,
                coordinator: state.sheetCoordinator,
                onClose: {
                    state.sheetCoordinator.dismissLocalSheet(bridge: bridge)
                }
            )
        case .local(.asrModels):
            AsrModelsSheet(
                settings: settings,
                coordinator: state.sheetCoordinator,
                onClose: {
                    state.sheetCoordinator.dismissLocalSheet(bridge: bridge)
                }
            )
        case .local(.shortcuts):
            ShortcutsSheet(
                settings: settings,
                onClose: {
                    state.sheetCoordinator.dismissLocalSheet(bridge: bridge)
                }
            )
        case .local(.llmCosts):
            LlmCostsSheet(
                bridge: bridge,
                settings: settings,
                onClose: {
                    state.sheetCoordinator.dismissLocalSheet(bridge: bridge)
                }
            )
        case let .question(id):
            QuestionSheet(
                questionId: id,
                bridge: bridge,
                settings: settings,
                onAccept: {
                    state.sheetCoordinator.acceptQuestion(bridge: bridge)
                },
                onPreview: {
                    state.sheetCoordinator.previewQuestion(bridge: bridge)
                },
                onCancel: {
                    state.sheetCoordinator.cancelQuestion(bridge: bridge)
                },
                onDisappearWithoutButton: { dismissedId in
                    state.sheetCoordinator.handleQuestionSheetDismissed(id: dismissedId, bridge: bridge)
                }
            )
        case let .lineBreak(id):
            LineBreakSheet(
                previewId: id,
                bridge: bridge,
                settings: settings,
                onUseLayout: {
                    state.sheetCoordinator.useLineBreak(bridge: bridge)
                },
                onCancel: {
                    state.sheetCoordinator.cancelLineBreak(bridge: bridge)
                },
                onDisappearWithoutButton: { dismissedId in
                    state.sheetCoordinator.handleLineBreakSheetDismissed(id: dismissedId, bridge: bridge)
                }
            )
        }
    }

    private var toolbarTitleBlock: some View {
        let titleFont = FindingRowFormatting.font(size: settings.windowTextSize, weight: .semibold)
        let subtitleFont = FindingRowFormatting.font(
            size: max(9.0, (settings.windowTextSize ?? Double(NSFont.systemFontSize)) - 1.5)
        )

        return VStack(alignment: .leading, spacing: 0) {
            Text(bridge.title)
                .font(titleFont)
                .lineLimit(1)
                .truncationMode(.tail)

            if !bridge.toolbarSubtitle.isEmpty {
                Text(bridge.toolbarSubtitle)
                    .font(subtitleFont)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .help(bridge.toolbarSubtitle)
            }
        }
        .padding(.horizontal, 4)
        .frame(maxWidth: 420, alignment: .leading)
    }

    private var emptyWelcomeOverlay: some View {
        let leadingOffset: CGFloat = (!isOneByOne && sidebarFrame.maxX > 0)
            ? sidebarFrame.maxX + 1.0
            : 0.0

        return HStack(spacing: 0) {
            Color.clear
                .frame(width: leadingOffset)
                .allowsHitTesting(false)

            ContentUnavailableView {
                Label("No reviews yet", systemImage: "captions.bubble")
            } description: {
                Text(Self.emptyWelcomeDescription)
            } actions: {
                Button("Check a Folder…") {
                    onOpenCheckFolder()
                }
                .buttonStyle(.borderedProminent)
                .disabled(!bridge.canStartScan)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(Color(nsColor: .windowBackgroundColor))
        }
    }

    private func syncColumnVisibility(for layout: LayoutMode) {
        isSuppressingWidthPersistence = true
        columnVisibility = layout == .oneByOne ? .doubleColumn : .all
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.15) {
            isSuppressingWidthPersistence = false
        }
    }

    private func persistSidebarWidthIfEligible(_ width: CGFloat) {
        guard bridge.hasReview,
              !isOneByOne,
              !isSuppressingWidthPersistence,
              !isWindowLiveResizing,
              width >= 160
        else {
            return
        }
        if abs(geometryStore.sidebarWidth - width) > 1.0 {
            geometryStore.sidebarWidth = width
        }
    }

    private func persistFindingsWidthIfEligible(_ width: CGFloat) {
        guard bridge.hasReview,
              isOneByOne,
              !isSuppressingWidthPersistence,
              !isWindowLiveResizing,
              width >= 260
        else {
            return
        }
        if abs(geometryStore.oneByOneListWidth - width) > 1.0 {
            geometryStore.oneByOneListWidth = width
        }
    }

    private func persistDetailsWidthIfEligible(_ width: CGFloat) {
        guard bridge.hasReview,
              !isOneByOne,
              !isSuppressingWidthPersistence,
              !isWindowLiveResizing,
              width >= effectiveDetailsMinWidth
        else {
            return
        }
        if abs(geometryStore.detailsWidth - width) > 1.0 {
            geometryStore.detailsWidth = width
        }
    }
}
