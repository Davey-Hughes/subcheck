import AppKit
import SubcheckCore
import SwiftUI

/// Metrics and panel diff attributed-string helpers for `ChangeBlockView`.
enum ChangeBlockFormatting {
    static let barWidth: CGFloat = 3
    static let horizontalInnerPadding: CGFloat = 8
    static let verticalPadding: CGFloat = 6
    static let columnSpacing: CGFloat = 2

    static let blockBackground = Color(nsColor: NSColor(name: nil) { appearance in
        var windowColor = NSColor.windowBackgroundColor
        var textColor = NSColor.labelColor
        appearance.performAsCurrentDrawingAppearance {
            windowColor = NSColor.windowBackgroundColor.usingColorSpace(.sRGB) ?? NSColor.windowBackgroundColor
            textColor = NSColor.labelColor.usingColorSpace(.sRGB) ?? NSColor.labelColor
        }

        let wr = windowColor.redComponent
        let wg = windowColor.greenComponent
        let wb = windowColor.blueComponent
        let wa = windowColor.alphaComponent
        let tr = textColor.redComponent
        let tg = textColor.greenComponent
        let tb = textColor.blueComponent

        func moved(by step: CGFloat) -> (CGFloat, CGFloat, CGFloat) {
            let clamp: (CGFloat, CGFloat) -> CGFloat = { from, to in
                min(max(from + (from - to) * step, 0), 1)
            }
            return (clamp(wr, tr), clamp(wg, tg), clamp(wb, tb))
        }

        func distance(to rgb: (CGFloat, CGFloat, CGFloat)) -> CGFloat {
            abs(rgb.0 - wr) + abs(rgb.1 - wg) + abs(rgb.2 - wb)
        }

        let away = moved(by: 0.035)
        let toward = moved(by: -0.035)
        let chosen = 2 * distance(to: away) < distance(to: toward) ? toward : away
        return NSColor(srgbRed: chosen.0, green: chosen.1, blue: chosen.2, alpha: wa)
    })

    static func panelAttributedString(
        segments: [TextSegment],
        plainFallback: String,
        palette: PaletteColors,
        isRemoved: Bool,
        pointSize: Double
    ) -> AttributedString {
        let effectiveSegments = segments.isEmpty && !plainFallback.isEmpty
            ? [TextSegment(text: plainFallback, highlighted: false)]
            : segments
        var result = AttributedString()
        let baseFont = Font.system(size: pointSize)
        let boldFont = Font.system(size: pointSize, weight: .bold)

        for segment in effectiveSegments where !segment.text.isEmpty {
            var part = AttributedString(segment.text)
            if segment.highlighted {
                if isRemoved {
                    part.font = baseFont
                    part.backgroundColor = palette.removedTint
                    part.strikethroughStyle = .single
                } else {
                    part.font = boldFont
                    part.backgroundColor = palette.addedTint
                }
            } else {
                part.font = baseFont
            }
            result.append(part)
        }
        return result
    }

    static func nsAttributedString(
        segments: [TextSegment],
        plainFallback: String,
        isRemoved: Bool,
        pointSize: Double
    ) -> NSAttributedString {
        let effectiveSegments = segments.isEmpty && !plainFallback.isEmpty
            ? [TextSegment(text: plainFallback, highlighted: false)]
            : segments
        let result = NSMutableAttributedString()
        let baseFont = NSFont.systemFont(ofSize: pointSize)
        let boldFont = NSFont.systemFont(ofSize: pointSize, weight: .bold)

        for segment in effectiveSegments where !segment.text.isEmpty {
            let font = (segment.highlighted && !isRemoved) ? boldFont : baseFont
            result.append(NSAttributedString(string: segment.text, attributes: [.font: font]))
        }
        return result
    }

    static func lineSpacing(forPointSize pointSize: Double) -> CGFloat {
        let font = NSFont.systemFont(ofSize: pointSize)
        return ceil(NSLayoutManager().defaultLineHeight(for: font))
    }

