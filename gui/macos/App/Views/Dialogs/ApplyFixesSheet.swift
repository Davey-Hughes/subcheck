import AppKit
import Observation
import SubcheckCore
import SwiftUI

/// Form state, validation, and request builder for Apply Fixes… (`⇧A`).
@MainActor
@Observable
final class ApplyFixesFormModel {
    enum TargetChoice: String, CaseIterable, Sendable {
        case current
        case folder
        case path
    }

    enum ModeChoice: String, CaseIterable, Sendable {
        case apply
        case dryRun
        case tracksOnly
        case check
    }

    var targetChoice: TargetChoice = .current
    var selectedStoredFolderPath: String = ""
    var targetFolderPath: String = ""
    var modeChoice: ModeChoice = .apply
    var tracksDir: String = ""
    var keepBackup: Bool = true
    var userFullCheck: Bool = false
    var karaoke: Bool = false

    var fullCheckForced: Bool {
        modeChoice == .apply && !keepBackup
    }

    /// Whether this run would replace the originals and keep no copy of them: the sheet remembers
    /// the backups toggle off from the last run, so it says so beside the toggle each time.
    var replacesOriginalsWithoutBackup: Bool {
        modeChoice == .apply && !keepBackup
    }

    var fullCheckEnabled: Bool {
        (modeChoice == .apply && keepBackup) || modeChoice == .check
    }

    var displayedFullCheck: Bool {
        fullCheckForced || userFullCheck
    }

    var startButtonLabel: String {
        switch modeChoice {
        case .apply:
            "Apply Fixes"
        case .dryRun:
            "Preview Fixes"
        case .tracksOnly:
            "Export Tracks"
        case .check:
            "Check Remuxes"
        }
    }

    func load(bridge: SessionBridge, settings: AppSettings) {
        modeChoice = .apply
        keepBackup = settings.applyKeepBackup
        userFullCheck = settings.applyFullCheck
        karaoke = settings.applyKaraoke
        tracksDir = settings.lastTracksDir ?? ""
        targetFolderPath = ""

        let folders = bridge.sidebar.folders
        if let openIdx = bridge.sidebar.openFolderIndex, folders.indices.contains(openIdx) {
            selectedStoredFolderPath = folders[openIdx].path
        } else {
            selectedStoredFolderPath = folders.first?.path ?? ""
        }

        if bridge.hasReview {
            targetChoice = .current
        } else if !folders.isEmpty {
            targetChoice = .folder
        } else {
            targetChoice = .path
        }
    }

    func currentSummaryText(bridge: SessionBridge) -> String {
        guard bridge.hasReview else {
            return ""
        }
        let fixes = bridge.applyFixesCount
        if fixes == 0 {
            return "No accepted fixes in this review"
        }
        let files = bridge.applyFilesCount
        let already = bridge.applyAlreadyCount
        let fixesWord = Words.counted(fixes, one: "fix", many: "fixes")
        let filesWord = Words.counted(files, one: "episode", many: "episodes")
        let base = "\(fixesWord) in \(filesWord)"
        return already > 0 ? "\(base) · \(already) already applied" : base
    }

    func isTargetValid(bridge: SessionBridge) -> Bool {
        switch targetChoice {
        case .current:
            bridge.hasReview && bridge.applyFixesCount > 0
        case .folder:
            !selectedStoredFolderPath.isEmpty
        case .path:
            !targetFolderPath.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        }
    }

    func canSubmit(bridge: SessionBridge) -> Bool {
        guard isTargetValid(bridge: bridge) else {
            return false
        }
        if modeChoice == .tracksOnly {
            return !tracksDir.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        }
        return true
    }

    func buildRequest() -> ApplyRequest {
        let target: ApplyTarget = switch targetChoice {
        case .current:
            .current
        case .folder:
            .folder(path: selectedStoredFolderPath)
        case .path:
            .paths(paths: [targetFolderPath.trimmingCharacters(in: .whitespacesAndNewlines)])
        }

        let trimmedTracksDir = tracksDir.trimmingCharacters(in: .whitespacesAndNewlines)
        let mode: ApplyMode = switch modeChoice {
        case .apply:
            .apply(backup: keepBackup, full: userFullCheck)
        case .dryRun:
            .dryRun
        case .tracksOnly:
            .tracksOnly(dir: trimmedTracksDir)
        case .check:
            .check(full: userFullCheck)
        }

        return ApplyRequest(target: target, mode: mode, karaoke: karaoke)
    }

