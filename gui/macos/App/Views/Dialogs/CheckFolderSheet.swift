import AppKit
import Observation
import SubcheckCore
import SwiftUI

/// Form state and request builder for Check a Folder… (`⌘N`).
@MainActor
@Observable
final class CheckFolderFormModel {
    struct LlmOption: Identifiable, Equatable, Hashable, Sendable {
        let value: String
        let label: String

        var id: String { value }
    }

    static let ollamaSentinel = "__ollama__"

    var paths: [String] = []
    private(set) var llmOptions: [LlmOption] = []
    var selectedLlmValue: String = ollamaSentinel
    var ollamaModel: String = ""
    var langsText: String = "eng"
    var force: Bool = false
    private(set) var asrConfigured: Bool = false
    var userAsrChecked: Bool = false
    var asrOnly: Bool = false
    private(set) var configError: String = ""

    var isOllama: Bool {
        selectedLlmValue == Self.ollamaSentinel
    }

    var effectiveAsrOnly: Bool {
        asrConfigured && asrOnly
    }

    var effectiveAsrEnabled: Bool {
        asrConfigured && (effectiveAsrOnly || userAsrChecked)
    }

    var canStart: Bool {
        guard !paths.isEmpty else {
            return false
        }
        if effectiveAsrOnly {
            return true
        }
        return !isOllama || !ollamaModel.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    func load(from config: ScanConfig, settings: AppSettings, initialPaths: [String] = []) {
        var values: [String] = []
        var options: [LlmOption] = []
        let defaultLlm = config.defaultLlm

        func appendOption(_ raw: String) {
            guard !raw.isEmpty, !values.contains(raw) else {
                return
            }
            values.append(raw)
            let label = raw == defaultLlm ? "\(raw) (default)" : raw
            options.append(LlmOption(value: raw, label: label))
        }

        for entry in config.entries {
            appendOption(entry)
        }
        for preset in config.presets {
            appendOption(preset)
        }
        options.append(LlmOption(value: Self.ollamaSentinel, label: "Ollama model…"))

        llmOptions = options
        configError = config.configError ?? ""
        asrConfigured = config.asrConfigured
        paths = []
        ollamaModel = ""
        let savedLangs = settings.lastScanLangs?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        langsText = savedLangs.isEmpty ? "eng" : savedLangs
        force = false
        userAsrChecked = config.asrEnabled
        asrOnly = false

        var selected = false
        if let savedLlm = settings.lastScanLlm?.trimmingCharacters(in: .whitespacesAndNewlines),
           !savedLlm.isEmpty
        {
            if savedLlm.hasPrefix("ollama:") {
                let savedModel = savedLlm
                    .dropFirst("ollama:".count)
                    .trimmingCharacters(in: .whitespacesAndNewlines)
                if !savedModel.isEmpty {
                    selectedLlmValue = Self.ollamaSentinel
                    ollamaModel = savedModel
                    selected = true
                }
            } else if savedLlm != Self.ollamaSentinel, values.contains(savedLlm) {
                selectedLlmValue = savedLlm
                selected = true
            }
        }

        if !selected {
            if defaultLlm.hasPrefix("ollama:") {
                selectedLlmValue = Self.ollamaSentinel
                ollamaModel = String(defaultLlm.dropFirst("ollama:".count))
            } else if values.contains(defaultLlm) {
                selectedLlmValue = defaultLlm
            } else {
                selectedLlmValue = options.first?.value ?? Self.ollamaSentinel
            }
        }

        if !initialPaths.isEmpty {
            addPaths(initialPaths)
            if let first = paths.first,
               let scanDir = SessionBridge.scanDirForPath(first)
            {
                settings.lastScanDir = scanDir
            }
        }
    }

    func applyDroppedPaths(_ droppedPaths: [String], settings: AppSettings) {
        guard !droppedPaths.isEmpty else {
            return
        }
        addPaths(droppedPaths)
        if let scanDir = SessionBridge.scanDirForPath(droppedPaths[0]) {
            settings.lastScanDir = scanDir
        }
    }

    func addPaths(_ newPaths: [String]) {
        // A drop can bring thousands of files: what the list already holds is looked up in a
        // set, not by a scan of the list for each path, and the list is assigned once.
        var seen = Set(paths)
        var merged = paths
        for raw in newPaths where !raw.isEmpty {
            if seen.insert(raw).inserted {
                merged.append(raw)
            }
        }
        if merged.count != paths.count {
            paths = merged
        }
    }

    func removePath(at index: Int) {
        guard paths.indices.contains(index) else {
            return
        }
        paths.remove(at: index)
    }

    func parsedLanguages() -> [String] {
        langsText
            .split { $0 == "," || $0.isWhitespace }
            .map(String.init)
            .filter { !$0.isEmpty }
    }

    func buildRequest() -> ScanRequest {
        let trimmedOllama = ollamaModel.trimmingCharacters(in: .whitespacesAndNewlines)
        let llm: String? = effectiveAsrOnly
            ? nil
            : (isOllama ? "ollama:\(trimmedOllama)" : selectedLlmValue)
        return ScanRequest(
            paths: paths,
            llm: llm,
            langs: parsedLanguages(),
            force: force,
            asrEnabled: effectiveAsrEnabled,
            asrOnly: effectiveAsrOnly
        )
    }

    @discardableResult
    func submit(bridge: SessionBridge, settings: AppSettings) -> Bool {
        guard canStart, bridge.canStartScan else {
            return false
        }
        let request = buildRequest()
        settings.lastScanLangs = langsText
        // Keep the remembered LLM across ASR-only runs so switching back restores it.
        if !request.asrOnly, let llm = request.llm, !llm.isEmpty {
            settings.lastScanLlm = llm
        }
        bridge.startScan(request)
        return true
    }
}

/// Native modal sheet for File ▸ Check a Folder… (`⌘N`).
struct CheckFolderSheet: View {
    let bridge: SessionBridge
    let settings: AppSettings
    let coordinator: MainSheetCoordinator
    let loadConfig: () -> ScanConfig
    let onClose: () -> Void
    let initialPaths: [String]

