import SubcheckCore
import SwiftUI

/// ASR retime summary and per-flagged-cue Play/Skip controls inside `DetailsPanelView`.
struct RetimeDetailSectionView: View {
    let bridge: SessionBridge
    let detail: DetailViewModel
    let detailPointSize: Double

    var body: some View {
        let bodyFont = Font.system(size: detailPointSize)
        let headingFont = Font.system(size: detailPointSize, weight: .bold)

        if detail.isRetime {
            VStack(alignment: .leading, spacing: 4) {
                ForEach(Array(detail.retimeSummary.enumerated()), id: \.offset) { _, line in
                    Text(line)
                        .font(bodyFont)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }

                if !detail.retimeCues.isEmpty {
                    Text(detail.retimeFlaggedHeading)
                        .font(headingFont)
                        .opacity(0.7)
                        .padding(.top, 6)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .accessibilityAddTraits(.isHeader)

                    ForEach(detail.retimeCues) { cue in
                        cueRow(cue, font: bodyFont, boldFont: headingFont)
                            .padding(.top, 4)
                    }
                }
            }
            .padding(.top, 6)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private func cueRow(_ cue: DetailViewModel.RetimeCueItem, font: Font, boldFont: Font) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack(spacing: 6) {
                Text("#\(cue.cueNumber) · \(cue.time)")
                    .font(boldFont)
                    .opacity(cue.skipped ? 0.65 : 1.0)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)

                Button("Play") {
                    bridge.playRetimeCue(cue.cueIndex)
                }
                .font(font)
                .buttonStyle(.bordered)
                .focusable(false)

                skipCheck(for: cue, font: font)
            }

            if !cue.reason.isEmpty {
                Text(cue.reason)
                    .font(font)
                    .opacity(0.75)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }

            if !cue.text.isEmpty {
                Text(cue.text)
                    .font(font)
                    .opacity(cue.skipped ? 0.65 : 1.0)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }

            if !detail.retimeLocked, let conflict = cue.skipConflict, !conflict.isEmpty {
                Text(conflict)
                    .font(font)
                    .opacity(0.75)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func skipCheck(for cue: DetailViewModel.RetimeCueItem, font: Font) -> some View {
        let toggle = Toggle(
            "Skip",
            isOn: Binding(
                get: { cue.skipped },
                set: { _ in
                    bridge.toggleRetimeSkip(cue.cueIndex)
                }
            )
        )
        .toggleStyle(.checkbox)
        .font(font)
        .disabled(!cue.canToggleSkip)
        .focusable(false)

        return ZStack {
            toggle
            if !cue.canToggleSkip, let tip = cue.skipTooltip, !tip.isEmpty {
                Color.clear
                    .contentShape(Rectangle())
                    .help(tip)
            }
        }
        .fixedSize()
    }
}
