import AppKit
import Observation
import SubcheckCore
import SwiftUI
import UniformTypeIdentifiers

/// Placement snapshot recorded for a laid-out `ReportFlowLayout` container.
struct ReportFlowLayoutMetrics: Equatable, Sendable {
    var availableWidth: CGFloat = 0
    var itemFrames: [CGRect] = []
}

/// Observable transient UI state owned by one `ReportWindowShell` instance.
@MainActor
@Observable
final class ReportShellState {
    var copied: Bool = false
    var noticesOpen: Bool = false
    var splitRestoreToken: Int = 0
    @ObservationIgnored var actionBarLayout = ReportFlowLayoutMetrics()

    @ObservationIgnored private var copiedTask: Task<Void, Never>?

    isolated deinit {
        copiedTask?.cancel()
    }

    func showCopied() {
        copied = true
        copiedTask?.cancel()
        copiedTask = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .milliseconds(2500))
            guard !Task.isCancelled else {
                return
            }
            self?.copied = false
        }
    }

    func clearCopied() {
        copiedTask?.cancel()
        copiedTask = nil
        if copied {
            copied = false
        }
    }
}

/// Tracks currently tracking `NSMenu` instances so window-local shortcuts stay silent while a menu is open.
@MainActor
final class OpenMenuTracker {
    private var openMenuIDs: Set<ObjectIdentifier> = []
    private var observers: [any NSObjectProtocol] = []

    init() {
        let center = NotificationCenter.default
        let beginObserver = center.addObserver(
            forName: NSMenu.didBeginTrackingNotification,
            object: nil,
            queue: .main
        ) { [weak self] notification in
            let id = (notification.object as? NSMenu).map(ObjectIdentifier.init)
            MainActor.assumeIsolated {
                if let id {
                    self?.openMenuIDs.insert(id)
                }
            }
        }
        let endObserver = center.addObserver(
            forName: NSMenu.didEndTrackingNotification,
            object: nil,
            queue: .main
        ) { [weak self] notification in
            let id = (notification.object as? NSMenu).map(ObjectIdentifier.init)
            MainActor.assumeIsolated {
                if let id {
                    self?.openMenuIDs.remove(id)
                } else {
                    self?.openMenuIDs.removeAll()
                }
            }
        }
        let resignObserver = center.addObserver(
            forName: NSApplication.didResignActiveNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.openMenuIDs.removeAll()
            }
        }
        observers = [beginObserver, endObserver, resignObserver]
    }

    isolated deinit {
        stop()
    }

    var isMenuOpen: Bool {
        !openMenuIDs.isEmpty
    }

    func stop() {
        let center = NotificationCenter.default
        for observer in observers {
            center.removeObserver(observer)
        }
        observers.removeAll()
        openMenuIDs.removeAll()
    }
}

/// Non-modal tool report `NSWindow` handling `J`/`K`/`↑`/`↓` list navigation outside text fields, sheets, and menus.
final class ReportShellWindow: NSWindow {
    var hasSelectableRows: @MainActor () -> Bool = { false }
    var onStepSelection: @MainActor (Int) -> Void = { _ in }

    private let menuTracker = OpenMenuTracker()

    isolated deinit {
        menuTracker.stop()
    }

    var isMenuOpen: Bool {
        menuTracker.isMenuOpen
    }

    /// Maps `J`/`↓` (`+1`) and `K`/`↑` (`-1`) when no text field, sheet, or menu is active.
    static func navigationDelta(
        for event: NSEvent,
        isEditingText: Bool,
        hasSheet: Bool,
        isMenuOpen: Bool,
        hasRows: Bool
    ) -> Int? {
        guard event.type == .keyDown,
              !isEditingText,
              !hasSheet,
              !isMenuOpen,
              hasRows
        else {
            return nil
        }

        let mods = event.modifierFlags.intersection([.command, .option, .control, .shift])
        guard mods.isEmpty else {
            return nil
        }

        let chars = event.charactersIgnoringModifiers ?? ""
        let lower = chars.lowercased()
        let scalar = chars.unicodeScalars.first?.value

        if event.keyCode == 125 || scalar == UInt32(NSDownArrowFunctionKey) || lower == "j" {
            return 1
        }
        if event.keyCode == 126 || scalar == UInt32(NSUpArrowFunctionKey) || lower == "k" {
            return -1
        }
        return nil
    }

    override func sendEvent(_ event: NSEvent) {
        if event.type == .keyDown {
            let responder = firstResponder
            let isEditingText = (responder is NSText) || (responder is NSTextField)
            let hasSheet = (attachedSheet != nil) || (NSApp.modalWindow != nil)
            if let delta = Self.navigationDelta(
                for: event,
                isEditingText: isEditingText,
                hasSheet: hasSheet,
                isMenuOpen: isMenuOpen,
                hasRows: hasSelectableRows()
            ) {
                onStepSelection(delta)
                return
            }
        }
        super.sendEvent(event)
    }
}

/// Clipboard and file-save actions for a `ToolReportBridge`, parameterized by pasteboard for testing.
@MainActor
enum ToolReportActions {
    @discardableResult
    static func copySyncCommands(from bridge: ToolReportBridge, pasteboard: NSPasteboard = .general) -> Bool {
        let commands = bridge.allSyncCommands()
        guard !commands.isEmpty else {
            return false
        }
        pasteboard.clearContents()
        pasteboard.setString(commands, forType: .string)
        return true
    }

    @discardableResult
    static func copyPlainTextReport(from bridge: ToolReportBridge, pasteboard: NSPasteboard = .general) -> Bool {
        let text = bridge.plainTextReport()
        guard !text.isEmpty else {
            return false
        }
        pasteboard.clearContents()
        pasteboard.setString(text, forType: .string)
        return true
    }

    @discardableResult
    static func copyString(_ text: String, pasteboard: NSPasteboard = .general) -> Bool {
        guard !text.isEmpty else {
            return false
        }
        pasteboard.clearContents()
        pasteboard.setString(text, forType: .string)
        return true
    }

    static func applyAddedFolders(_ urls: [URL], bridge: ToolReportBridge, settings: AppSettings) {
        let paths = urls.map(\.path).filter { !$0.isEmpty }
        guard !paths.isEmpty else {
            return
        }
        bridge.addTargets(paths)
        if paths.count == 1 {
            settings.lastToolDir = paths[0]
        } else if let parent = urls.first?.deletingLastPathComponent().path, !parent.isEmpty {
            settings.lastToolDir = parent
        }
    }

