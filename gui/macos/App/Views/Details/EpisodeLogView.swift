import SubcheckCore
import SwiftUI

/// Displays `"What the check said of <episode>"` and log lines beneath a finding or alone for zero-finding episodes.
struct EpisodeLogView: View {
    let episodeName: String
    let lines: [String]
    let detailPointSize: Double

    var body: some View {
        if !episodeName.isEmpty {
            let bodyFont = Font.system(size: detailPointSize)
            let headingFont = Font.system(size: detailPointSize, weight: .bold)

            VStack(alignment: .leading, spacing: 2) {
                Text("What the check said of \(episodeName)")
                    .font(headingFont)
                    .opacity(0.7)
                    .padding(.top, 6)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .accessibilityAddTraits(.isHeader)

                ForEach(Array(lines.enumerated()), id: \.offset) { _, line in
                    Text(line.isEmpty ? " " : line)
                        .font(bodyFont)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}