    @SwiftUI.State private var form: CheckFolderFormModel
    @SwiftUI.State private var hostWindow: NSWindow?
    @SwiftUI.State private var didLoadConfig = false
    @SwiftUI.State private var isDropTargeted = false

    init(
        bridge: SessionBridge,
        settings: AppSettings,
        coordinator: MainSheetCoordinator,
        loadConfig: @escaping () -> ScanConfig = { SubcheckCore.scanConfig() },
        onClose: @escaping () -> Void,
        initialPaths: [String] = [],
        form: CheckFolderFormModel = CheckFolderFormModel()
    ) {
        self.bridge = bridge
        self.settings = settings
        self.coordinator = coordinator
        self.loadConfig = loadConfig
        self.onClose = onClose
        self.initialPaths = initialPaths
        _form = SwiftUI.State(initialValue: form)
    }

    var body: some View {
        let baseFont = FindingRowFormatting.font(size: settings.windowTextSize)
        let boldFont = FindingRowFormatting.font(size: settings.windowTextSize, weight: .semibold)
        let pointSize = settings.windowTextSize ?? Double(NSFont.systemFontSize)
        let lineHeight = ceil(NSLayoutManager().defaultLineHeight(for: NSFont.systemFont(ofSize: pointSize)))
        let listHeight = max(lineHeight + 24, min(CGFloat(max(form.paths.count, 1)) * (lineHeight + 14) + 12, 160))

        ScanDropHost(
            canAcceptDrop: { coordinator.openFilePanelCount == 0 && bridge.fatalText.isEmpty },
            onTargetedChange: { isDropTargeted = $0 },
            onDropPaths: { form.applyDroppedPaths($0, settings: settings) }
        ) {
            DialogSheetScaffold(
                title: "Check a Folder",
                windowTextSize: settings.windowTextSize,
                baseWidth: 540,
                minContentHeight: 280,
                maxContentHeight: 540,
                scrollable: true
            ) {
                VStack(alignment: .leading, spacing: 10) {
                    Text("Files or folders")
                        .font(boldFont)

                    pathListBox(baseFont: baseFont, height: listHeight)

                    HStack(spacing: 8) {
                        Button("Add Folder…") {
                            pickFolders()
                        }
                        .font(baseFont)

                        Button("Add MKV Files…") {
                            pickMKVFiles()
                        }
                        .font(baseFont)
                    }

                    Text("LLM")
                        .font(boldFont)
                        .padding(.top, 4)

                    Picker("LLM", selection: $form.selectedLlmValue) {
                        ForEach(form.llmOptions) { option in
                            Text(option.label).tag(option.value)
                        }
                    }
                    .labelsHidden()
                    .disabled(form.effectiveAsrOnly)

                    if form.isOllama {
                        TextField("e.g. qwen2.5:14b", text: $form.ollamaModel)
                            .textFieldStyle(.roundedBorder)
                            .disabled(form.effectiveAsrOnly)
                            .accessibilityLabel("Ollama model")
                            .onSubmit {
                                startCheckIfReady()
                            }
                    }

                    if !form.configError.isEmpty {
                        Text(form.configError)
                            .font(baseFont)
                            .foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }

                    Text("Languages")
                        .font(boldFont)
                        .padding(.top, 4)

                    TextField("e.g. eng, und", text: $form.langsText)
                        .textFieldStyle(.roundedBorder)
                        .accessibilityLabel("Languages")
                        .onSubmit {
                            startCheckIfReady()
                        }

                    Text("ISO 639-2 codes, e.g. eng, und")
                        .font(baseFont)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)

                    Toggle("Recheck files unchanged since last scan", isOn: $form.force)
                        .padding(.top, 4)

                    if form.asrConfigured {
                        Toggle(
                            "Run ASR subtitle retiming",
                            isOn: Binding(
                                get: { form.asrOnly || form.userAsrChecked },
                                set: { form.userAsrChecked = $0 }
                            )
                        )
                        .disabled(form.asrOnly)

                        Toggle("ASR + timing only (skip LLM)", isOn: $form.asrOnly)
                    }
                }
            } footer: {
                Spacer(minLength: 0)

                Button("Cancel", role: .cancel) {
                    onClose()
                }
                .keyboardShortcut(.cancelAction)

                Button("Start Check") {
                    startCheckIfReady()
                }
                .buttonStyle(.borderedProminent)
                .disabled(!form.canStart || !bridge.canStartScan)
            }
            .overlay {
                if isDropTargeted {
                    ScanDropHighlightOverlay()
                }
            }
        }
        .background(
            WindowReader { window in
                hostWindow = window
            }
        )
        .onAppear {
            if !didLoadConfig {
                didLoadConfig = true
                form.load(from: loadConfig(), settings: settings, initialPaths: initialPaths)
            }
        }
    }

