import AppKit
import SubcheckCore
import SwiftUI

/// Keeps `AsrModelsSheet`'s destination folder field aligned with `AsrModelsBridge.destDir` without clobbering raw user typing.
@MainActor
struct AsrModelsDirSync: Equatable {
    var text: String = ""
    private var pendingFieldNormalizedDir: String?

    mutating func reset(to bridgeDir: String) {
        pendingFieldNormalizedDir = nil
        if text != bridgeDir {
            text = bridgeDir
        }
    }

    mutating func prepareForExternalSelection() {
        pendingFieldNormalizedDir = nil
    }

    mutating func applyFieldEdit(_ newValue: String, bridge: AsrModelsBridge) {
        if text != newValue {
            text = newValue
        }
        guard newValue != bridge.destDir else {
            return
        }
        let before = bridge.destDir
        bridge.destDir = newValue
        let after = bridge.destDir
        if after != before {
            pendingFieldNormalizedDir = after
        }
    }

    mutating func applyBridgeDestDir(_ newDir: String) {
        if let pending = pendingFieldNormalizedDir {
            pendingFieldNormalizedDir = nil
            if newDir == pending {
                return
            }
        }
        if text != newDir {
            text = newDir
        }
    }
}

/// Native modal sheet for Tools ▸ Download ASR Models….
struct AsrModelsSheet: View {
    let settings: AppSettings
    let coordinator: MainSheetCoordinator
    let onClose: () -> Void

    @SwiftUI.State private var asrBridge: AsrModelsBridge
    @SwiftUI.State private var dirSync = AsrModelsDirSync()
    @SwiftUI.State private var hostWindow: NSWindow?
    @SwiftUI.State private var didInitialize = false
    @SwiftUI.State private var copied = false
    @SwiftUI.State private var copiedResetTask: Task<Void, Never>?

    init(
        settings: AppSettings,
        coordinator: MainSheetCoordinator,
        onClose: @escaping () -> Void,
        asrBridge: AsrModelsBridge = AsrModelsBridge()
    ) {
        self.settings = settings
        self.coordinator = coordinator
        self.onClose = onClose
        _asrBridge = SwiftUI.State(initialValue: asrBridge)
    }