    static func leastFirstLineFoot(
        detailPointSize: Double,
        lineStep: Double,
        widestLabel: String,
        leastContentWidth: CGFloat
    ) -> CGFloat {
        let labelHeight = measureLabelHeight(
            widestLabel,
            detailPointSize: detailPointSize,
            leastContentWidth: leastContentWidth
        )
        let lineHeight = lineSpacing(forPointSize: detailPointSize + lineStep)
        return verticalPadding + labelHeight + columnSpacing + lineHeight
    }

    static func leastHeight(
        detailPointSize: Double,
        lineStep: Double,
        minLines: Int,
        widestLabel: String,
        leastContentWidth: CGFloat
    ) -> CGFloat {
        let labelHeight = measureLabelHeight(
            widestLabel,
            detailPointSize: detailPointSize,
            leastContentWidth: leastContentWidth
        )
        let lineHeight = lineSpacing(forPointSize: detailPointSize + lineStep)
        return 2 * verticalPadding + labelHeight + columnSpacing + CGFloat(minLines) * lineHeight
    }

    private static func measureLabelHeight(
        _ widestLabel: String,
        detailPointSize: Double,
        leastContentWidth: CGFloat
    ) -> CGFloat {
        let labelFont = NSFont.boldSystemFont(ofSize: max(6.0, detailPointSize - 2.0))
        let availableWidth = max(1, leastContentWidth - barWidth - 2 * horizontalInnerPadding)
        let rect = (widestLabel.uppercased() as NSString).boundingRect(
            with: CGSize(width: availableWidth, height: .greatestFiniteMagnitude),
            options: [.usesLineFragmentOrigin, .usesFontLeading],
            attributes: [.font: labelFont]
        )
        return ceil(rect.height)
    }
}

/// Maps pointer coordinates inside a wrapped rich-text block to the nearest UTF-16 character index.
enum TextHitTester {
    static func characterIndex(
        at point: CGPoint,
        lineWidth: CGFloat,
        segments: [TextSegment],
        plainFallback: String,
        isRemoved: Bool,
        pointSize: Double
    ) -> Int {
        let attributed = ChangeBlockFormatting.nsAttributedString(
            segments: segments,
            plainFallback: plainFallback,
            isRemoved: isRemoved,
            pointSize: pointSize
        )
        let nsString = attributed.string as NSString
        guard nsString.length > 0 else {
            return 0
        }

        let textStorage = NSTextStorage(attributedString: attributed)
        let layoutManager = NSLayoutManager()
        let textContainer = NSTextContainer(
            size: CGSize(width: max(1, lineWidth), height: .greatestFiniteMagnitude)
        )
        textContainer.lineFragmentPadding = 0
        textContainer.maximumNumberOfLines = 0
        textContainer.lineBreakMode = .byWordWrapping
        layoutManager.addTextContainer(textContainer)
        textStorage.addLayoutManager(layoutManager)
        layoutManager.ensureLayout(for: textContainer)

        let glyphCount = layoutManager.numberOfGlyphs
        guard glyphCount > 0 else {
            return 0
        }

        let firstRect = layoutManager.lineFragmentUsedRect(forGlyphAt: 0, effectiveRange: nil)
        let lastRect = layoutManager.lineFragmentUsedRect(forGlyphAt: glyphCount - 1, effectiveRange: nil)
        let clampedY = min(max(point.y, firstRect.midY), lastRect.midY)
        let clampedPoint = CGPoint(x: point.x, y: clampedY)

        var fraction: CGFloat = 0
        let rawIndex = layoutManager.characterIndex(
            for: clampedPoint,
            in: textContainer,
            fractionOfDistanceBetweenInsertionPoints: &fraction
        )
        guard rawIndex < nsString.length else {
            return nsString.length
        }
        let charRange = nsString.rangeOfComposedCharacterSequence(at: rawIndex)
        return fraction >= 0.5 ? charRange.upperBound : charRange.location
    }
}

