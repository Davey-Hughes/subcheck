import AppKit
import SubcheckCore
import SwiftUI

/// Native modal sheet displaying exported `mkvmerge` commands after `Export tracks only`.
struct ApplyCommandsSheet: View {
    let bridge: SessionBridge
    let settings: AppSettings
    let onClose: () -> Void

    @SwiftUI.State private var copied = false
    @SwiftUI.State private var resetTask: Task<Void, Never>?

    private var commandsText: String {
        bridge.applyCommands.joined(separator: "\n")
    }

    private var hintText: String {
        if !bridge.applyCheckHint.isEmpty {
            return "After running the commands above, verify them with:\n\(bridge.applyCheckHint)\nOr choose Apply Fixes… ▸ Check remuxes in the GUI."
        }
        return "After running the commands above, choose Apply Fixes… ▸ Check remuxes in the GUI to verify them."
    }

    var body: some View {
        let pointSize = settings.windowTextSize ?? Double(NSFont.systemFontSize)
        let baseFont = FindingRowFormatting.font(size: settings.windowTextSize)
        let boldFont = FindingRowFormatting.font(size: settings.windowTextSize, weight: .semibold)
        let monoFont = Font.system(size: pointSize, design: .monospaced)

        DialogSheetScaffold(
            title: "Exported Commands",
            windowTextSize: settings.windowTextSize,
            baseWidth: 560,
            scrollable: false
        ) {
            VStack(alignment: .leading, spacing: 10) {
                Text("Run these mkvmerge commands to remux the exported subtitle tracks:")
                    .font(boldFont)
                    .fixedSize(horizontal: false, vertical: true)

                ScrollView(.vertical) {
                    Text(commandsText)
                        .font(monoFont)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(10)
                        .accessibilityLabel("Exported mkvmerge commands")
                }
                .frame(minHeight: 96, maxHeight: 320)
                .background(
                    RoundedRectangle(cornerRadius: 6)
                        .fill(Color(nsColor: .textBackgroundColor))
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 6)
                        .stroke(Color(nsColor: .separatorColor), lineWidth: 1)
                )

                Text(hintText)
                    .font(baseFont)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        } footer: {
            if copied {
                Text("Copied")
                    .font(baseFont)
                    .foregroundStyle(.secondary)
            }

            Spacer(minLength: 0)

            Button("Copy All") {
                copyAllCommands()
            }
            .disabled(bridge.applyCommands.isEmpty)

            Button("Close", role: .cancel) {
                onClose()
            }
            .keyboardShortcut(.cancelAction)
        }
        .onAppear {
            copied = false
        }
        .onDisappear {
            resetTask?.cancel()
            resetTask = nil
        }
    }

    private func copyAllCommands() {
        guard !commandsText.isEmpty else {
            return
        }
        let pasteboard = NSPasteboard.general
        pasteboard.clearContents()
        pasteboard.setString(commandsText, forType: .string)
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
