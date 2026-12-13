import SubcheckCore
import SwiftUI

/// Bottom footer strip displaying `statusLine`, active job `ProgressView`, `Cancel Job`, and `View Commands…`.
struct StatusBarView: View {
    let bridge: SessionBridge
    let keysToReview: Bool
    let windowTextSize: Double?
    let onViewCommands: () -> Void

    var body: some View {
        let barFont = FindingRowFormatting.font(size: windowTextSize)
        let hasCommands = !bridge.jobRunning && !bridge.applyCommands.isEmpty

        VStack(spacing: 0) {
            Divider()

            HStack(spacing: 8) {
                Text(bridge.statusLine)
                    .font(barFont)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .help(bridge.statusLine)

                if bridge.jobRunning {
                    jobProgressView
                        .frame(minWidth: 100, idealWidth: 120, maxWidth: 140)
                        .controlSize(.small)
                        .accessibilityLabel(bridge.jobText.isEmpty ? "Job progress" : bridge.jobText)

                    Button(bridge.jobCancelling ? "Cancelling…" : "Cancel Job") {
                        bridge.cancelJob()
                    }
                    .controlSize(.small)
                    .font(barFont)
                    .disabled(!keysToReview || bridge.jobCancelling)
                    .focusable(false)
                }

                if hasCommands {
                    Button("View Commands…") {
                        onViewCommands()
                    }
                    .controlSize(.small)
                    .font(barFont)
                    .disabled(!keysToReview)
                    .focusable(false)
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 5)
            .frame(minHeight: 28)
            .background(.bar)
        }
    }

    @ViewBuilder
    private var jobProgressView: some View {
        switch bridge.jobProgress {
        case .none, .indeterminate:
            ProgressView()
                .progressViewStyle(.linear)
        case let .determinate(fraction):
            ProgressView(value: fraction, total: 1.0)
                .progressViewStyle(.linear)
        }
    }
}