/// One side of a subtitle diff (`− In the subtitles now` or `+ With the fix` / `+ With your wording`).
struct ChangeBlockView: View {
    let label: String
    let widestLabel: String
    let segments: [TextSegment]
    let plainText: String
    let tone: Color
    let palette: PaletteColors
    let isRemoved: Bool
    let detailPointSize: Double
    let lineStep: Double
    let minLines: Int
    let rewordable: Bool
    let editing: Bool
    @Binding var draftWording: String
    let targetCaretUTF16Offset: Int
    let focusRequestID: Int
    let editAnsweredToken: Int
    let onRewordAsked: (Int) -> Void
    let onSaveEdit: (String) -> Void
    let onCancelEdit: () -> Void

    @SwiftUI.State private var lineTextFrame: CGRect = .zero
    @SwiftUI.State private var isFieldFocused = false
    @SwiftUI.State private var answeredSinceAsk = true

    init(
        label: String,
        widestLabel: String? = nil,
        segments: [TextSegment],
        plainText: String,
        tone: Color,
        palette: PaletteColors,
        isRemoved: Bool,
        detailPointSize: Double,
        lineStep: Double,
        minLines: Int = 2,
        rewordable: Bool = false,
        editing: Bool = false,
        draftWording: Binding<String> = .constant(""),
        targetCaretUTF16Offset: Int = 0,
        focusRequestID: Int = 0,
        editAnsweredToken: Int = 0,
        onRewordAsked: @escaping (Int) -> Void = { _ in },
        onSaveEdit: @escaping (String) -> Void = { _ in },
        onCancelEdit: @escaping () -> Void = {}
    ) {
        self.label = label
        self.widestLabel = widestLabel ?? label
        self.segments = segments
        self.plainText = plainText
        self.tone = tone
        self.palette = palette
        self.isRemoved = isRemoved
        self.detailPointSize = detailPointSize
        self.lineStep = lineStep
        self.minLines = minLines
        self.rewordable = rewordable
        self.editing = editing
        self._draftWording = draftWording
        self.targetCaretUTF16Offset = targetCaretUTF16Offset
        self.focusRequestID = focusRequestID
        self.editAnsweredToken = editAnsweredToken
        self.onRewordAsked = onRewordAsked
        self.onSaveEdit = onSaveEdit
        self.onCancelEdit = onCancelEdit
    }

