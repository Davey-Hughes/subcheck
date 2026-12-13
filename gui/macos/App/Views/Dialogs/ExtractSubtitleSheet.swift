import AppKit
import SubcheckCore
import SwiftUI

/// Keeps `ExtractSubtitleSheet`'s output field aligned with `ExtractBridge.outputPath` without clobbering raw user typing.
@MainActor
struct ExtractOutputSync: Equatable {
    var text: String = ""
    private var pendingFieldNormalizedOutput: String?

    mutating func reset(to bridgeOutput: String) {
        pendingFieldNormalizedOutput = nil
        if text != bridgeOutput {
            text = bridgeOutput
        }
    }

    mutating func prepareForExternalSelection() {
        pendingFieldNormalizedOutput = nil
    }

    mutating func applyFieldEdit(_ newValue: String, bridge: ExtractBridge) {
        if text != newValue {
            text = newValue
        }
        guard newValue != bridge.outputPath else {
            return
        }
        let before = bridge.outputPath
        bridge.setOutput(newValue)
        let after = bridge.outputPath
        if after != before {
            pendingFieldNormalizedOutput = after
        }
    }

    mutating func applyBridgeOutput(_ newPath: String) {
        if let pending = pendingFieldNormalizedOutput {
            pendingFieldNormalizedOutput = nil
            if newPath == pending {
                return
            }
        }
        if text != newPath {
            text = newPath
        }
    }
}

/// Native modal sheet for Tools ▸ Extract Subtitle Track….
struct ExtractSubtitleSheet: View {
    let bridge: SessionBridge
    let settings: AppSettings
    let coordinator: MainSheetCoordinator
    let onClose: () -> Void

    @SwiftUI.State private var extractBridge = ExtractBridge()
    @SwiftUI.State private var outputSync = ExtractOutputSync()
    @SwiftUI.State private var hostWindow: NSWindow?
    @SwiftUI.State private var didInitialize = false
    @FocusState private var isTrackListFocused: Bool

    private var selectedExtension: String {
        guard let idx = extractBridge.selectedTrackIndex,
              extractBridge.tracks.indices.contains(idx)
        else {
            return ""
        }
        return extractBridge.tracks[idx].fileExtension
    }