    var body: some View {
        let pointSize = settings.windowTextSize ?? Double(NSFont.systemFontSize)
        let baseFont = FindingRowFormatting.font(size: settings.windowTextSize)
        let boldFont = FindingRowFormatting.font(size: settings.windowTextSize, weight: .semibold)
        let monoFont = Font.system(size: pointSize, design: .monospaced)
        let defaultPalette = PaletteColors.adaptive(for: .default)
        let monoLineHeight = ceil(
            NSLayoutManager().defaultLineHeight(
                for: NSFont.monospacedSystemFont(ofSize: pointSize, weight: .regular)
            )
        )
        let snippetLineCount = max(
            1,
            asrBridge.snippet
                .trimmingCharacters(in: .newlines)
                .components(separatedBy: .newlines)
                .count
        )
        let snippetHeight = min(max(88, CGFloat(snippetLineCount) * monoLineHeight + 24), 220)

        DialogSheetScaffold(
            title: "Download ASR Models",
            windowTextSize: settings.windowTextSize,
            baseWidth: 540,
            minContentHeight: 220,
            maxContentHeight: 540,
            scrollable: true
        ) {
            VStack(alignment: .leading, spacing: 10) {
                Text("Destination folder")
                    .font(boldFont)

                HStack(spacing: 8) {
                    TextField("Directory for GGML models", text: $dirSync.text)
                        .textFieldStyle(.roundedBorder)
                        .disabled(asrBridge.running)
                        .accessibilityLabel("Destination folder")
                        .onChange(of: dirSync.text) { _, newValue in
                            dirSync.applyFieldEdit(newValue, bridge: asrBridge)
                        }
                        .onSubmit {
                            if asrBridge.canStart {
                                asrBridge.start()
                            }
                        }

                    Button("Browse…") {
                        pickDestinationFolder()
                    }
                    .font(baseFont)
                    .disabled(asrBridge.running)
                }

                Toggle("Download Silero VAD model only (for external ASR)", isOn: $asrBridge.vadOnly)
                    .disabled(asrBridge.running)

                Toggle("Re-download and overwrite existing files", isOn: $asrBridge.force)
                    .disabled(asrBridge.running)

                if asrBridge.running {
                    if asrBridge.progressIndeterminate {
                        ProgressView()
                            .progressViewStyle(.linear)
                            .frame(maxWidth: .infinity)
                    } else {
                        ProgressView(value: asrBridge.progressValue, total: 1.0)
                            .progressViewStyle(.linear)
                            .frame(maxWidth: .infinity)
                    }
                }

                if !asrBridge.statusMessage.isEmpty {
                    Text(asrBridge.statusMessage)
                        .font(baseFont)
                        .foregroundStyle(asrBridge.statusIsError ? defaultPalette.error : .primary)
                        .opacity(asrBridge.statusIsError ? 1.0 : 0.85)
                        .fixedSize(horizontal: false, vertical: true)
                }

                if !asrBridge.hasAsrFeature {
                    // What it means for the person first; how a build gets it is for whoever built this one.
                    VStack(alignment: .leading, spacing: 4) {
                        Text("This build has no local speech recognition: it cannot run Whisper (`model`) or Silero VAD (`vad_model`) itself.")
                            .font(baseFont)
                            .foregroundStyle(defaultPalette.warn)
                            .fixedSize(horizontal: false, vertical: true)
                        Text("It was compiled without `--features asr` (`--no-default-features`); a build with `--features asr` has both.")
                            .font(baseFont)
                            .foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }

                if !asrBridge.snippet.isEmpty {
                    VStack(alignment: .leading, spacing: 8) {
                        Text(asrBridge.configPath.isEmpty ? "Add to config.toml:" : "Add to \(asrBridge.configPath):")
                            .font(boldFont)
                            .fixedSize(horizontal: false, vertical: true)

                        ScrollView(.vertical) {
                            Text(asrBridge.snippet)
                                .font(monoFont)
                                .textSelection(.enabled)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .padding(10)
                                .accessibilityLabel("ASR configuration snippet")
                        }
                        .frame(height: snippetHeight)
                        .background(
                            RoundedRectangle(cornerRadius: 6)
                                .fill(Color(nsColor: .textBackgroundColor))
                        )
                        .overlay(
                            RoundedRectangle(cornerRadius: 6)
                                .stroke(Color(nsColor: .separatorColor), lineWidth: 1)
                        )

                        HStack(spacing: 8) {
                            Button("Copy Snippet") {
                                copySnippet()
                            }
                            .font(baseFont)

                            if copied {
                                Text("Copied")
                                    .font(baseFont)
                                    .foregroundStyle(.secondary)
                            }
                        }
                    }
                    .padding(.top, 4)
                }
            }
        } footer: {
            Spacer(minLength: 0)

            if asrBridge.running {
                Button(asrBridge.cancelling ? "Cancelling…" : "Cancel Download") {
                    asrBridge.cancel()
                }
                .disabled(asrBridge.cancelling)
            } else {
                Button("Close", role: .cancel) {
                    onClose()
                }
                .keyboardShortcut(.cancelAction)
            }

            Button(asrBridge.running ? "Downloading…" : "Download") {
                asrBridge.start()
            }
            .buttonStyle(.borderedProminent)
            .disabled(!asrBridge.canStart)
        }
        .interactiveDismissDisabled(asrBridge.running)
        .background(
            WindowReader { window in
                hostWindow = window
            }
        )
        .onAppear {
            if !didInitialize {
                didInitialize = true
                copied = false
                asrBridge.reset()
                dirSync.reset(to: asrBridge.destDir)
            }
        }
        .onChange(of: asrBridge.destDir) { _, newDir in
            dirSync.applyBridgeDestDir(newDir)
        }
        .onDisappear {
            copiedResetTask?.cancel()
            copiedResetTask = nil
            asrBridge.closeRun()
        }
    }

    private func pickDestinationFolder() {
        FilePanelPresenter.openFolder(
            title: "Choose Models Folder",
            initialDirectory: asrBridge.destFolderURL(),
            allowsMultiple: false,
            canCreateDirectories: true,
            hostWindow: hostWindow,
            coordinator: coordinator
        ) { urls in
            guard let firstURL = urls.first, !firstURL.path.isEmpty else {
                return
            }
            dirSync.prepareForExternalSelection()
            asrBridge.destDir = firstURL.path
            dirSync.applyBridgeDestDir(asrBridge.destDir)
        }
    }

    private func copySnippet() {
        guard !asrBridge.snippet.isEmpty else {
            return
        }
        let pasteboard = NSPasteboard.general
        pasteboard.clearContents()
        guard pasteboard.setString(asrBridge.snippet, forType: .string) else {
            return
        }
        copied = true
        copiedResetTask?.cancel()
        copiedResetTask = Task { @MainActor in
            try? await Task.sleep(for: .milliseconds(2500))
            guard !Task.isCancelled else {
                return
            }
            copied = false
        }
    }
}