    private func pathListBox(baseFont: Font, height: CGFloat) -> some View {
        ZStack {
            if form.paths.isEmpty {
                Text("No folders or files selected")
                    .font(baseFont)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, 12)
            } else {
                ScrollView(.vertical) {
                    VStack(alignment: .leading, spacing: 4) {
                        ForEach(Array(form.paths.enumerated()), id: \.offset) { index, path in
                            HStack(spacing: 6) {
                                Text(path)
                                    .font(baseFont)
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                    .help(path)

                                Button {
                                    form.removePath(at: index)
                                } label: {
                                    Image(systemName: "xmark")
                                        .font(.system(size: 10, weight: .semibold))
                                        .foregroundStyle(.secondary)
                                        .frame(width: 20, height: 20)
                                        .contentShape(Rectangle())
                                }
                                .buttonStyle(.plain)
                                .accessibilityLabel("Remove \(path)")
                            }
                            .padding(.horizontal, 8)
                            .padding(.vertical, 3)
                        }
                    }
                    .padding(.vertical, 4)
                }
            }
        }
        .frame(maxWidth: .infinity)
        .frame(height: height)
        .background(
            RoundedRectangle(cornerRadius: 6)
                .fill(Color(nsColor: .textBackgroundColor))
        )
        .overlay(
            RoundedRectangle(cornerRadius: 6)
                .stroke(Color(nsColor: .separatorColor), lineWidth: 1)
        )
    }

    private func pickFolders() {
        FilePanelPresenter.openFolder(
            title: "Add Folder",
            initialDirectory: settings.lastScanFolderURL(),
            allowsMultiple: true,
            hostWindow: hostWindow,
            coordinator: coordinator
        ) { urls in
            let selectedPaths = urls.map(\.path).filter { !$0.isEmpty }
            guard !selectedPaths.isEmpty else {
                return
            }
            form.addPaths(selectedPaths)
            if selectedPaths.count == 1 {
                settings.lastScanDir = selectedPaths[0]
            } else if let firstURL = urls.first {
                settings.lastScanDir = firstURL.deletingLastPathComponent().path
            }
        }
    }

    private func pickMKVFiles() {
        FilePanelPresenter.openMKVFiles(
            title: "Add MKV Files",
            initialDirectory: settings.lastScanFolderURL(),
            allowsMultiple: true,
            hostWindow: hostWindow,
            coordinator: coordinator
        ) { urls in
            let selectedPaths = urls.map(\.path).filter { !$0.isEmpty }
            guard !selectedPaths.isEmpty else {
                return
            }
            form.addPaths(selectedPaths)
            if let firstParent = urls.first?.deletingLastPathComponent().path, !firstParent.isEmpty {
                settings.lastScanDir = firstParent
            }
        }
    }

    private func startCheckIfReady() {
        if form.submit(bridge: bridge, settings: settings) {
            onClose()
        }
    }
}
