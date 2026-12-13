import SubcheckCore
import SwiftUI

/// Reactive modal sheet for ASS line-break preservation (`L` / Finding ▸ Keep the line break…).
struct LineBreakSheet: View {
    let previewId: UInt64
    let bridge: SessionBridge
    let settings: AppSettings
    let onUseLayout: () -> Void
    let onCancel: () -> Void
    let onDisappearWithoutButton: (UInt64) -> Void

    @FocusState private var isCancelFocused: Bool

    private var preview: LineBreakPreviewState? {
        guard let current = bridge.lineBreakPreview, current.id == previewId else {
            return nil
        }
        return current
    }

    var body: some View {
        let baseFont = FindingRowFormatting.font(size: settings.windowTextSize)
        let boldFont = FindingRowFormatting.font(size: settings.windowTextSize, weight: .semibold)

        DialogSheetScaffold(
            title: "Keep the line break",
            windowTextSize: settings.windowTextSize,
            baseWidth: 540,
            minContentHeight: 120,
            maxContentHeight: 480,
            scrollable: true
        ) {
            if let preview {
                VStack(alignment: .leading, spacing: 12) {
                    subtitleRowsSection(
                        heading: "Original",
                        rows: preview.sourceRows,
                        baseFont: baseFont,
                        boldFont: boldFont
                    )

                    subtitleRowsSection(
                        heading: "Keep the line break",
                        rows: preview.resultRows,
                        baseFont: baseFont,
                        boldFont: boldFont
                    )

                    if !preview.coverage.isEmpty {
                        Text(preview.coverage)
                            .font(baseFont)
                            .foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
            }
        } footer: {
            Spacer(minLength: 0)

            Button("Cancel", role: .cancel) {
                onCancel()
            }
            .keyboardShortcut(.cancelAction)
            .focused($isCancelFocused)

            Button("Use this layout") {
                onUseLayout()
            }
            .buttonStyle(.bordered)
            .disabled(preview == nil)
        }
        .onAppear {
            isCancelFocused = true
        }
        .onDisappear {
            onDisappearWithoutButton(previewId)
        }
    }

    private func subtitleRowsSection(
        heading: String,
        rows: [String],
        baseFont: Font,
        boldFont: Font
    ) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(heading)
                .font(boldFont)
                .frame(maxWidth: .infinity, alignment: .leading)

            ForEach(Array(rows.enumerated()), id: \.offset) { index, row in
                HStack(alignment: .top, spacing: 6) {
                    Text("\(index + 1).")
                        .font(baseFont.monospacedDigit())
                        .foregroundStyle(.secondary)
                        .accessibilityHidden(true)

                    Text(row)
                        .font(baseFont)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .accessibilityLabel("Row \(index + 1): \(row)")
                }
            }
        }
    }
}