    static func applyAddedFiles(_ urls: [URL], bridge: ToolReportBridge, settings: AppSettings) {
        let paths = urls.map(\.path).filter { !$0.isEmpty }
        guard !paths.isEmpty else {
            return
        }
        bridge.addTargets(paths)
        if let parent = urls.first?.deletingLastPathComponent().path, !parent.isEmpty {
            settings.lastToolDir = parent
        }
    }

    static func saveReport(to url: URL, bridge: ToolReportBridge, settings: AppSettings) {
        let parent = url.deletingLastPathComponent().path
        if !parent.isEmpty {
            settings.lastToolDir = parent
        }
        try? bridge.saveReport(to: url)
    }
}

/// Reusable non-modal master-detail `NSWindowController` shared by all three standalone diagnostic tools.
@MainActor
final class ReportWindowShell: NSWindowController, NSWindowDelegate {
    static let minimumContentSize = CGSize(width: 760, height: 460)
    static let minimumInspectorWidth: CGFloat = 360

    let toolKey: String
    let defaultReportFilename: String
    let bridge: ToolReportBridge
    let settings: AppSettings
    let geometryStore: WindowGeometryStore

    let state = ReportShellState()
    /// Run as the tool opens and each time its window becomes key.
    private let onActivate: @MainActor () -> Void
    private var suppressGeometrySave = false

    var isKeyWindow: Bool {
        window?.isKeyWindow ?? false
    }

    var isVisible: Bool {
        window?.isVisible ?? false
    }

    init<OptionsContent: View, RowContent: View, InspectorContent: View>(
        toolKey: String,
        toolTitle: String,
        defaultReportFilename: String,
        copyCommandsLabel: String,
        bridge: ToolReportBridge,
        settings: AppSettings,
        geometryStore: WindowGeometryStore,
        emptyListPrompt: String = "Run a check to inspect files.",
        blockedMessage: @escaping @MainActor () -> String = { "" },
        onActivate: @escaping @MainActor () -> Void = {},
        @ViewBuilder optionsContent: @escaping () -> OptionsContent,
        @ViewBuilder rowContent: @escaping (ToolReportRow, Int, Bool) -> RowContent,
        @ViewBuilder inspectorContent: @escaping (ToolReportRow?) -> InspectorContent
    ) {
        self.toolKey = toolKey
        self.defaultReportFilename = defaultReportFilename
        self.bridge = bridge
        self.settings = settings
        self.geometryStore = geometryStore
        self.onActivate = onActivate

        let window = ReportShellWindow(
            contentRect: NSRect(origin: .zero, size: WindowGeometryStore.defaultReportSize),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.title = toolTitle
        window.isReleasedWhenClosed = false
        window.contentMinSize = Self.minimumContentSize

        super.init(window: window)
        window.delegate = self

        let rootView = ReportShellRootView(
            bridge: bridge,
            settings: settings,
            geometryStore: geometryStore,
            state: state,
            copyCommandsLabel: copyCommandsLabel,
            emptyListPrompt: emptyListPrompt,
            blockedMessage: blockedMessage,
            optionsContent: { AnyView(optionsContent()) },
            rowContent: { row, index, selected in AnyView(rowContent(row, index, selected)) },
            inspectorContent: { row in AnyView(inspectorContent(row)) },
            onAddFolder: { [weak self] in
                self?.presentAddFolderPanel()
            },
            onAddFiles: { [weak self] in
                self?.presentAddFilesPanel()
            },
            onSaveReport: { [weak self] in
                self?.presentSaveReportPanel()
            },
            onReleaseFieldFocus: { [weak window] in
                window?.makeFirstResponder(nil)
            }
        )

        let hostingController = NSHostingController(rootView: rootView)
        hostingController.sizingOptions = []
        window.contentViewController = hostingController

        window.hasSelectableRows = { [weak bridge] in
            !(bridge?.model.rows.isEmpty ?? true)
        }
        window.onStepSelection = { [weak bridge] delta in
            bridge?.model.moveSelection(by: delta)
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        nil
    }

    isolated deinit {
        bridge.closeTool()
    }

    /// Seeds idle review paths, refreshes preflight/split state, restores saved frame, and focuses the window.
    func openTool(reviewPaths: [String] = [], relativeTo mainWindow: NSWindow? = nil) {
        onActivate()
        bridge.seedIfIdle(reviewPaths)
        state.splitRestoreToken &+= 1

        guard let window else {
            return
        }
        if !window.isVisible {
            suppressGeometrySave = true
            let minFrameSize = window.frameRect(
                forContentRect: NSRect(origin: .zero, size: Self.minimumContentSize)
            ).size
            let restored = geometryStore.restoreFrame(
                for: .report(toolKey),
                defaultSize: WindowGeometryStore.defaultReportSize,
                minimumSize: minFrameSize,
                mainFrame: mainWindow?.frame
            )
            window.setFrame(restored, display: true)
            suppressGeometrySave = false
        }
        if window.isMiniaturized {
            window.deminiaturize(nil)
        }
        window.makeKeyAndOrderFront(nil)
        window.layoutIfNeeded()
        NSApp.activate()
    }

    /// Triggers standard window close (`⌘W` equivalent), cancelling any running check and hiding the window.
    func performCloseWindow() {
        window?.performClose(nil)
    }

    /// Hard-stops any active `ToolRun`, ends attached panels, saves geometry, and hides the window on fatal/quit.
    func closeTool() {
        bridge.closeTool()
        state.clearCopied()
        guard let window else {
            return
        }
        if let sheet = window.attachedSheet {
            window.endSheet(sheet, returnCode: .cancel)
        }
        saveFrameIfVisible()
        suppressGeometrySave = true
        window.orderOut(nil)
        suppressGeometrySave = false
    }

    /// Persists the window frame when visible and not miniaturized.
    func saveFrameIfVisible() {
        guard !suppressGeometrySave,
              let window,
              window.isVisible,
              !window.isMiniaturized
        else {
            return
        }
        geometryStore.saveFrame(window.frame, for: .report(toolKey))
    }

    // MARK: - NSWindowDelegate

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        state.clearCopied()
        bridge.cancel()
        saveFrameIfVisible()
        suppressGeometrySave = true
        sender.orderOut(nil)
        suppressGeometrySave = false
        return false
    }

    func windowDidBecomeKey(_ notification: Notification) {
        // What a blocked tool asks for (a model download, an edit to config.toml, an ffmpeg) is done
        // in another window, so the way back to this one is when it may have been done.
        onActivate()
    }

    func windowDidResize(_ notification: Notification) {
        saveFrameIfVisible()
    }

    func windowDidMove(_ notification: Notification) {
        saveFrameIfVisible()
    }

    // MARK: - Native File Panels

    private func presentAddFolderPanel() {
        guard !bridge.running, let window else {
            return
        }
        let panel = NSOpenPanel()
        panel.title = "Add Folder"
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = true
        panel.canCreateDirectories = false
        panel.directoryURL = settings.lastToolFolderURL()

        presentSheetPanel(panel, on: window) { [weak self] response, chosen in
            guard let self,
                  response == .OK,
                  let openPanel = chosen as? NSOpenPanel
            else {
                return
            }
            ToolReportActions.applyAddedFolders(openPanel.urls, bridge: self.bridge, settings: self.settings)
        }
    }

    private func presentAddFilesPanel() {
        guard !bridge.running, let window else {
            return
        }
        let panel = NSOpenPanel()
        panel.title = "Add MKV Files"
        panel.canChooseDirectories = false
        panel.canChooseFiles = true
        panel.allowsMultipleSelection = true
        panel.allowedContentTypes = FilePanelPresenter.mkvContentTypes()
        panel.directoryURL = settings.lastToolFolderURL()

        presentSheetPanel(panel, on: window) { [weak self] response, chosen in
            guard let self,
                  response == .OK,
                  let openPanel = chosen as? NSOpenPanel
            else {
                return
            }
            ToolReportActions.applyAddedFiles(openPanel.urls, bridge: self.bridge, settings: self.settings)
        }
    }

    private func presentSaveReportPanel() {
        guard bridge.hasReportOutput, let window else {
            return
        }
        let panel = NSSavePanel()
        panel.title = "Save Report"
        panel.canCreateDirectories = true
        panel.allowsOtherFileTypes = true
        panel.allowedContentTypes = [.plainText]
        panel.directoryURL = settings.lastToolFolderURL()
        let filename = defaultReportFilename.trimmingCharacters(in: .whitespacesAndNewlines)
        if !filename.isEmpty {
            panel.nameFieldStringValue = filename
        }

        presentSheetPanel(panel, on: window) { [weak self] response, chosen in
            guard let self, response == .OK, let url = chosen.url else {
                return
            }
            ToolReportActions.saveReport(to: url, bridge: self.bridge, settings: self.settings)
        }
    }

    private func presentSheetPanel(
        _ panel: NSSavePanel,
        on hostWindow: NSWindow,
        completion: @escaping @MainActor (NSApplication.ModalResponse, NSSavePanel) -> Void
    ) {
        let handler: @Sendable (NSApplication.ModalResponse) -> Void = { response in
            MainActor.assumeIsolated {
                completion(response, panel)
            }
        }
        if hostWindow.isVisible && hostWindow.attachedSheet == nil {
            panel.beginSheetModal(for: hostWindow, completionHandler: handler)
        } else {
            panel.begin(completionHandler: handler)
        }
    }
}

// MARK: - Shell SwiftUI Body

private struct ReportShellRootView: View {
    let bridge: ToolReportBridge
    let settings: AppSettings
    let geometryStore: WindowGeometryStore
    let state: ReportShellState
    let copyCommandsLabel: String
    let emptyListPrompt: String
    let blockedMessage: @MainActor () -> String
    let optionsContent: () -> AnyView
    let rowContent: (ToolReportRow, Int, Bool) -> AnyView
    let inspectorContent: (ToolReportRow?) -> AnyView
    let onAddFolder: () -> Void
    let onAddFiles: () -> Void
    let onSaveReport: () -> Void
    let onReleaseFieldFocus: () -> Void

