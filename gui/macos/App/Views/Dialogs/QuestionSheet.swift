import SubcheckCore
import SwiftUI

/// Reactive confirmation sheet for Apply Fixes, Check Episode Again, and live-updating Stop and Quit.
struct QuestionSheet: View {
    let questionId: Int
    let bridge: SessionBridge
    let settings: AppSettings
    let onAccept: () -> Void
    let onPreview: () -> Void
    let onCancel: () -> Void
    let onDisappearWithoutButton: (Int) -> Void

    @FocusState private var isCancelFocused: Bool
    @SwiftUI.State private var lastQuestion: ActiveQuestion?

    private var displayedQuestion: ActiveQuestion? {
        if let current = bridge.activeQuestion, current.id == questionId {
            return current
        }
        return lastQuestion
    }

    var body: some View {
        let baseFont = FindingRowFormatting.font(size: settings.windowTextSize)
        let boldFont = FindingRowFormatting.font(size: settings.windowTextSize, weight: .semibold)
        let question = displayedQuestion

        DialogSheetScaffold(
            title: question?.title ?? "",
            windowTextSize: settings.windowTextSize,
            baseWidth: 520,
            scrollable: false
        ) {
            VStack(alignment: .leading, spacing: 8) {
                if let question {
                    Text(question.heading)
                        .font(boldFont)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)

                    if !question.body.isEmpty {
                        Text(question.body)
                            .font(baseFont)
                            .fixedSize(horizontal: false, vertical: true)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
            }
        } footer: {
            Spacer(minLength: 0)

            Button(question?.cancelLabel ?? "Cancel", role: .cancel) {
                onCancel()
            }
            .keyboardShortcut(.cancelAction)
            .focused($isCancelFocused)

            if question?.canPreview == true {
                Button("Preview Only") {
                    onPreview()
                }
                .disabled(bridge.activeQuestion?.id != questionId)
            }

            Button(question?.acceptLabel ?? "OK") {
                onAccept()
            }
            .buttonStyle(.borderedProminent)
            .disabled(bridge.activeQuestion?.id != questionId)
        }
        .onAppear {
            if let current = bridge.activeQuestion, current.id == questionId {
                lastQuestion = current
            }
            isCancelFocused = true
        }
        .onChange(of: bridge.activeQuestion) { _, newValue in
            if let newValue, newValue.id == questionId {
                lastQuestion = newValue
            }
        }
        .onDisappear {
            onDisappearWithoutButton(questionId)
        }
    }
}