    @discardableResult
    func submit(bridge: SessionBridge, settings: AppSettings) -> Bool {
        guard canSubmit(bridge: bridge), bridge.canOpenApply else {
            return false
        }
        settings.applyKeepBackup = keepBackup
        settings.applyFullCheck = userFullCheck
        settings.applyKaraoke = karaoke
        if modeChoice == .tracksOnly {
            settings.lastTracksDir = tracksDir.trimmingCharacters(in: .whitespacesAndNewlines)
        }
        bridge.runApply(buildRequest())
        return true
    }
}

/// Native modal sheet for File ▸ Apply Fixes… (`⇧A`).
struct ApplyFixesSheet: View {
    let bridge: SessionBridge
    let settings: AppSettings
    let coordinator: MainSheetCoordinator
    let onClose: () -> Void

    @SwiftUI.State private var form = ApplyFixesFormModel()
    @SwiftUI.State private var hostWindow: NSWindow?
    @SwiftUI.State private var didLoad = false

    var body: some View {
        let baseFont = FindingRowFormatting.font(size: settings.windowTextSize)
        let boldFont = FindingRowFormatting.font(size: settings.windowTextSize, weight: .semibold)
        let defaultPalette = PaletteColors.adaptive(for: .default)
        let folders = bridge.sidebar.folders

        DialogSheetScaffold(
            title: "Apply Fixes",
            windowTextSize: settings.windowTextSize,
            baseWidth: 540,
            minContentHeight: 320,
            maxContentHeight: 580,
            scrollable: true
        ) {
            VStack(alignment: .leading, spacing: 10) {
                Text("Target")
                    .font(boldFont)

                if bridge.hasReview {
                    RadioOptionButton(
                        title: "Current review",
                        isSelected: form.targetChoice == .current,
                        font: baseFont
                    ) {
                        form.targetChoice = .current
                    }

                    Text(form.currentSummaryText(bridge: bridge))
                        .font(baseFont)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.leading, 22)
                }

                if !folders.isEmpty {
                    RadioOptionButton(
                        title: "Stored review",
                        isSelected: form.targetChoice == .folder,
                        font: baseFont
                    ) {
                        form.targetChoice = .folder
                    }

                    Picker(
                        "Stored review",
                        selection: Binding(
                            get: { form.selectedStoredFolderPath },
                            set: { newPath in
                                form.selectedStoredFolderPath = newPath
                                form.targetChoice = .folder
                            }
                        )
                    ) {
                        ForEach(folders) { folder in
                            Text(folder.name).tag(folder.path)
                        }
                    }
                    .labelsHidden()
                    .help(form.selectedStoredFolderPath)
                    .padding(.leading, 22)
                }

                RadioOptionButton(
                    title: "Folder on disk",
                    isSelected: form.targetChoice == .path,
                    font: baseFont
                ) {
                    form.targetChoice = .path
                }

                HStack(spacing: 8) {
                    Text(form.targetFolderPath.isEmpty ? "No folder selected" : form.targetFolderPath)
                        .font(baseFont)
                        .foregroundStyle(form.targetFolderPath.isEmpty ? .secondary : .primary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, 8)
                        .padding(.vertical, 5)
                        .background(
                            RoundedRectangle(cornerRadius: 5)
                                .fill(Color(nsColor: .textBackgroundColor))
                        )
                        .overlay(
                            RoundedRectangle(cornerRadius: 5)
                                .stroke(Color(nsColor: .separatorColor), lineWidth: 0.75)
                        )
                        .accessibilityLabel("Folder on disk")

                    Button("Browse…") {
                        pickTargetFolder()
                    }
                    .font(baseFont)
                }
                .padding(.leading, 22)

                Text("Mode")
                    .font(boldFont)
                    .padding(.top, 4)

                modeSection(baseFont: baseFont)

                Text("Options")
                    .font(boldFont)
                    .padding(.top, 4)

                Toggle("Keep .orig backups", isOn: $form.keepBackup)
                    .disabled(form.modeChoice != .apply)

                if form.replacesOriginalsWithoutBackup {
                    Text("Originals will be replaced with no backup kept.")
                        .font(baseFont)
                        .foregroundStyle(defaultPalette.warn)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.leading, 22)
                }

                Toggle(
                    "Full frame-by-frame verification",
                    isOn: Binding(
                        get: { form.displayedFullCheck },
                        set: { form.userFullCheck = $0 }
                    )
                )
                .disabled(!form.fullCheckEnabled)

                if form.fullCheckForced {
                    Text("Required when backups are off")
                        .font(baseFont)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.leading, 22)
                }