    var body: some View {
        let baseFont = FindingRowFormatting.font(size: settings.windowTextSize)
        let palette = PaletteColors.adaptive(for: settings.palette)
        let activeBlocked = blockedMessage()
        let model = bridge.model

        VStack(spacing: 0) {
            topSection(baseFont: baseFont, blockedMessage: activeBlocked)

            Divider()

            actionBar(baseFont: baseFont, model: model)

            Divider()

            if !activeBlocked.isEmpty {
                HStack(spacing: 0) {
                    Text(activeBlocked)
                        .font(baseFont)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 8)
                .background(palette.warn.opacity(0.14))

                Divider()
            }

            ReportSplitView(
                geometryStore: geometryStore,
                restoreToken: state.splitRestoreToken,
                listPane: listPaneView(baseFont: baseFont, model: model, palette: palette),
                inspectorPane: inspectorPaneView(baseFont: baseFont, model: model)
            )
            .frame(maxWidth: .infinity, maxHeight: .infinity)

            if state.noticesOpen && !model.notices.isEmpty {
                noticesDrawer(baseFont: baseFont, notices: model.notices)
            }

            Divider()

            footerBar(baseFont: baseFont, model: model)
        }
        .font(baseFont)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .onChange(of: model.notices.isEmpty) { _, isEmpty in
            if isEmpty && state.noticesOpen {
                state.noticesOpen = false
            }
        }
    }

    private func topSection(baseFont: Font, blockedMessage: String) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .top, spacing: 8) {
                ReportFlowLayout(spacing: 8) {
                    Button("Add Folder…") {
                        onAddFolder()
                    }
                    .font(baseFont)
                    .disabled(bridge.running)
                    .focusable(false)

                    Button("Add Files…") {
                        onAddFiles()
                    }
                    .font(baseFont)
                    .disabled(bridge.running)
                    .focusable(false)

                    Button("Clear") {
                        bridge.clearTargets()
                    }
                    .font(baseFont)
                    .disabled(bridge.running || bridge.targets.isEmpty)
                    .focusable(false)

                    optionsContent()
                }
                .frame(maxWidth: .infinity, alignment: .leading)

                runCancelButton(baseFont: baseFont, blockedMessage: blockedMessage)
            }