    var body: some View {
        let labelFont = Font.system(size: max(6.0, detailPointSize - 2.0), weight: .bold)
        let linePointSize = detailPointSize + lineStep
        let minSlotHeight = CGFloat(minLines) * ChangeBlockFormatting.lineSpacing(forPointSize: linePointSize)

        ZStack(alignment: .leading) {
            VStack(alignment: .leading, spacing: ChangeBlockFormatting.columnSpacing) {
                Text(label)
                    .font(labelFont)
                    .textCase(.uppercase)
                    .foregroundStyle(tone)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)

                ZStack(alignment: .topLeading) {
                    Text(
                        ChangeBlockFormatting.panelAttributedString(
                            segments: segments,
                            plainFallback: plainText,
                            palette: palette,
                            isRemoved: isRemoved,
                            pointSize: linePointSize
                        )
                    )
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, minHeight: minSlotHeight, alignment: .topLeading)
                    .onGeometryChange(for: CGRect.self) { proxy in
                        proxy.frame(in: .named("ChangeBlockSpace"))
                    } action: { newFrame in
                        if abs(newFrame.minX - lineTextFrame.minX) > 0.5
                            || abs(newFrame.minY - lineTextFrame.minY) > 0.5
                            || abs(newFrame.width - lineTextFrame.width) > 0.5
                            || abs(newFrame.height - lineTextFrame.height) > 0.5 {
                            lineTextFrame = newFrame
                        }
                    }
                    .opacity(editing ? 0 : 1)
                    .allowsHitTesting(!editing)
                    .accessibilityHidden(editing)
                    .accessibilityAddTraits(rewordable && !editing ? .isButton : [])
                    .accessibilityLabel(
                        rewordable && !editing
                            ? "\(plainText), Edit Wording…"
                            : plainText
                    )
                    .accessibilityAction {
                        if rewordable && !editing {
                            onRewordAsked(-1)
                        }
                    }

                    WordingTextFieldRepresentable(
                        text: $draftWording,
                        isActive: editing,
                        pointSize: linePointSize,
                        focusRequestID: focusRequestID,
                        targetCaretUTF16Offset: targetCaretUTF16Offset,
                        onFocusChange: { focused in
                            DispatchQueue.main.async {
                                MainActor.assumeIsolated {
                                    if isFieldFocused != focused {
                                        isFieldFocused = focused
                                    }
                                }
                            }
                        },
                        onSave: onSaveEdit,
                        onCancel: onCancelEdit
                    )
                    .padding(.horizontal, 6)
                    .padding(.vertical, 3)
                    .background(
                        RoundedRectangle(cornerRadius: 4)
                            .fill(Color(nsColor: .textBackgroundColor))
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 4)
                            .stroke(
                                isFieldFocused
                                    ? Color.accentColor.opacity(0.9)
                                    : Color(nsColor: .separatorColor),
                                lineWidth: isFieldFocused ? 1.5 : 0.75
                            )
                    )
                    .opacity(editing ? 1 : 0)
                    .allowsHitTesting(editing)
                    .accessibilityHidden(!editing)
                }
                .frame(maxWidth: .infinity, minHeight: minSlotHeight, alignment: .topLeading)
            }
            .padding(.leading, ChangeBlockFormatting.barWidth + ChangeBlockFormatting.horizontalInnerPadding)
            .padding(.trailing, ChangeBlockFormatting.horizontalInnerPadding)
            .padding(.vertical, ChangeBlockFormatting.verticalPadding)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            UnevenRoundedRectangle(
                topLeadingRadius: 0,
                bottomLeadingRadius: 0,
                bottomTrailingRadius: 4,
                topTrailingRadius: 4
            )
            .fill(ChangeBlockFormatting.blockBackground)
        )
        .overlay(alignment: .leading) {
            Rectangle()
                .fill(tone)
                .frame(width: ChangeBlockFormatting.barWidth)
        }
        .coordinateSpace(name: "ChangeBlockSpace")
        .overlay {
            if rewordable && !editing {
                RewordClickOverlay { pointInBlock, clickCount in
                    guard clickCount == 1 || answeredSinceAsk else {
                        return
                    }
                    answeredSinceAsk = false
                    let pointInLine = CGPoint(
                        x: pointInBlock.x - lineTextFrame.minX,
                        y: pointInBlock.y - lineTextFrame.minY
                    )
                    let charIndex = TextHitTester.characterIndex(
                        at: pointInLine,
                        lineWidth: lineTextFrame.width,
                        segments: segments,
                        plainFallback: plainText,
                        isRemoved: isRemoved,
                        pointSize: linePointSize
                    )
                    onRewordAsked(charIndex)
                }
            }
        }
        .onChange(of: editing) { _, nowEditing in
            if nowEditing {
                answeredSinceAsk = true
            } else {
                isFieldFocused = false
            }
        }
        .onChange(of: editAnsweredToken) { _, _ in
            answeredSinceAsk = true
        }
    }
}

/// Flipped AppKit overlay providing an I-beam cursor and left-click character hit-testing while preserving right-click and Control+Left-Click context menus.
final class RewordClickNSView: NSView {
    var onLeftClick: ((CGPoint, Int) -> Void)?
    private var pendingClickCount: Int = 1

    override var isFlipped: Bool {
        true
    }

    override func resetCursorRects() {
        super.resetCursorRects()
        addCursorRect(bounds, cursor: .iBeam)
    }

    static func shouldPassThrough(event: NSEvent?) -> Bool {
        guard let event else {
            return false
        }
        let type = event.type
        if type == .rightMouseDown || type == .rightMouseUp || type == .otherMouseDown {
            return true
        }
        if type == .leftMouseDown && event.modifierFlags.contains(.control) {
            return true
        }
        return false
    }

