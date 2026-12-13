import SubcheckCore
import SwiftUI

/// Reactive modal sheet summarizing open review LLM calls, tokens, and estimated API costs.
struct LlmCostsSheet: View {
    let bridge: SessionBridge
    let settings: AppSettings
    let onClose: () -> Void

    var body: some View {
        let baseFont = FindingRowFormatting.font(size: settings.windowTextSize)
        let boldFont = FindingRowFormatting.font(size: settings.windowTextSize, weight: .semibold)
        let lines = bridge.spentLines

        DialogSheetScaffold(
            title: "LLM Costs",
            windowTextSize: settings.windowTextSize,
            baseWidth: 460,
            minContentHeight: 80,
            maxContentHeight: 400,
            scrollable: true
        ) {
            VStack(alignment: .leading, spacing: 8) {
                Text(bridge.title)
                    .font(boldFont)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)

                if lines.isEmpty {
                    Text("No LLM usage recorded for this review.")
                        .font(baseFont)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                } else {
                    VStack(alignment: .leading, spacing: 4) {
                        ForEach(Array(lines.enumerated()), id: \.offset) { _, line in
                            Text(line)
                                .font(baseFont)
                                .fixedSize(horizontal: false, vertical: true)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                    }
                }
            }
        } footer: {
            Spacer(minLength: 0)

            Button("Close", role: .cancel) {
                onClose()
            }
            .keyboardShortcut(.cancelAction)
        }
    }
}