                Toggle("Fix per-letter karaoke", isOn: $form.karaoke)
            }
        } footer: {
            Spacer(minLength: 0)

            Button("Cancel", role: .cancel) {
                onClose()
            }
            .keyboardShortcut(.cancelAction)

            Button(form.startButtonLabel) {
                submitIfReady()
            }
            .buttonStyle(.borderedProminent)
            .disabled(!form.canSubmit(bridge: bridge) || !bridge.canOpenApply)
        }
        .background(
            WindowReader { window in
                hostWindow = window
            }
        )
        .onAppear {
            if !didLoad {
                didLoad = true
                form.load(bridge: bridge, settings: settings)
            }
        }
    }

    @ViewBuilder
    private func modeSection(baseFont: Font) -> some View {
        RadioOptionButton(
            title: "Apply fixes",
            isSelected: form.modeChoice == .apply,
            font: baseFont
        ) {
            form.modeChoice = .apply
        }
        modeDescription("Remux, verify, and swap MKVs in place", font: baseFont)

        RadioOptionButton(
            title: "Preview (dry run)",
            isSelected: form.modeChoice == .dryRun,
            font: baseFont
        ) {
            form.modeChoice = .dryRun
        }
        modeDescription("Show what would change without writing files", font: baseFont)

        RadioOptionButton(
            title: "Export tracks only",
            isSelected: form.modeChoice == .tracksOnly,
            font: baseFont
        ) {
            form.modeChoice = .tracksOnly
        }
        modeDescription("Write fixed subtitle tracks and mkvmerge commands", font: baseFont)

        if form.modeChoice == .tracksOnly {
            HStack(spacing: 8) {
                TextField("Export folder", text: $form.tracksDir)
                    .textFieldStyle(.roundedBorder)
                    .accessibilityLabel("Export folder")
                    .onSubmit {
                        submitIfReady()
                    }

                Button("Browse…") {
                    pickTracksFolder()
                }
                .font(baseFont)
            }
            .padding(.leading, 22)
        }

        RadioOptionButton(
            title: "Check remuxes",
            isSelected: form.modeChoice == .check,
            font: baseFont
        ) {
            form.modeChoice = .check
        }
        modeDescription("Verify .<name>.mkv.subcheck remuxes against originals", font: baseFont)
    }

    private func modeDescription(_ text: String, font: Font) -> some View {
        Text(text)
            .font(font)
            .foregroundStyle(.secondary)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.leading, 22)
    }

    private func pickTargetFolder() {
        FilePanelPresenter.openFolder(
            title: "Choose Folder",
            initialDirectory: settings.lastScanFolderURL(),
            allowsMultiple: false,
            hostWindow: hostWindow,
            coordinator: coordinator
        ) { urls in
            guard let path = urls.first?.path, !path.isEmpty else {
                return
            }
            form.targetFolderPath = path
            settings.lastScanDir = path
            form.targetChoice = .path
        }
    }

    private func pickTracksFolder() {
        FilePanelPresenter.openFolder(
            title: "Choose Export Folder",
            initialDirectory: settings.lastTracksFolderURL(),
            allowsMultiple: false,
            hostWindow: hostWindow,
            coordinator: coordinator
        ) { urls in
            guard let path = urls.first?.path, !path.isEmpty else {
                return
            }
            form.tracksDir = path
            settings.lastTracksDir = path
        }
    }

    private func submitIfReady() {
        if form.submit(bridge: bridge, settings: settings) {
            onClose()
        }
    }
}