            if bridge.targets.isEmpty {
                Text("Add folders or MKV files to check.")
                    .font(baseFont)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            } else {
                ScrollView(.vertical) {
                    ReportFlowLayout(spacing: 6) {
                        ForEach(Array(bridge.targets.enumerated()), id: \.offset) { index, path in
                            targetChip(path: path, index: index, baseFont: baseFont)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .frame(maxHeight: 84)
                .fixedSize(horizontal: false, vertical: true)
            }

            if bridge.running {
                HStack(spacing: 8) {
                    if bridge.totalCount > 0 {
                        ProgressView(
                            value: Double(min(bridge.doneCount, bridge.totalCount)),
                            total: Double(max(1, bridge.totalCount))
                        )
                        .progressViewStyle(.linear)
                        .frame(maxWidth: .infinity)
                    } else {
                        ProgressView()
                            .progressViewStyle(.linear)
                            .frame(maxWidth: .infinity)
                    }

                    Text(
                        bridge.totalCount > 0
                            ? "\(bridge.doneCount) / \(bridge.totalCount) files"
                            : "Discovering…"
                    )
                    .font(baseFont.monospacedDigit())
                    .foregroundStyle(.secondary)
                    .fixedSize()
                }
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
    }

    @ViewBuilder
    private func runCancelButton(baseFont: Font, blockedMessage: String) -> some View {
        if bridge.running {
            Button(bridge.cancelling ? "Cancelling…" : "Cancel") {
                bridge.cancel()
            }
            .font(baseFont)
            .buttonStyle(.bordered)
            .disabled(bridge.cancelling)
            .focusable(false)
        } else {
            Button("Run") {
                bridge.run()
            }
            .font(baseFont)
            .buttonStyle(.borderedProminent)
            .disabled(bridge.targets.isEmpty || !blockedMessage.isEmpty)
            .focusable(false)
        }
    }

    private func targetChip(path: String, index: Int, baseFont: Font) -> some View {
        HStack(spacing: 4) {
            Text(path)
                .font(baseFont)
                .lineLimit(1)
                .truncationMode(.middle)
                .help(path)

            Button {
                bridge.removeTarget(index)
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(.secondary)
                    .frame(width: 16, height: 16)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(bridge.running)
            .focusable(false)
            .accessibilityLabel("Remove \(path)")
        }
        .padding(.leading, 7)
        .padding(.trailing, 4)
        .padding(.vertical, 3)
        .background(
            RoundedRectangle(cornerRadius: 4)
                .fill(Color.primary.opacity(0.06))
        )
        .overlay(
            RoundedRectangle(cornerRadius: 4)
                .stroke(Color(nsColor: .separatorColor), lineWidth: 1)
        )
    }

    private func actionBar(baseFont: Font, model: ToolReportModel) -> some View {
        let allLabel = model.allCount > 0 ? "All (\(model.allCount))" : "All"
        let issuesLabel = model.issuesCount > 0 ? "Issues only (\(model.issuesCount))" : "Issues only"

        return ReportFlowLayout(
            spacing: 8,
            observer: ReportFlowPlacementObserver { [weak state] metrics in
                if state?.actionBarLayout != metrics {
                    state?.actionBarLayout = metrics
                }
            }
        ) {
            Picker(
                "Filter",
                selection: Binding(
                    get: { model.issuesOnly },
                    set: { model.issuesOnly = $0 }
                )
            ) {
                Text(allLabel).tag(false)
                Text(issuesLabel).tag(true)
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .fixedSize()
            .accessibilityLabel("Report filter")

            Text(model.summaryText)
                .font(baseFont)
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .truncationMode(.tail)
                .help(model.summaryText)
                .layoutValue(key: ReportFlowSummaryKey.self, value: true)

            if state.copied {
                Text("Copied")
                    .font(baseFont)
                    .foregroundStyle(.secondary)
                    .fixedSize()
            }

            if !copyCommandsLabel.isEmpty {
                actionBarButton(
                    copyCommandsLabel,
                    baseFont: baseFont,
                    disabled: !bridge.canCopyCommands
                ) {
                    if ToolReportActions.copySyncCommands(from: bridge) {
                        state.showCopied()
                    }
                }
            }

            actionBarButton(
                "Copy Text",
                baseFont: baseFont,
                disabled: !bridge.hasReportOutput
            ) {
                if ToolReportActions.copyPlainTextReport(from: bridge) {
                    state.showCopied()
                }
            }

            actionBarButton(
                "Save Report…",
                baseFont: baseFont,
                disabled: !bridge.hasReportOutput,
                action: onSaveReport
            )
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
    }

    private func actionBarButton(
        _ title: String,
        baseFont: Font,
        disabled: Bool,
        action: @escaping () -> Void
    ) -> some View {
        // Explicit Text label font lets bordered AppKit buttons honor Settings.windowTextSize.
        Button(action: action) {
            Text(title)
                .font(baseFont)
        }
        .buttonStyle(.bordered)
        .fixedSize()
        .disabled(disabled)
        .focusable(false)
    }

    private func listPaneView(baseFont: Font, model: ToolReportModel, palette: PaletteColors) -> some View {
        let pointSize = settings.windowTextSize ?? Double(NSFont.systemFontSize)
        let smallFont = FindingRowFormatting.font(size: max(6.0, pointSize - 1.0))

        return ZStack {
            ScrollViewReader { proxy in
                ScrollView(.vertical) {
                    LazyVStack(spacing: 0) {
                        ForEach(Array(model.rows.enumerated()), id: \.element.id) { index, row in
                            if row.isHeader {
                                headerRow(
                                    row: row,
                                    index: index,
                                    baseFont: baseFont,
                                    smallFont: smallFont,
                                    palette: palette
                                )
                                .id(row.id)
                            } else {
                                let isSelected = model.selectedIndex == index
                                rowContent(row, index, isSelected)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                    .contentShape(Rectangle())
                                    .background(selectionBackground(isSelected: isSelected))
                                    .overlay(selectionBorder(isSelected: isSelected))
                                    .id(row.id)
                                    .onTapGesture {
                                        onReleaseFieldFocus()
                                        model.selectRow(at: index)
                                    }
                            }
                        }
                    }
                }
                .onChange(of: model.selectedRow?.selectionKey) { _, _ in
                    guard let row = model.selectedRow else {
                        return
                    }
                    proxy.scrollTo(row.id, anchor: nil)
                }
            }

            if model.rows.isEmpty {
                let emptyText: String = if bridge.running {
                    "Checking files…"
                } else if model.issuesOnly && model.allCount > 0 {
                    "No issues found."
                } else {
                    emptyListPrompt
                }
                Text(emptyText)
                    .font(baseFont)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                    .padding(12)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func headerRow(
        row: ToolReportRow,
        index: Int,
        baseFont: Font,
        smallFont: Font,
        palette: PaletteColors
    ) -> some View {
        VStack(spacing: 0) {
            if index > 0 {
                Divider()
            }
            HStack(spacing: 6) {
                Text(row.label)
                    .font(baseFont.bold())
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .frame(maxWidth: .infinity, alignment: .leading)

                if !row.truncatedWarning.isEmpty {
                    Text("truncated")
                        .font(smallFont)
                        .foregroundStyle(palette.warn)
                        .padding(.horizontal, 5)
                        .padding(.vertical, 1)
                        .background(
                            RoundedRectangle(cornerRadius: 3)
                                .fill(palette.warn.opacity(0.18))
                        )
                        .overlay(
                            RoundedRectangle(cornerRadius: 3)
                                .stroke(palette.warn.opacity(0.45), lineWidth: 1)
                        )
                        .fixedSize()
                }

                Text(row.headerBadgeText)
                    .font(baseFont)
                    .foregroundStyle(.secondary)
                    .fixedSize()
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 5)
            .background(Color.primary.opacity(0.05))
        }
    }

    private func inspectorPaneView(baseFont: Font, model: ToolReportModel) -> some View {
        let selected = model.selectedRow
        return ScrollViewReader { proxy in
            ScrollView(.vertical) {
                VStack(alignment: .leading, spacing: 0) {
                    Color.clear
                        .frame(height: 0)
                        .id("inspectorTop")

                    inspectorContent(selected)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .padding(12)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .onChange(of: selected?.selectionKey) { _, _ in
                proxy.scrollTo("inspectorTop", anchor: .top)
            }
        }
    }

    private func noticesDrawer(baseFont: Font, notices: [NoticeItem]) -> some View {
        VStack(spacing: 0) {
            Divider()
            ScrollView(.vertical) {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(notices) { notice in
                        Text(notice.label)
                            .font(baseFont)
                            .foregroundStyle(notice.kind == .error ? .primary : .secondary)
                            .fixedSize(horizontal: false, vertical: true)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(maxHeight: 140)
            .fixedSize(horizontal: false, vertical: true)
        }
    }

    private func footerBar(baseFont: Font, model: ToolReportModel) -> some View {
        let count = model.notices.count
        let noticeWord = Words.counted(UInt64(count), one: "notice", many: "notices")
        let toggleLabel = (state.noticesOpen ? "▾ " : "▸ ") + noticeWord

        return HStack(spacing: 8) {
            Text(bridge.statusText)
                .font(baseFont)
                .lineLimit(1)
                .truncationMode(.tail)
                .help(bridge.statusText)
                .frame(maxWidth: .infinity, alignment: .leading)

            if count > 0 {
                Button(toggleLabel) {
                    state.noticesOpen.toggle()
                }
                .font(baseFont)
                .buttonStyle(.borderless)
                .focusable(false)
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 5)
    }

    private func selectionBackground(isSelected: Bool) -> some View {
        RoundedRectangle(cornerRadius: 4)
            .fill(isSelected ? Color.accentColor.opacity(0.22) : Color.clear)
            .padding(.horizontal, 2)
    }

    private func selectionBorder(isSelected: Bool) -> some View {
        RoundedRectangle(cornerRadius: 4)
            .stroke(isSelected ? Color.accentColor.opacity(0.9) : Color.clear, lineWidth: 1)
            .padding(.horizontal, 2)
    }
}

// MARK: - Split View & Flow Layout

/// `NSSplitView` subclass that applies stored `reportListWidth` before layout without recursion.
final class ReportObservingSplitView: NSSplitView {
    var onBeforeLayout: (() -> Void)?

    override func layout() {
        onBeforeLayout?()
        super.layout()
    }
}

/// `NSSplitView` bridge persisting shared `reportListWidth` across tool windows without resizing jumps.
struct ReportSplitView<ListPane: View, InspectorPane: View>: NSViewRepresentable {
    let geometryStore: WindowGeometryStore
    let restoreToken: Int
    let listPane: ListPane
    let inspectorPane: InspectorPane

    func makeCoordinator() -> Coordinator {
        Coordinator(geometryStore: geometryStore)
    }

    func makeNSView(context: Context) -> ReportObservingSplitView {
        let splitView = ReportObservingSplitView(frame: .zero)
        splitView.isVertical = true
        splitView.dividerStyle = .thin
        splitView.delegate = context.coordinator

        let listHost = NSHostingView(rootView: listPane)
        listHost.sizingOptions = []
        let inspectorHost = NSHostingView(rootView: inspectorPane)
        inspectorHost.sizingOptions = []

        context.coordinator.listHost = listHost
        context.coordinator.inspectorHost = inspectorHost
        context.coordinator.splitView = splitView
        context.coordinator.lastRestoreToken = restoreToken
        context.coordinator.needsApplyStoredWidth = true

        splitView.addArrangedSubview(listHost)
        splitView.addArrangedSubview(inspectorHost)
        splitView.setHoldingPriority(.defaultLow + 20, forSubviewAt: 0)
        splitView.setHoldingPriority(.defaultLow, forSubviewAt: 1)

        splitView.onBeforeLayout = { [weak coordinator = context.coordinator, weak splitView] in
            MainActor.assumeIsolated {
                guard let coordinator, let splitView else {
                    return
                }
                coordinator.applyStoredWidthIfNeeded(on: splitView, allowNeedsLayout: false)
            }
        }
        context.coordinator.applyStoredWidthIfNeeded(on: splitView, allowNeedsLayout: true)
        return splitView
    }

    func sizeThatFits(_ proposal: ProposedViewSize, nsView: ReportObservingSplitView, context: Context) -> CGSize? {
        let minWidth = WindowGeometryStore.minReportListWidth + ReportWindowShell.minimumInspectorWidth + nsView.dividerThickness
        let width = max(minWidth, proposal.width ?? minWidth)
        let height = max(120, proposal.height ?? 240)
        return CGSize(width: width, height: height)
    }

    func updateNSView(_ splitView: ReportObservingSplitView, context: Context) {
        context.coordinator.listHost?.rootView = listPane
        context.coordinator.inspectorHost?.rootView = inspectorPane
        if context.coordinator.lastRestoreToken != restoreToken {
            context.coordinator.lastRestoreToken = restoreToken
            context.coordinator.needsApplyStoredWidth = true
            splitView.needsLayout = true
            context.coordinator.applyStoredWidthIfNeeded(on: splitView, allowNeedsLayout: true)
        }
    }

    @MainActor
    final class Coordinator: NSObject, NSSplitViewDelegate {
        private let geometryStore: WindowGeometryStore
        weak var splitView: ReportObservingSplitView?
        var listHost: NSHostingView<ListPane>?
        var inspectorHost: NSHostingView<InspectorPane>?
        var lastRestoreToken: Int = 0
        var needsApplyStoredWidth = true
        private var lastSplitWidth: CGFloat = 0
        private var isApplyingStoredWidth = false

        init(geometryStore: WindowGeometryStore) {
            self.geometryStore = geometryStore
        }

        func applyStoredWidthIfNeeded(on splitView: NSSplitView, allowNeedsLayout: Bool) {
            guard splitView.bounds.width > 1 else {
                return
            }
            let widthChanged = abs(splitView.bounds.width - lastSplitWidth) > 0.5
            guard needsApplyStoredWidth || widthChanged else {
                return
            }
            needsApplyStoredWidth = false
            lastSplitWidth = splitView.bounds.width
            setDividerPosition(geometryStore.reportListWidth, on: splitView, allowNeedsLayout: allowNeedsLayout)
        }

        private func setDividerPosition(_ width: CGFloat, on splitView: NSSplitView, allowNeedsLayout: Bool) {
            isApplyingStoredWidth = true
            let maxWidth = max(
                WindowGeometryStore.minReportListWidth,
                splitView.bounds.width - splitView.dividerThickness - ReportWindowShell.minimumInspectorWidth
            )
            let clamped = min(max(width, WindowGeometryStore.minReportListWidth), maxWidth)
            splitView.setPosition(clamped, ofDividerAt: 0)
            if allowNeedsLayout {
                splitView.needsLayout = true
            }
            isApplyingStoredWidth = false
        }

        func splitView(_ splitView: NSSplitView, constrainMinCoordinate proposedMinimumPosition: CGFloat, ofSubviewAt dividerIndex: Int) -> CGFloat {
            max(proposedMinimumPosition, WindowGeometryStore.minReportListWidth)
        }

        func splitView(_ splitView: NSSplitView, constrainMaxCoordinate proposedMaximumPosition: CGFloat, ofSubviewAt dividerIndex: Int) -> CGFloat {
            let maxByInspector = splitView.bounds.width - splitView.dividerThickness - ReportWindowShell.minimumInspectorWidth
            return min(proposedMaximumPosition, max(WindowGeometryStore.minReportListWidth, maxByInspector))
        }

        func splitView(_ splitView: NSSplitView, shouldAdjustSizeOfSubview view: NSView) -> Bool {
            view !== splitView.subviews.first
        }

        func splitViewDidResizeSubviews(_ notification: Notification) {
            guard !isApplyingStoredWidth,
                  !needsApplyStoredWidth,
                  let splitView,
                  splitView.bounds.width > 1,
                  !(splitView.window?.inLiveResize ?? false),
                  abs(splitView.bounds.width - lastSplitWidth) <= 0.5,
                  let listView = splitView.subviews.first
            else {
                return
            }
            let width = listView.frame.width
            guard width >= WindowGeometryStore.minReportListWidth - 0.5 else {
                return
            }
            if abs(geometryStore.reportListWidth - width) > 0.5 {
                geometryStore.reportListWidth = round(width)
            }
        }
    }
}

/// Marks a flexible summary item inside `ReportFlowLayout` that fills spare single-line width when >= 120 pt.
private struct ReportFlowSummaryKey: LayoutValueKey {
    static let defaultValue = false
}

/// Observes resolved flow-layout metrics without making the layout type take a trailing closure in `init`.
struct ReportFlowPlacementObserver: Sendable {
    let onPlacement: @MainActor @Sendable (ReportFlowLayoutMetrics) -> Void
}

/// Flow layout wrapping whole items across lines while clamping oversized items to available width.
struct ReportFlowLayout: Layout {
    static let minimumSingleLineSummaryWidth: CGFloat = 120

    var spacing: CGFloat = 8
    var observer: ReportFlowPlacementObserver? = nil

    struct Placement {
        let frames: [CGRect]
        let totalSize: CGSize
    }

    static func solvePlacement(
        itemSizes: [CGSize],
        summaryIndex: Int?,
        availableWidth: CGFloat?,
        spacing: CGFloat,
        fitSummary: (CGFloat) -> CGSize
    ) -> Placement {
        let finiteWidth = availableWidth ?? .infinity
        var sizes = itemSizes
        if let summaryIndex, finiteWidth.isFinite, sizes[summaryIndex].width > finiteWidth {
            let clamped = fitSummary(finiteWidth)
            sizes[summaryIndex] = CGSize(width: min(clamped.width, finiteWidth), height: clamped.height)
        }

        if let summaryIndex, finiteWidth.isFinite {
            var fixedWidth: CGFloat = 0
            var fixedCount = 0
            for (index, size) in sizes.enumerated() where index != summaryIndex {
                fixedWidth += size.width
                fixedCount += 1
            }
            let spare = finiteWidth - fixedWidth - CGFloat(fixedCount) * spacing
            if spare >= Self.minimumSingleLineSummaryWidth {
                if sizes[summaryIndex].width > spare {
                    let fitted = fitSummary(spare)
                    sizes[summaryIndex] = CGSize(width: min(fitted.width, spare), height: fitted.height)
                }
                let lineHeight = sizes.reduce(CGFloat(0)) { max($0, $1.height) }
                var frames = Array(repeating: CGRect.zero, count: sizes.count)
                var x: CGFloat = 0
                for index in sizes.indices {
                    let size = sizes[index]
                    let y = (lineHeight - size.height) / 2
                    if index == summaryIndex {
                        frames[index] = CGRect(x: x, y: y, width: min(size.width, spare), height: size.height)
                        x += spare + spacing
                    } else {
                        frames[index] = CGRect(x: x, y: y, width: size.width, height: size.height)
                        x += size.width + spacing
                    }
                }
                return Placement(
                    frames: frames,
                    totalSize: CGSize(width: ceil(finiteWidth), height: ceil(lineHeight))
                )
            }
        }

        struct LineEntry {
            let index: Int
            let size: CGSize
        }

        var lines: [[LineEntry]] = []
        var currentLine: [LineEntry] = []
        var currentWidth: CGFloat = 0
        var maxLineWidth: CGFloat = 0

        for (index, size) in sizes.enumerated() {
            if index == summaryIndex && size.width <= 0.5 {
                continue
            }
            if !currentLine.isEmpty && currentWidth + spacing + size.width > finiteWidth + 0.01 {
                maxLineWidth = max(maxLineWidth, currentWidth)
                lines.append(currentLine)
                currentLine = [LineEntry(index: index, size: size)]
                currentWidth = size.width
            } else {
                currentWidth = currentLine.isEmpty ? size.width : currentWidth + spacing + size.width
                currentLine.append(LineEntry(index: index, size: size))
            }
        }
        if !currentLine.isEmpty {
            maxLineWidth = max(maxLineWidth, currentWidth)
            lines.append(currentLine)
        }

        var frames = Array(repeating: CGRect.zero, count: sizes.count)
        var y: CGFloat = 0
        for (lineIdx, line) in lines.enumerated() {
            if lineIdx > 0 {
                y += spacing
            }
            let lineHeight = line.reduce(CGFloat(0)) { max($0, $1.size.height) }
            var x: CGFloat = 0
            for entry in line {
                let itemY = y + (lineHeight - entry.size.height) / 2
                frames[entry.index] = CGRect(x: x, y: itemY, width: entry.size.width, height: entry.size.height)
                x += entry.size.width + spacing
            }
            y += lineHeight
        }

        let resolvedWidth = availableWidth ?? ceil(maxLineWidth)
        return Placement(
            frames: frames,
            totalSize: CGSize(width: ceil(resolvedWidth), height: ceil(y))
        )
    }

    private func computePlacement(proposalWidth: CGFloat?, subviews: Subviews) -> Placement {
        let availableWidth = proposalWidth ?? .infinity
        let summaryIndex = subviews.firstIndex { $0[ReportFlowSummaryKey.self] }

        var sizes: [CGSize] = []
        sizes.reserveCapacity(subviews.count)
        for subview in subviews {
            let natural = subview.sizeThatFits(.unspecified)
            if availableWidth.isFinite && natural.width > availableWidth {
                sizes.append(subview.sizeThatFits(ProposedViewSize(width: availableWidth, height: nil)))
            } else {
                sizes.append(natural)
            }
        }

        return Self.solvePlacement(
            itemSizes: sizes,
            summaryIndex: summaryIndex,
            availableWidth: proposalWidth,
            spacing: spacing,
            fitSummary: { width in
                guard let summaryIndex else {
                    return .zero
                }
                return subviews[summaryIndex].sizeThatFits(ProposedViewSize(width: width, height: nil))
            }
        )
    }

    func sizeThatFits(
        proposal: ProposedViewSize,
        subviews: Subviews,
        cache: inout ()
    ) -> CGSize {
        computePlacement(proposalWidth: proposal.width, subviews: subviews).totalSize
    }

    func placeSubviews(
        in bounds: CGRect,
        proposal: ProposedViewSize,
        subviews: Subviews,
        cache: inout ()
    ) {
        let width = max(0, bounds.width)
        let placement = computePlacement(proposalWidth: width, subviews: subviews)
        for (index, subview) in subviews.enumerated() {
            let frame = placement.frames[index]
            subview.place(
                at: CGPoint(x: bounds.minX + frame.minX, y: bounds.minY + frame.minY),
                anchor: .topLeading,
                proposal: ProposedViewSize(frame.size)
            )
        }
        if let observer {
            let metrics = ReportFlowLayoutMetrics(availableWidth: width, itemFrames: placement.frames)
            Task { @MainActor in
                observer.onPlacement(metrics)
            }
        }
    }
}

// MARK: - Shared Tool Report Subviews

/// Palette-toned rounded verdict pill shared across Timing, Audio, and Retime lists and inspectors.
struct ToolVerdictPill: View {
    let text: String
    let tone: Color
    let font: Font

    var body: some View {
        Text(text)
            .font(font)
            .foregroundStyle(tone)
            .lineLimit(1)
            .truncationMode(.tail)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(
                RoundedRectangle(cornerRadius: 3)
                    .fill(tone.opacity(0.16))
            )
            .overlay(
                RoundedRectangle(cornerRadius: 3)
                    .stroke(tone.opacity(0.45), lineWidth: 1)
            )
    }
}

/// Monospace `--sync` chip displayed on rows that carry an `mkvmerge --sync` command.
struct ToolSyncTag: View {
    let pointSize: Double

    var body: some View {
        let tagFont = Font.system(size: max(6.0, pointSize - 1.0), design: .monospaced)
        Text("--sync")
            .font(tagFont)
            .opacity(0.85)
            .padding(.horizontal, 4)
            .padding(.vertical, 1)
            .background(
                RoundedRectangle(cornerRadius: 3)
                    .fill(Color.primary.opacity(0.08))
            )
            .overlay(
                RoundedRectangle(cornerRadius: 3)
                    .stroke(Color(nsColor: .separatorColor), lineWidth: 1)
            )
            .fixedSize()
    }
}

/// Shared track/error/empty row layout used by Timing, Audio, and Retime report lists.
struct ToolListRowView: View {
    let primaryText: String
    let dimmedPrimary: Bool
    let hasSyncCommand: Bool
    let verdictText: String
    let verdictTone: Color
    let pointSize: Double

    var body: some View {
        let baseFont = Font.system(size: pointSize)

        HStack(spacing: 6) {
            Text(primaryText)
                .font(baseFont)
                .opacity(dimmedPrimary ? 0.75 : 1.0)
                .lineLimit(1)
                .truncationMode(.tail)
                .frame(maxWidth: .infinity, alignment: .leading)
                .layoutPriority(1)

            if hasSyncCommand {
                ToolSyncTag(pointSize: pointSize)
            }

            ToolVerdictPill(text: verdictText, tone: verdictTone, font: baseFont)
                .fixedSize()
                .layoutPriority(2)
        }
        .padding(.leading, 16)
        .padding(.trailing, 8)
        .padding(.vertical, 5)
    }
}

/// Bordered warning frame rendered when an MKV file header/cue scan hit truncation.
struct ToolTruncatedBanner: View {
    let message: String
    let font: Font
    let tone: Color

    var body: some View {
        if !message.isEmpty {
            Text(message)
                .font(font)
                .foregroundStyle(tone)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(8)
                .background(
                    RoundedRectangle(cornerRadius: 5)
                        .fill(tone.opacity(0.10))
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 5)
                        .stroke(tone.opacity(0.45), lineWidth: 1)
                )
        }
    }
}

/// Shared inspector body for file-level error and empty-track rows.
struct ToolFileStatusInspectorView: View {
    let row: ToolReportRow
    let verdictTone: Color
    let palette: PaletteColors
    let pointSize: Double

    var body: some View {
        let bodyFont = Font.system(size: pointSize)
        let titleFont = Font.system(size: pointSize + 2.0, weight: .bold)
        let detailMessage = row.isError ? row.errorText : row.detail

        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Text(row.label)
                    .font(titleFont)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .frame(maxWidth: .infinity, alignment: .leading)

                ToolVerdictPill(text: row.verdictLabel, tone: verdictTone, font: bodyFont)
                    .fixedSize()
            }

            Text(row.path)
                .font(bodyFont)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)

            ToolTruncatedBanner(message: row.truncatedWarning, font: bodyFont, tone: palette.warn)

            if !detailMessage.isEmpty {
                Text(detailMessage)
                    .font(bodyFont)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// Read-only monospace `mkvmerge --sync` copy box with transient `"Copied"` feedback.
struct ToolSyncCommandBox: View {
    let heading: String
    let command: String
    let resetToken: ToolReportRow.SelectionKey?
    let pointSize: Double

    @SwiftUI.State private var copied = false
    @SwiftUI.State private var resetTask: Task<Void, Never>?

    var body: some View {
        if !command.isEmpty {
            let bodyFont = Font.system(size: pointSize)

            VStack(alignment: .leading, spacing: 4) {
                Text(heading)
                    .font(bodyFont.bold())
                    .opacity(0.8)

                HStack(spacing: 8) {
                    ToolMonospaceReadOnlyField(text: command, pointSize: pointSize, accessibilityName: heading)
                        .frame(maxWidth: .infinity)

                    Button(copied ? "Copied" : "Copy") {
                        if ToolReportActions.copyString(command) {
                            copied = true
                            resetTask?.cancel()
                            resetTask = Task { @MainActor in
                                try? await Task.sleep(for: .milliseconds(2500))
                                guard !Task.isCancelled else {
                                    return
                                }
                                copied = false
                            }
                        }
                    }
                    .font(bodyFont)
                    .buttonStyle(.bordered)
                    .focusable(false)
                }
            }
            .onChange(of: resetToken) { _, _ in
                resetTask?.cancel()
                resetTask = nil
                copied = false
            }
            .onDisappear {
                resetTask?.cancel()
                resetTask = nil
            }
        }
    }
}

/// AppKit read-only selectable monospace `NSTextField` enabling drag-selection and `⌘C` copy.
struct ToolMonospaceReadOnlyField: NSViewRepresentable {
    let text: String
    let pointSize: Double
    let accessibilityName: String

    func makeNSView(context: Context) -> NSTextField {
        let field = NSTextField(string: text)
        field.isEditable = false
        field.isSelectable = true
        field.isBezeled = true
        field.bezelStyle = .roundedBezel
        field.usesSingleLineMode = true
        field.cell?.isScrollable = true
        field.cell?.wraps = false
        field.lineBreakMode = .byClipping
        field.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        field.setContentHuggingPriority(.defaultLow, for: .horizontal)
        field.setContentHuggingPriority(.required, for: .vertical)
        field.font = NSFont.monospacedSystemFont(ofSize: pointSize, weight: .regular)
        field.setAccessibilityLabel(accessibilityName)
        return field
    }

    func updateNSView(_ field: NSTextField, context: Context) {
        if field.stringValue != text {
            field.stringValue = text
        }
        let targetFont = NSFont.monospacedSystemFont(ofSize: pointSize, weight: .regular)
        if field.font != targetFont {
            field.font = targetFont
        }
        field.setAccessibilityLabel(accessibilityName)
    }

    func sizeThatFits(_ proposal: ProposedViewSize, nsView: NSTextField, context: Context) -> CGSize? {
        let width = max(80, proposal.width ?? 220)
        return CGSize(width: width, height: ceil(nsView.fittingSize.height))
    }
}

/// Native single-line `Languages:` `NSTextField` handling `Return` to run and `Esc` to return focus to the report list.
struct ToolLanguagesField: NSViewRepresentable {
    @Binding var text: String
    let enabled: Bool
    let placeholder: String
    let pointSize: Double
    let onSubmit: () -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(parent: self)
    }

    func makeNSView(context: Context) -> NSTextField {
        let field = NSTextField(string: text)
        field.delegate = context.coordinator
        field.placeholderString = placeholder
        field.isEditable = true
        field.isEnabled = enabled
        field.isBezeled = true
        field.bezelStyle = .roundedBezel
        field.usesSingleLineMode = true
        field.cell?.isScrollable = true
        field.cell?.wraps = false
        field.lineBreakMode = .byClipping
        field.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        field.setContentHuggingPriority(.defaultLow, for: .horizontal)
        field.setContentHuggingPriority(.required, for: .vertical)
        field.font = NSFont.systemFont(ofSize: pointSize)
        field.setAccessibilityLabel("Languages")
        return field
    }

    func updateNSView(_ field: NSTextField, context: Context) {
        context.coordinator.parent = self
        if field.stringValue != text {
            field.stringValue = text
        }
        if field.isEnabled != enabled {
            field.isEnabled = enabled
            if !enabled, let window = field.window,
               window.firstResponder === field || window.firstResponder === field.currentEditor() {
                window.makeFirstResponder(nil)
            }
        }
        if field.placeholderString != placeholder {
            field.placeholderString = placeholder
        }
        let targetFont = NSFont.systemFont(ofSize: pointSize)
        if field.font != targetFont {
            field.font = targetFont
        }
    }

    func sizeThatFits(_ proposal: ProposedViewSize, nsView: NSTextField, context: Context) -> CGSize? {
        let font = NSFont.systemFont(ofSize: pointSize)
        let placeholderWidth = ceil((placeholder as NSString).size(withAttributes: [.font: font]).width)
        let preferredWidth = max(180, placeholderWidth + 20)
        let width: CGFloat = if let proposed = proposal.width, proposed.isFinite {
            max(120, min(preferredWidth, proposed))
        } else {
            preferredWidth
        }
        return CGSize(width: width, height: ceil(nsView.fittingSize.height))
    }

    @MainActor
    final class Coordinator: NSObject, NSTextFieldDelegate {
        var parent: ToolLanguagesField

        init(parent: ToolLanguagesField) {
            self.parent = parent
        }

        func controlTextDidChange(_ obj: Notification) {
            guard let field = obj.object as? NSTextField else {
                return
            }
            if parent.text != field.stringValue {
                parent.text = field.stringValue
            }
        }

        func control(_ control: NSControl, textView: NSTextView, doCommandBy commandSelector: Selector) -> Bool {
            if commandSelector == #selector(NSResponder.insertNewline(_:)) {
                parent.onSubmit()
                return true
            }
            if commandSelector == #selector(NSResponder.cancelOperation(_:)) {
                control.window?.makeFirstResponder(nil)
                return true
            }
            return false
        }
    }
}