    override func hitTest(_ point: NSPoint) -> NSView? {
        if Self.shouldPassThrough(event: NSApp.currentEvent) {
            return nil
        }
        return super.hitTest(point)
    }

    override func mouseDown(with event: NSEvent) {
        pendingClickCount = max(1, event.clickCount)
    }

    override func mouseUp(with event: NSEvent) {
        let localPoint = convert(event.locationInWindow, from: nil)
        guard bounds.contains(localPoint) else {
            return
        }
        onLeftClick?(localPoint, pendingClickCount)
    }
}

private struct RewordClickOverlay: NSViewRepresentable {
    let onLeftClick: (CGPoint, Int) -> Void

    func makeNSView(context _: Context) -> RewordClickNSView {
        let view = RewordClickNSView(frame: .zero)
        view.onLeftClick = onLeftClick
        return view
    }

    func updateNSView(_ nsView: RewordClickNSView, context _: Context) {
        nsView.onLeftClick = onLeftClick
        nsView.window?.invalidateCursorRects(for: nsView)
    }
}

/// AppKit `NSTextField` subclass placing the caret at a requested UTF-16 offset upon becoming first responder.
final class WordingNSTextField: NSTextField {
    var pendingCaretUTF16Offset: Int?
    var onFocusChange: ((Bool) -> Void)?

    override func becomeFirstResponder() -> Bool {
        let accepted = super.becomeFirstResponder()
        if accepted {
            if let offset = pendingCaretUTF16Offset {
                applyCaretOffset(offset)
                DispatchQueue.main.async { [weak self] in
                    MainActor.assumeIsolated {
                        self?.applyPendingCaretIfNeeded()
                    }
                }
            }
            onFocusChange?(true)
        }
        return accepted
    }

    override func selectText(_ sender: Any?) {
        super.selectText(sender)
        if let offset = pendingCaretUTF16Offset {
            applyCaretOffset(offset)
        }
    }

    override func textDidEndEditing(_ notification: Notification) {
        super.textDidEndEditing(notification)
        onFocusChange?(false)
    }

    func applyPendingCaretIfNeeded() {
        guard let offset = pendingCaretUTF16Offset, currentEditor() != nil else {
            return
        }
        pendingCaretUTF16Offset = nil
        applyCaretOffset(offset)
    }

    private func applyCaretOffset(_ offset: Int) {
        guard let editor = currentEditor() else {
            return
        }
        let length = (stringValue as NSString).length
        let clamped = min(max(0, offset), length)
        editor.selectedRange = NSRange(location: clamped, length: 0)
    }
}

private struct WordingTextFieldRepresentable: NSViewRepresentable {
    @Binding var text: String
    let isActive: Bool
    let pointSize: Double
    let focusRequestID: Int
    let targetCaretUTF16Offset: Int
    let onFocusChange: (Bool) -> Void
    let onSave: (String) -> Void
    let onCancel: () -> Void

    func makeCoordinator() -> Delegate {
        Delegate(parent: self)
    }

    func makeNSView(context: Context) -> WordingNSTextField {
        let field = WordingNSTextField(frame: .zero)
        field.setAccessibilityLabel("Edit Wording")
        field.isBordered = false
        field.isBezeled = false
        field.drawsBackground = false
        field.focusRingType = .none
        field.usesSingleLineMode = true
        field.lineBreakMode = .byTruncatingTail
        field.cell?.isScrollable = true
        field.cell?.wraps = false
        field.allowsEditingTextAttributes = false
        field.isAutomaticTextCompletionEnabled = false
        field.font = NSFont.systemFont(ofSize: pointSize)
        field.stringValue = text
        field.isEnabled = isActive
        field.isHidden = !isActive
        field.delegate = context.coordinator
        field.onFocusChange = onFocusChange
        return field
    }