    var body: some View {
        let pointSize = settings.windowTextSize ?? Double(NSFont.systemFontSize)
        let baseFont = FindingRowFormatting.font(size: settings.windowTextSize)
        let boldFont = FindingRowFormatting.font(size: settings.windowTextSize, weight: .semibold)
        let defaultPalette = PaletteColors.adaptive(for: .default)
        let lineHeight = ceil(NSLayoutManager().defaultLineHeight(for: NSFont.systemFont(ofSize: pointSize)))
        let trackListHeight = max(lineHeight + 24, min(CGFloat(max(extractBridge.tracks.count, 1)) * (lineHeight + 14) + 12, 160))

        DialogSheetScaffold(
            title: "Extract Subtitle Track",
            windowTextSize: settings.windowTextSize,
            baseWidth: 560,
            minContentHeight: 280,
            maxContentHeight: 540,
            scrollable: true
        ) {
            VStack(alignment: .leading, spacing: 10) {
                Text("Source MKV")
                    .font(boldFont)

                HStack(spacing: 8) {
                    Text(extractBridge.sourcePath.isEmpty ? "No MKV file selected" : extractBridge.sourcePath)
                        .font(baseFont)
                        .foregroundStyle(extractBridge.sourcePath.isEmpty ? .secondary : .primary)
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
                        .accessibilityLabel("Source MKV")

                    Button("Browse…") {
                        pickSourceMKV()
                    }
                    .font(baseFont)
                    .disabled(extractBridge.extracting)
                }

                if !extractBridge.truncatedWarning.isEmpty {
                    Text(extractBridge.truncatedWarning)
                        .font(baseFont)
                        .foregroundStyle(defaultPalette.warn)
                        .fixedSize(horizontal: false, vertical: true)
                }

                Text("Subtitle track")
                    .font(boldFont)
                    .padding(.top, 4)

                trackListBox(baseFont: baseFont, height: trackListHeight)

                Text("Output file")
                    .font(boldFont)
                    .padding(.top, 4)

                HStack(spacing: 8) {
                    TextField("Output subtitle path", text: $outputSync.text)
                        .textFieldStyle(.roundedBorder)
                        .disabled(extractBridge.extracting)
                        .accessibilityLabel("Output file")
                        .onChange(of: outputSync.text) { _, newValue in
                            outputSync.applyFieldEdit(newValue, bridge: extractBridge)
                        }
                        .onSubmit {
                            if extractBridge.canExtract {
                                extractBridge.extract()
                            }
                        }

                    Button("Save As…") {
                        pickOutputPath()
                    }
                    .font(baseFont)
                    .disabled(extractBridge.extracting || extractBridge.tracks.isEmpty)
                }

                if extractBridge.outputExists {
                    Toggle("Overwrite existing file", isOn: $extractBridge.overwriteExisting)
                        .disabled(extractBridge.extracting)

                    if !extractBridge.overwriteExisting {
                        Text("Output file already exists.")
                            .font(baseFont)
                            .foregroundStyle(defaultPalette.warn)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(.leading, 22)
                    }
                }

                if !extractBridge.statusMessage.isEmpty {
                    Text(extractBridge.statusMessage)
                        .font(baseFont)
                        .foregroundStyle(extractBridge.statusIsError ? defaultPalette.error : .primary)
                        .opacity(extractBridge.statusIsError ? 1.0 : 0.85)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        } footer: {
            Spacer(minLength: 0)

            Button("Close", role: .cancel) {
                guard !extractBridge.extracting else {
                    return
                }
                onClose()
            }
            .keyboardShortcut(.cancelAction)
            .disabled(extractBridge.extracting)

            Button(extractBridge.extracting ? "Extracting…" : "Extract") {
                extractBridge.extract()
            }
            .buttonStyle(.borderedProminent)
            .disabled(!extractBridge.canExtract)
        }
        .interactiveDismissDisabled(extractBridge.extracting)
        .background(
            WindowReader { window in
                hostWindow = window
            }
        )
        .onAppear {
            if !didInitialize {
                didInitialize = true
                extractBridge.reset(bridge.currentEpisodePath())
                outputSync.reset(to: extractBridge.outputPath)
            }
        }
        .onChange(of: extractBridge.outputPath) { _, newPath in
            outputSync.applyBridgeOutput(newPath)
        }
    }

    private func trackListBox(baseFont: Font, height: CGFloat) -> some View {
        let tracks = extractBridge.tracks
        let interactive = !extractBridge.extracting && !extractBridge.inspecting

        return ZStack {
            if extractBridge.inspecting || tracks.isEmpty {
                let message: String = if extractBridge.inspecting {
                    "Inspecting tracks…"
                } else if extractBridge.sourcePath.isEmpty {
                    "Choose an MKV file to list its subtitle tracks."
                } else {
                    "No text subtitle tracks found in this MKV."
                }
                Text(message)
                    .font(baseFont)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, 12)
            } else {
                ScrollViewReader { proxy in
                    ScrollView(.vertical) {
                        VStack(spacing: 2) {
                            ForEach(Array(tracks.enumerated()), id: \.element.id) { index, track in
                                let selected = index == extractBridge.selectedTrackIndex
                                Text(track.label)
                                    .font(baseFont)
                                    .foregroundStyle(selected ? Color.white : Color.primary)
                                    .lineLimit(1)
                                    .truncationMode(.tail)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                    .padding(.horizontal, 10)
                                    .padding(.vertical, 5)
                                    .background(
                                        RoundedRectangle(cornerRadius: 5)
                                            .fill(selected ? Color.accentColor : Color.clear)
                                    )
                                    .contentShape(RoundedRectangle(cornerRadius: 5))
                                    .id(index)
                                    .onTapGesture {
                                        guard interactive else {
                                            return
                                        }
                                        outputSync.prepareForExternalSelection()
                                        extractBridge.selectTrack(index)
                                        isTrackListFocused = true
                                    }
                            }
                        }
                        .padding(4)
                    }
                    .focusable(interactive)
                    .focused($isTrackListFocused)
                    .onKeyPress(.upArrow) {
                        guard interactive, let current = extractBridge.selectedTrackIndex, current > 0 else {
                            return .ignored
                        }
                        let next = current - 1
                        outputSync.prepareForExternalSelection()
                        extractBridge.selectTrack(next)
                        proxy.scrollTo(next, anchor: nil)
                        return .handled
                    }
                    .onKeyPress(.downArrow) {
                        guard interactive,
                              let current = extractBridge.selectedTrackIndex,
                              current + 1 < tracks.count
                        else {
                            return .ignored
                        }
                        let next = current + 1
                        outputSync.prepareForExternalSelection()
                        extractBridge.selectTrack(next)
                        proxy.scrollTo(next, anchor: nil)
                        return .handled
                    }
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
        .opacity(interactive ? 1.0 : 0.7)
    }

    private func pickSourceMKV() {
        FilePanelPresenter.openMKVFiles(
            title: "Choose MKV File",
            initialDirectory: settings.lastToolFolderURL(),
            allowsMultiple: false,
            hostWindow: hostWindow,
            coordinator: coordinator
        ) { urls in
            guard let firstURL = urls.first, !firstURL.path.isEmpty else {
                return
            }
            outputSync.prepareForExternalSelection()
            extractBridge.setSource(firstURL.path)
            let parent = firstURL.deletingLastPathComponent().path
            if !parent.isEmpty {
                settings.lastToolDir = parent
            }
        }
    }

    private func pickOutputPath() {
        let initialDir: URL
        if extractBridge.outputCustomized && !extractBridge.outputPath.isEmpty {
            let customParent = URL(fileURLWithPath: extractBridge.outputPath).deletingLastPathComponent()
            var isDir: ObjCBool = false
            if FileManager.default.fileExists(atPath: customParent.path, isDirectory: &isDir), isDir.boolValue {
                initialDir = customParent
            } else {
                initialDir = settings.lastExtractFolderURL(fallbackFile: extractBridge.sourcePath)
            }
        } else {
            initialDir = settings.lastExtractFolderURL(fallbackFile: extractBridge.sourcePath)
        }

        let initialFilename = extractBridge.outputPath.isEmpty
            ? ""
            : URL(fileURLWithPath: extractBridge.outputPath).lastPathComponent

        FilePanelPresenter.saveSubtitle(
            title: "Save Extracted Subtitles",
            initialDirectory: initialDir,
            initialFilename: initialFilename,
            preferredExtension: selectedExtension,
            hostWindow: hostWindow,
            coordinator: coordinator
        ) { url in
            outputSync.prepareForExternalSelection()
            extractBridge.setOutput(url.path)
            outputSync.applyBridgeOutput(extractBridge.outputPath)
            let parent = url.deletingLastPathComponent().path
            if !parent.isEmpty {
                settings.lastExtractDir = parent
            }
        }
    }
}