    func updateNSView(_ nsView: WordingNSTextField, context: Context) {
        context.coordinator.parent = self
        nsView.onFocusChange = onFocusChange

        let targetFont = NSFont.systemFont(ofSize: pointSize)
        if nsView.font != targetFont {
            nsView.font = targetFont
        }

        if !isActive {
            context.coordinator.lastHandledFocusID = focusRequestID
            if let window = nsView.window,
               window.firstResponder === nsView || window.firstResponder === nsView.currentEditor() {
                nsView.onFocusChange = nil
                window.makeFirstResponder(nil)
            }
            nsView.isEnabled = false
            nsView.isHidden = true
            return
        }

        nsView.isEnabled = true
        nsView.isHidden = false

        let needsFocus = context.coordinator.lastHandledFocusID != focusRequestID
        if needsFocus {
            context.coordinator.lastHandledFocusID = focusRequestID
            if nsView.stringValue != text {
                nsView.stringValue = text
            }
            let targetOffset = targetCaretUTF16Offset
            nsView.pendingCaretUTF16Offset = targetOffset

            if let window = nsView.window, !nsView.isHiddenOrHasHiddenAncestor {
                if !window.isKeyWindow {
                    window.makeKeyAndOrderFront(nil)
                }
                _ = window.makeFirstResponder(nsView)
                nsView.applyPendingCaretIfNeeded()
            } else {
                DispatchQueue.main.async { [weak nsView] in
                    MainActor.assumeIsolated {
                        guard let nsView,
                              nsView.isEnabled,
                              !nsView.isHidden,
                              let window = nsView.window
                        else {
                            return
                        }
                        if !window.isKeyWindow {
                            window.makeKeyAndOrderFront(nil)
                        }
                        nsView.pendingCaretUTF16Offset = targetOffset
                        _ = window.makeFirstResponder(nsView)
                        nsView.applyPendingCaretIfNeeded()
                    }
                }
            }
        } else if nsView.stringValue != text && nsView.currentEditor() == nil {
            nsView.stringValue = text
        }
    }

    func sizeThatFits(
        _ proposal: ProposedViewSize,
        nsView: WordingNSTextField,
        context _: Context
    ) -> CGSize? {
        let lineHeight = ceil(NSLayoutManager().defaultLineHeight(for: NSFont.systemFont(ofSize: pointSize)))
        let width = proposal.width ?? nsView.intrinsicContentSize.width
        return CGSize(width: width, height: max(lineHeight, nsView.fittingSize.height))
    }

    @MainActor
    final class Delegate: NSObject, NSTextFieldDelegate {
        var parent: WordingTextFieldRepresentable
        var lastHandledFocusID: Int = -1

        init(parent: WordingTextFieldRepresentable) {
            self.parent = parent
        }

        func controlTextDidBeginEditing(_ _: Notification) {
            parent.onFocusChange(true)
        }

        func controlTextDidEndEditing(_ _: Notification) {
            parent.onFocusChange(false)
        }

        func controlTextDidChange(_ obj: Notification) {
            guard let field = obj.object as? NSTextField else {
                return
            }
            parent.text = field.stringValue
        }

        func control(
            _ control: NSControl,
            textView _: NSTextView,
            doCommandBy commandSelector: Selector
        ) -> Bool {
            if commandSelector == #selector(NSResponder.insertNewline(_:))
                || commandSelector == #selector(NSResponder.insertNewlineIgnoringFieldEditor(_:)) {
                parent.onSave(control.stringValue)
                return true
            }
            if commandSelector == #selector(NSResponder.cancelOperation(_:)) {
                parent.onCancel()
                return true
            }
            if commandSelector == #selector(NSResponder.moveUp(_:))
                || commandSelector == #selector(NSResponder.moveDown(_:))
                || commandSelector == #selector(NSResponder.pageUp(_:))
                || commandSelector == #selector(NSResponder.pageDown(_:))
                || commandSelector == #selector(NSResponder.scrollPageUp(_:))
                || commandSelector == #selector(NSResponder.scrollPageDown(_:))
                || commandSelector == #selector(NSResponder.insertTab(_:))
                || commandSelector == #selector(NSResponder.insertBacktab(_:)) {
                return true
            }
            return false
        }
    }
}
