// The details panel, List's third column and One by One's main area: the video's place, which the
// window fills with the video (Main.qml) while the video is not out in a window of its own, 16:9 at
// the panel's width, but in One by One no taller than leaves room under it down to the row under
// the line, and no shorter than at the window's least size; under it a row of its own, which stays
// between the video and what scrolls: the video's control bar (ControlBar) while the video is in,
// and at the row's right Reject, Accept and Undo, or Cancel and the edit's Accept in Reject's and
// Accept's places while an edit is open, on one line where the panel is wide enough, else the bar
// above the decisions; then the selected finding as the window words it: its line
// as it is now above its line with the fix, each a block of its own that keeps its place from one
// finding to the next for a line of one or two lines at the block's own font (one of three or more,
// or one drawn partly in a taller fallback font, moves what is below it down), the line larger in
// One by One; a click on the block with the fix opens its edit at the nearest character, while it
// can be reworded, and while an edit is open a field for its wording takes the line's place, in the
// room the line keeps, so that nothing below the block moves as the edit opens or ends; in One by
// One a row under them with ‹ Previous, where the line is in the list, and Next ›; below them its
// banners, its mark and why it was found; its file's particulars under a disclosure; and what the
// check said of the episode selected while that is the finding's: below the finding, set off by a
// line, or alone with none selected. For a click on an episode the check found nothing in, its log
// shows alone, in the finding's place, while review keeps the finding selected: below the finding,
// the two would read as one, and the log is not the finding's.
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import Subcheck

// A Control, so that the labels in it take the size of text the window gives the panel. Its hover
// stays on, as a Control's is by default, so that what is in it still follows the pointer.
Control {
    id: panel

    required property SessionBridge bridge
    readonly property DetailView detail: bridge.detail
    // The video's place, which nothing here fills: the window puts the video there, in a window of
    // its own or in its own scene, so that the video can leave the panel.
    property alias videoSlot: slot
    // For the row's control bar, from the window. As mpv says, by way of the video's pane: where
    // the video is. And as the window decides: whether the video can go out and come back, and
    // whether the window's keys reach review.
    property string videoClock
    property bool canPopOut
    property bool keysToReview
    // Whether the video is out, a window of its own: its place goes, the row's control bar hides,
    // as the bar under the video in that window shows, and the decisions' row is the panel's first.
    property bool videoOut
    // Whether the panel is One by One's main area, the column that fills beside the slim list,
    // rather than List's third column.
    property bool oneByOne
    // The list's lines, open rows' members among them, which a move steps through and the row
    // under the line counts the selected one among.
    property int listLines
    // Whether ‹ Previous and Next › step, which the window decides, as it holds its keys back.
    property bool canStep
    // The video's place's height at the window's least size, which the window counts in its least
    // height: One by One's place is never shorter, so that the window at its least shows there what
    // it shows in List.
    property real videoLeastHeight
    // The window's line between parts, drawn here between the finding and its episode's log.
    required property color separator
    // Whether Reject and Accept have a finding to act on, which the window decides, as its menu and
    // keys act on the same one.
    required property bool canDecide
    // The window's own font, which the decision row takes rather than this panel's: its buttons
    // follow the window's size of text, as the menus and the toolbar do.
    required property font windowFont
    // The least width that shows the decisions whole, each group of the row's control bar whole and
    // One by One's row under the line whole, which follow the window's size of text and the style's
    // buttons; the window never makes the panel narrower. The decisions count at their widest,
    // whichever pair shows (decisions.groupWidth), and they and the bar inside the row's paddings.
    // The bar counts while the video is out too, though the row does not show it then, so that a
    // Pop In never widens the window. The row under the line counts in List too, so that a switch
    // of view never widens the window: in the column's margins, with room for the view's upright
    // scroll bar beside it whether one shows or not, and for the view's frame.
    readonly property real leastWidth: Math.max(decisions.leftPadding + decisions.rightPadding
                                                + Math.max(decisions.groupWidth, rowBar.leastWidth),
                                                steps.leastWidth + 2 * content.x
                                                + scroll.ScrollBar.vertical.width
                                                + scroll.framePadding)
    // The width the window gives the panel at its narrowest: its least width, or more.
    property real narrowestWidth: leastWidth
    // The least height the panel keeps under the video's place: the decisions' row whole, as it is
    // laid out at the panel's narrowest, where the window counts its least height, the control bar
    // in it wrapped as it wraps there while the video is in; and under it the finding as it is laid
    // out at that width, down to the first line of what is in the subtitles now, so that what
    // Accept and Reject act on can be read: the kind's row, whose badge is a line of the panel's
    // text tall whatever the kind says, and whose state can be taller (stateGlyphs), then that
    // block's label and its line's first line, at the line's own size, which One by One makes
    // larger, so that the window's least height follows the view. The window counts it in its least
    // height.
    readonly property real leastHeightUnderVideo: decisions.heightAt(panel.narrowestWidth)
                                                  + scroll.topPadding
                                                  + scroll.bottomPadding + row.Layout.topMargin
                                                  + Math.max(badge.implicitHeight,
                                                             stateGlyphs.implicitHeight)
                                                  + finding.spacing + nowBlock.Layout.topMargin
                                                  + nowBlock.leastFirstLineFoot
    // The room One by One keeps under the video: the decisions' row as it is laid out now, at the
    // panel's width, the control bar in it while the video is in; and the finding down to the foot
    // of the row under the line, the kind's row at its tallest (stateGlyphs) and each block at the
    // room it keeps at the panel's narrowest, then the view's paddings and the sideways scroll bar
    // along the view's foot, which takes a click there. From the fonts and the labels' words alone,
    // never the finding shown, so that the video stays put from one finding to the next and with
    // none; where a part takes less, as a block whose label wraps onto fewer lines at the panel's
    // width than at its narrowest, the row under the line ends that much higher.
    readonly property real roomUnderVideo: decisions.implicitHeight + scroll.topPadding
                                           + row.Layout.topMargin
                                           + Math.max(badge.implicitHeight,
                                                      stateGlyphs.implicitHeight)
                                           + nowBlock.Layout.topMargin + nowBlock.leastHeight
                                           + fixedBlock.Layout.topMargin + fixedBlock.leastHeight
                                           + fixedBlock.Layout.bottomMargin + steps.implicitHeight
                                           + 3 * finding.spacing + scroll.bottomPadding
                                           + scroll.ScrollBar.horizontal.height
    // The video's place's height: 16:9 at the panel's width, the video alone, as its control bar is
    // in the row under it; in One by One no taller than leaves roomUnderVideo under it, so that the
    // decisions, both lines and the row under them show with the video whole, and no shorter than
    // videoLeastHeight, under which the rest scrolls instead.
    readonly property real videoPlaceHeight: {
        const whole = slot.width * 9 / 16;
        return panel.oneByOne ? Math.max(panel.videoLeastHeight,
                                         Math.min(whole, panel.height - panel.roomUnderVideo))
                              : whole;
    }
    // Whether a greyed episode's log shows alone, in the finding's place. Its end can move no
    // selection, as a click on the finding's own row does not, so the finding comes back at its
    // top here, as another finding opens at its own, rather than as far down as the log was. An
    // edit stays open under it, as opening the episode moves no selection; the edit's field, hidden
    // with the finding, gives the window its keys meanwhile, and takes them back with the words
    // typed in it when the finding shows again.
    readonly property bool showingEpisode: bridge.showingEpisode
    // Where the field's cursor goes as the edit a click on the fix asked for opens: at the line's
    // character nearest the click, or at the end for -1. It waits for editOpened, as the field
    // takes review's wording only then, and goes with review's answer to the Edit, which can open
    // none, with a move to another finding, and with an Edit asked otherwise, by E or a menu
    // (Main.qml), so that a click's place never reaches a later edit, another finding's, or one
    // asked before review answered it. It stays as a new check or a later episode's finding
    // changes what names the finding: the Edit the click asked for is still this one's.
    property int cursorAt: -1

    // A right-click on the finding asks for its row's menu, at `at` in the panel's coordinates. A
    // greyed episode's log, in the finding's place, has none: the finding it would act on is not in
    // view.
    signal menuAsked(point at)
    // Pop Out on the row's control bar was clicked: the window takes the video out.
    signal popAsked()

    onShowingEpisodeChanged: {
        if (!panel.showingEpisode) {
            (scroll.contentItem as Flickable).contentY = 0;
            if (panel.bridge.editing) {
                panel.focusField();
            }
        }
    }

    component Heading: Label {
        topPadding: 6
        font.bold: true
        opacity: 0.7
    }

    // A decision in the row under the video, as wide as its words and its paddings, not the style's
    // least width for a button: counted for each decision whose words are narrower than that least,
    // it would keep the bar and the decisions off one line in a panel that holds both at their
    // words' widths.
    component Decision: Button {
        readonly property real wordsWidth: implicitContentWidth + leftPadding + rightPadding

        implicitWidth: wordsWidth
    }

    component Lines: ColumnLayout {
        id: lines

        property list<string> each

        spacing: 0
        visible: each.length > 0

        Repeater {
            model: lines.each

            Label {
                required property string modelData

                text: modelData
                textFormat: Text.PlainText
                wrapMode: Text.Wrap
                Layout.fillWidth: true
            }
        }
    }

    // The log's heading at the top of the panel, or the panel scrolled as far as it goes. The
    // column is laid out first, as the log has only just shown and would be placed at the next
    // frame.
    function scrollToLog() {
        content.ensurePolished();
        const view = scroll.contentItem as Flickable;
        view.contentY = Math.max(0, Math.min(logHeading.y, view.contentHeight - view.height));
    }

    // Gives the edit's field the keys, scrolled into view the least way if the panel was scrolled
    // past it, so that what is typed is seen. The field and the column are laid out first, as the
    // field has only just shown and would be placed at the next frame.
    function focusField() {
        const field = fixedBlock.field;
        fixedBlock.contentItem.ensurePolished();
        content.ensurePolished();
        const view = scroll.contentItem as Flickable;
        const top = field.mapToItem(view.contentItem, 0, 0).y;
        if (top < view.contentY) {
            view.contentY = top;
        } else if (top + field.height > view.contentY + view.height) {
            view.contentY = top + field.height - view.height;
        }
        field.forceActiveFocus();
    }

    // Saves the edit field's current text when Finding ▸ Accept triggers during an open edit,
    // restoring focus and scrolling the field into view so an empty-wording refusal leaves it
    // visible and ready to type.
    function acceptEdit() {
        if (fixedBlock.editing) {
            panel.focusField();
            panel.bridge.reword(fixedBlock.field.text);
        }
    }

    // Another finding opens at its top, once a wording being written is done; the same one,
    // refreshed or named anew, stays where it was scrolled to, and so does a log alone, whatever
    // finding is behind it. What the check said of an episode with no findings, shown for a click
    // on it, is scrolled to: the panel can be scrolled down the finding it takes the place of.
    Connections {
        target: panel.bridge

        function onDetailsMoved() {
            (scroll.contentItem as Flickable).contentY = 0;
            panel.cursorAt = -1;
        }
        function onEpisodeShown() {
            panel.scrollToLog();
        }
        // The field starts from review's wording once, as the edit opens, and is the person's from
        // then on: bound to the bridge, it would put review's wording back over the typing at every
        // change review sends while the edit is open.
        function onEditOpened() {
            const field = fixedBlock.field;
            field.text = panel.bridge.editWording;
            field.cursorPosition = panel.cursorAt >= 0 ? Math.min(panel.cursorAt, field.length)
                                                        : field.length;
            panel.cursorAt = -1;
            panel.focusField();
        }
        // With no edit open, review took the Edit while it asked, say: the click's ask ends.
        function onEditAnswered() {
            panel.cursorAt = -1;
            if (!panel.bridge.editing) {
                fixedBlock.answered();
            }
        }
    }

    // The state's glyphs laid out unseen on one line, in the font of the state's label: a glyph
    // the font lacks is drawn from a fallback, whose line can be taller than the badge, and the
    // kind row is then as tall as that. All of them, whatever the finding's decision, so that the
    // least height is the same for every finding and for none.
    Label {
        id: stateGlyphs

        objectName: "stateGlyphs"
        text: panel.detail.glyphs.join(" ")
        textFormat: Text.PlainText
        visible: false
        Accessible.ignored: true
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        // Black, so that the video's place shows before the video first draws there. It holds the
        // video alone, as tall as videoPlaceHeight.
        Rectangle {
            id: slot

            objectName: "videoSlot"
            color: "black"
            visible: !panel.videoOut
            Layout.fillWidth: true
            Layout.preferredHeight: panel.videoPlaceHeight
        }

        // Fixed between the video and what scrolls, so that it never scrolls away nor moves with
        // the finding's length. The video's control bar leads the row while the video is in, and
        // the decisions stand at the row's right, beside the bar where the row holds both on one
        // line and under it where it does not: Reject, Accept and Undo, Undo last and never
        // moving, the pair against it. Reject and Accept are greyed with nothing to act on, never
        // hidden, so that each keeps its place; while an edit is open, Cancel and the edit's Accept
        // stand in the pair's place, the edit's Accept where Accept was, a short trip from the
        // field and nowhere a second click on the block can land.
        Control {
            id: decisions

            objectName: "decisions"
            font: panel.windowFont
            leftPadding: 8
            rightPadding: 8
            topPadding: 6
            bottomPadding: 6
            Layout.fillWidth: true

            property bool made: false
            // Whether the row shows the video's control bar: while the video is in. Out, the bar
            // under the video in its own window is the one that shows.
            readonly property bool barShown: !panel.videoOut
            // The gap between the bar and the decisions under it: the bar's own spacing between its
            // lines, so that the decisions stand under it as one of its lines stands under another.
            readonly property real lineGap: rowBar.groupSpacing
            // The least gap between the bar and the decisions beside it, wide enough that the
            // decisions read as a group apart, not as one more of the bar's.
            readonly property real gap: 24
            // The decisions at their widest: Undo, the wider of the pairs beside it, whichever
            // shows, and the row's two spacings between the three buttons, so that the row's room
            // and the window's least width stay as they are as an edit opens and ends. Read from
            // each button, as the row's own width counts only those it shows, and rounded up to a
            // whole pixel, as the row lays each out.
            readonly property real groupWidth: {
                const wide = button => Math.ceil(button.implicitWidth);
                return wide(undoButton) + 2 * decisionRow.spacing
                       + Math.max(wide(rejectButton) + wide(acceptButton),
                                  wide(cancelButton) + wide(saveButton));
            }

            // The least width that holds the bar and the decisions on one line: the bar's three
            // groups end to end, the gap, and the decisions at their widest, in the row's paddings.
            readonly property real oneLineWidth: leftPadding + rightPadding + rowBar.oneLineWidth
                                                 + gap + groupWidth
            // Whether the bar and the decisions share a line: wherever both fit, the edit's pair
            // counted whether an edit is open or not, so that an edit never changes the row's
            // lines and nothing below the row moves as one opens or ends. Read from the row's
            // width, which the panel's column gives it, and from the parts' own widths, never from
            // the layout it picks, so that it cannot feed itself. The decisions are anchored to
            // the row's right on one line and on two, Undo last, so that a resize across the
            // switch never moves them sideways.
            readonly property bool oneLine: width >= oneLineWidth

            // The row's height were it `width` wide, by the same rule at the width asked: one line
            // where that width holds both, the bar in what the decisions and the gap leave it,
            // else the bar wrapped as it wraps there above the decisions. The row at a width it is
            // not laid out at, for the window's least height.
            function heightAt(width: real): real {
                const room = width - leftPadding - rightPadding;
                let content = decisionRow.implicitHeight;
                if (barShown && width >= oneLineWidth) {
                    content = Math.max(rowBar.heightAt(room - groupWidth - gap), content);
                } else if (barShown) {
                    content += rowBar.heightAt(room) + lineGap;
                }
                return topPadding + bottomPadding + content;
            }

            // Reject, Accept, Cancel and the edit's Accept are laid out the moment one shows or
            // hides, not at the next frame: until then a button just shown stands at the row's
            // start, over another button's place, and a press before the frame would reach it
            // there, the edit's Accept, which saves the wording, being the worst. A change of
            // visible, not of editing, as the buttons' own bindings have run by then; and only once
            // the row is made and shown, as a button's visible also changes with an ancestor's and
            // while the row is made, when there is nothing to lay out.
            function layOutTheRow() {
                if (made && visible) {
                    decisionRow.ensurePolished();
                }
            }

            Component.onCompleted: made = true

            contentItem: Item {
                id: rowContent

                // The decisions alone while the video is out; on one line the taller of the bar
                // and the decisions; on two the bar, as tall as it wraps at the row's width, above
                // the decisions.
                implicitHeight: !decisions.barShown
                                ? decisionRow.implicitHeight
                                : decisions.oneLine
                                  ? Math.max(rowBar.implicitHeight, decisionRow.implicitHeight)
                                  : rowBar.implicitHeight + decisions.lineGap
                                    + decisionRow.implicitHeight

                // The row's own bar; the video's pane keeps one of its own, which shows while the
                // video is out. Inside the row's paddings, so with none of its own. On one line it
                // has the row's width less the gap and the decisions at their widest, not as they
                // are now: the room the row's one-line need counts for it, which an edit's swap of
                // the pair leaves as it is; and it is centred on the line, on a whole pixel, as on
                // a half one its text and its borders would be drawn across two rows of pixels. On
                // two it spans the row.
                ControlBar {
                    id: rowBar

                    objectName: "rowBar"
                    width: decisions.oneLine
                           ? rowContent.width - decisions.groupWidth - decisions.gap
                           : rowContent.width
                    y: decisions.oneLine ? Math.round((rowContent.height - height) / 2) : 0
                    leftPadding: 0
                    rightPadding: 0
                    topPadding: 0
                    bottomPadding: 0
                    visible: decisions.barShown
                    bridge: panel.bridge
                    clock: panel.videoClock
                    // Never whether the video is out: the bar shows only while the video is in, and
                    // hidden, a Pop Out that read Pop In would change the bar's widths, which the
                    // panel's least width counts, and its name.
                    out: false
                    canPopOut: panel.canPopOut
                    keysToReview: panel.keysToReview
                    onPopAsked: panel.popAsked()
                }
                // At the row's right, as wide as its buttons, centred on the bar's line where the
                // two share one and under the bar where they do not: the decisions keep their
                // right edge on one line and on two, and whether the video is in or out. Every
                // decision button handles doubleClicked, so that Qt, which tells a double-click by
                // its presses' times, counts its second press as no click. On Reject, Accept,
                // Cancel and the edit's Accept that press lands on whichever button now stands
                // there, the swap or the move to the next finding having put it there, and a
                // decision there would be one the person never saw; or, before review has answered
                // the first, on the same button, which would ask again. On Undo a double-click
                // would take back a second decision, and the person loses it without being told; U
                // and the menu still undo one per press. The docs do not promise that a handler
                // stops that click, so aDoubleClickOnTheDecisionsActsOnce and
                // aDoubleClickOnTheDecisionsActsOnce_undo are what fail if a Qt version stops doing
                // it. The bar's buttons, in the same row, handle none: a seek or a frame step
                // clicked twice is two.
                RowLayout {
                    id: decisionRow

                    objectName: "decisionRow"
                    anchors.right: parent.right
                    // On one line on a whole pixel, as the bar is.
                    y: !decisions.barShown ? 0
                       : decisions.oneLine ? Math.round((rowContent.height - height) / 2)
                                           : rowBar.height + decisions.lineGap
                    spacing: 6

                    // The width of Reject, Accept, Cancel and the edit's Accept: the widest of
                    // their four words, so that each pair reads as a pair and an edit's swap of one
                    // pair for the other moves no edge.
                    readonly property real pairWidth: Math.max(rejectButton.wordsWidth,
                                                               acceptButton.wordsWidth,
                                                               cancelButton.wordsWidth,
                                                               saveButton.wordsWidth)

                    // Hidden while the "+" block edits, rather than while an edit is open: under
                    // a greyed episode's log, the field hidden with the finding, they show greyed,
                    // as the edit's Accept there would save words no one can see. Hidden, each is
                    // kept from a screen reader too, which is still told of a hidden item.
                    Decision {
                        id: rejectButton

                        objectName: "rejectButton"
                        implicitWidth: decisionRow.pairWidth
                        text: qsTr("Reject")
                        enabled: panel.canDecide
                        visible: !fixedBlock.editing
                        focusPolicy: Qt.NoFocus
                        Accessible.ignored: !visible
                        onClicked: panel.bridge.reject()
                        onDoubleClicked: {}
                        onVisibleChanged: decisions.layOutTheRow()
                    }
                    Decision {
                        id: acceptButton

                        objectName: "acceptButton"
                        implicitWidth: decisionRow.pairWidth
                        text: qsTr("Accept")
                        enabled: panel.canDecide
                        visible: !fixedBlock.editing
                        focusPolicy: Qt.NoFocus
                        highlighted: true
                        Accessible.ignored: !visible
                        onClicked: panel.bridge.accept()
                        onDoubleClicked: {}
                        onVisibleChanged: decisions.layOutTheRow()
                    }
                    // After Reject and Accept and before Undo, so that the edit's Accept stands
                    // where Accept does, against Undo. They take no focus, so that the field keeps
                    // the keys through a click on one, as it must when review refuses an empty
                    // wording and the edit goes on; hidden, they are kept from a screen reader, as
                    // Reject and Accept are.
                    Decision {
                        id: cancelButton

                        objectName: "cancelButton"
                        implicitWidth: decisionRow.pairWidth
                        text: qsTr("Cancel")
                        visible: fixedBlock.editing
                        focusPolicy: Qt.NoFocus
                        Accessible.ignored: !visible
                        onClicked: panel.bridge.cancelEdit()
                        onDoubleClicked: {}
                        onVisibleChanged: decisions.layOutTheRow()
                    }
                    Decision {
                        id: saveButton

                        objectName: "saveButton"
                        implicitWidth: decisionRow.pairWidth
                        text: qsTr("Accept",
                                   "the edit's button: saves the edited wording, then accepts")
                        visible: fixedBlock.editing
                        focusPolicy: Qt.NoFocus
                        highlighted: true
                        // Its words are Accept's alone, so a screen reader is told the save too.
                        Accessible.description:
                            qsTr("Saves the wording typed and accepts the finding")
                        Accessible.ignored: !visible
                        onClicked: panel.bridge.reword(fixedBlock.field.text)
                        onDoubleClicked: {}
                        onVisibleChanged: decisions.layOutTheRow()
                    }
                    // Last, so that its right edge is the row's and the pair that shows stands
                    // against it.
                    Decision {
                        id: undoButton

                        objectName: "undoButton"
                        text: qsTr("Undo")
                        enabled: !panel.bridge.editing
                        focusPolicy: Qt.NoFocus
                        onClicked: panel.bridge.undo()
                        onDoubleClicked: {}
                    }
                }
            }
        }

        ScrollView {
            id: scroll

            objectName: "detailsScroll"
            Layout.fillWidth: true
            Layout.fillHeight: true
            clip: true
            // Its lines wrap at the panel's width: left to the column, the content is as wide as
            // its longest line unwrapped, and scrolls sideways.
            contentWidth: availableWidth

            // The room at the view's sides that a frame drawn around it takes, whatever the view
            // holds, in a style that pads the view by its background's padding while that
            // background shows, as KDE's desktop style does where it frames the view and Imagine
            // does, whose background always shows. A style that pads the view some other way, by
            // padding of its own as KDE's Union and Breeze styles do, is not counted: there the
            // label of what is in the subtitles now is counted wider than it is laid out, and can
            // take more lines than the least height keeps room for. A style's background can be
            // any item, so its padding is read by name, none where it has none.
            readonly property real framePadding: {
                const side = (frame, name) => frame?.visible ? (frame[name] ?? 0) : 0;
                return side(background, "leftPadding") + side(background, "rightPadding");
            }

            // The finding, then what the check said of the episode selected, which shows with no
            // finding selected too.
            ColumnLayout {
                id: content

                width: scroll.availableWidth - 2 * x
                x: 8
                spacing: 2

                ColumnLayout {
                    id: finding

                    spacing: 2
                    visible: panel.detail.shown && !panel.bridge.showingEpisode
                    Layout.fillWidth: true
                    ContextMenu.onRequested: position => {
                        panel.menuAsked(finding.mapToItem(panel, position));
                    }

                    RowLayout {
                        id: row

                        objectName: "kindRow"
                        Layout.topMargin: 8
                        Layout.fillWidth: true
                        spacing: 6

                        Rectangle {
                            id: badge

                            color: panel.detail.kindTone
                            radius: 3
                            implicitWidth: kind.implicitWidth + 10
                            implicitHeight: kind.implicitHeight + 2

                            Label {
                                id: kind

                                objectName: "detailKind"
                                anchors.centerIn: parent
                                text: panel.detail.kind
                                textFormat: Text.PlainText
                            }
                        }
                        Label {
                            objectName: "place"
                            text: panel.detail.place
                            textFormat: Text.PlainText
                            elide: Text.ElideRight
                            Layout.fillWidth: true
                        }
                        // No wider than the room the badge leaves it, so that the row never passes
                        // the column: the place, which fills what is left, gives way first, and the
                        // state, which each decision changes, is cut short only once the place has
                        // no room left.
                        Label {
                            objectName: "state"
                            text: panel.detail.glyph + " " + panel.detail.stateWord
                            textFormat: Text.PlainText
                            color: panel.detail.stateTone
                            elide: Text.ElideRight
                            Layout.preferredWidth: Math.min(implicitWidth,
                                                            Math.max(0, row.width - badge.width
                                                                        - 2 * row.spacing))
                        }
                    }

                    // Right under the kind row, which is always one line, and each with room for
                    // two lines, so that a line of one or two lines moves neither block: the
                    // banners and the mark, which come and go, are below them.
                    ChangeBlock {
                        id: nowBlock

                        objectName: "nowBlock"
                        label: qsTr("− In the subtitles now")
                        line: panel.detail.now
                        tone: panel.detail.oldTone
                        minLines: 2
                        // Larger in One by One, to read beside a large video, yet small enough that
                        // a subtitle of two lines keeps to the block's two lines in One by One's
                        // main area at the window's least width.
                        lineStep: panel.oneByOne ? 6 : 2
                        // At the panel's narrowest, inside the view's frame, with room for a
                        // scroll bar beside the block whether one shows or not: a style that draws
                        // its bar beside the view's content pads the view by it only while the
                        // finding overflows, and counted from that padding, the window's least
                        // height would change from one finding to the next.
                        leastWidth: panel.narrowestWidth - scroll.framePadding
                                    - scroll.ScrollBar.vertical.width - 2 * content.x
                        Layout.topMargin: 8
                        Layout.fillWidth: true
                    }
                    ChangeBlock {
                        id: fixedBlock

                        objectName: "fixedBlock"
                        label: panel.detail.edited ? qsTr("+ With your wording")
                                                   : qsTr("+ With the fix")
                        // The longer of its two labels, so that the room kept for the block is the
                        // same before and after a wording of the person's own.
                        widestLabel: qsTr("+ With your wording")
                        line: panel.detail.fixed
                        tone: panel.detail.newTone
                        minLines: 2
                        lineStep: nowBlock.lineStep
                        leastWidth: nowBlock.leastWidth
                        editing: panel.bridge.editing && !panel.showingEpisode
                        rewordable: panel.canDecide && panel.bridge.canEdit
                        Layout.topMargin: 8
                        Layout.bottomMargin: 4
                        Layout.fillWidth: true
                        onSaved: wording => panel.bridge.reword(wording)
                        onCancelled: panel.bridge.cancelEdit()
                        onRewordAsked: at => {
                            panel.cursorAt = at;
                            panel.bridge.edit();
                        }
                    }
                    // In One by One, where the line is in the list, between ‹ Previous and Next ›,
                    // which step through it as K and J do: neither handles doubleClicked, so that
                    // a double-click is two moves, as two presses of J are. In the window's size
                    // of text, as the decisions' row is. Each greyed at its end of the list, and
                    // both while they cannot step (canStep). Hidden, its parts are kept from a
                    // screen reader, which is still told of a hidden item.
                    Control {
                        id: steps

                        // The least width that shows the row whole: its buttons and the widest
                        // count it keeps room for, each rounded up to a whole pixel, as the row
                        // lays each out. From the parts, not the row's own width, which counts only
                        // what it lays out, nothing while the row hides.
                        readonly property real leastWidth: Math.ceil(previousButton.implicitWidth)
                                                           + Math.ceil(nextButton.implicitWidth)
                                                           + Math.ceil(widestPosition.implicitWidth)
                                                           + 2 * stepsRow.spacing + leftPadding
                                                           + rightPadding

                        objectName: "steps"
                        font: panel.windowFont
                        visible: panel.oneByOne
                        leftPadding: 0
                        rightPadding: 0
                        topPadding: 4
                        bottomPadding: 4
                        Layout.fillWidth: true
                        // Clear of the view's upright scroll bar where a style draws it over the
                        // column past its margin, as Fusion does, so that Next › is seen and
                        // clicked whole whether the bar shows or not; there the room the least
                        // width keeps for the bar holds it. A style that pads the view by the bar
                        // takes the bar twice, by that padding and by this margin, and at the
                        // least width leaves the count this margin less than the room kept for it.
                        Layout.rightMargin: Math.max(0, scroll.ScrollBar.vertical.width - content.x)

                        contentItem: RowLayout {
                            id: stepsRow

                            spacing: 6

                            Button {
                                id: previousButton

                                objectName: "previousButton"
                                text: qsTr("‹ Previous")
                                enabled: panel.canStep && panel.bridge.selected > 0
                                focusPolicy: Qt.NoFocus
                                Accessible.name: qsTr("Previous")
                                Accessible.ignored: !visible
                                onClicked: panel.bridge.move(-1)
                            }
                            // Centred between the buttons; a count wider than the room kept for it
                            // is cut short.
                            Label {
                                id: positionLabel

                                objectName: "position"
                                text: panel.bridge.selected >= 0
                                      ? qsTr("%1 of %2").arg(panel.bridge.selected + 1)
                                                       .arg(panel.listLines)
                                      : ""
                                textFormat: Text.PlainText
                                horizontalAlignment: Text.AlignHCenter
                                elide: Text.ElideRight
                                Accessible.ignored: !visible
                                Layout.fillWidth: true
                            }
                            Button {
                                id: nextButton

                                objectName: "nextButton"
                                text: qsTr("Next ›")
                                enabled: panel.canStep && panel.bridge.selected >= 0
                                         && panel.bridge.selected < panel.listLines - 1
                                focusPolicy: Qt.NoFocus
                                Accessible.name: qsTr("Next")
                                Accessible.ignored: !visible
                                onClicked: panel.bridge.move(1)
                            }
                        }

                        // The widest count the row keeps room for, four digits each, laid out
                        // unseen in the row's font.
                        Label {
                            id: widestPosition

                            text: qsTr("%1 of %2").arg(8888).arg(8888)
                            textFormat: Text.PlainText
                            visible: false
                            Accessible.ignored: true
                        }
                    }
                    Lines {
                        objectName: "banners"
                        each: panel.detail.banners
                        Layout.fillWidth: true
                    }
                    Label {
                        objectName: "mark"
                        text: panel.detail.mark
                        textFormat: Text.PlainText
                        visible: text !== ""
                        wrapMode: Text.Wrap
                        Layout.fillWidth: true
                    }

                    Heading {
                        text: qsTr("Why")
                        visible: panel.detail.reason !== ""
                    }
                    Label {
                        objectName: "reason"
                        text: panel.detail.reason
                        textFormat: Text.PlainText
                        visible: text !== ""
                        wrapMode: Text.Wrap
                        Layout.fillWidth: true
                    }

                    Heading {
                        text: qsTr("Around it")
                        visible: panel.detail.before.length + panel.detail.after.length > 0
                    }
                    Lines {
                        objectName: "before"
                        each: panel.detail.before
                        opacity: 0.7
                        Layout.fillWidth: true
                    }
                    // The line itself between its neighbours, so that it shows which come before
                    // it.
                    Label {
                        objectName: "between"
                        text: panel.detail.now
                        textFormat: Text.RichText
                        visible: panel.detail.before.length + panel.detail.after.length > 0
                        wrapMode: Text.Wrap
                        Layout.fillWidth: true
                    }
                    Lines {
                        objectName: "after"
                        each: panel.detail.after
                        opacity: 0.7
                        Layout.fillWidth: true
                    }

                    Label {
                        objectName: "episodes"
                        text: panel.detail.episodes
                        textFormat: Text.PlainText
                        visible: text !== ""
                        topPadding: 6
                        wrapMode: Text.Wrap
                        Layout.fillWidth: true
                    }
                    Lines {
                        objectName: "timing"
                        each: panel.detail.timing
                        Layout.topMargin: 6
                        Layout.fillWidth: true
                    }

                    ColumnLayout {
                        id: retimeSection

                        objectName: "retimeSection"
                        visible: panel.detail.isRetime
                        spacing: 4
                        Layout.topMargin: 6
                        Layout.fillWidth: true

                        Lines {
                            objectName: "retimeSummary"
                            each: panel.detail.retimeSummary
                            Layout.fillWidth: true
                        }

                        Heading {
                            objectName: "retimeFlaggedHeading"
                            visible: panel.detail.retimeFlagged.length > 0
                            text: panel.detail.retimeLocked
                                  ? qsTr("Flagged cues (locked — already applied)")
                                  : qsTr("Flagged cues")
                            textFormat: Text.PlainText
                            wrapMode: Text.Wrap
                            Layout.fillWidth: true
                        }

                        Repeater {
                            model: panel.detail.retimeFlagged

                            ColumnLayout {
                                id: cueRow

                                required property int index
                                required property var modelData

                                readonly property int cueIndex: Number(modelData.cueIndex)
                                readonly property int cueNumber: Number(modelData.cueNumber)
                                readonly property string cueTime: String(modelData.time)
                                readonly property string cueReason: String(modelData.reason)
                                readonly property string cueText: String(modelData.text)
                                readonly property bool cueSkipped: Boolean(modelData.skipped)
                                readonly property string cueSkipConflict:
                                    String(modelData.skipConflict)

                                objectName: "retimeCueRow" + cueRow.index
                                spacing: 2
                                Layout.topMargin: 4
                                Layout.fillWidth: true

                                RowLayout {
                                    spacing: 6
                                    Layout.fillWidth: true

                                    Label {
                                        text: qsTr("#%1 · %2").arg(cueRow.cueNumber)
                                                              .arg(cueRow.cueTime)
                                        textFormat: Text.PlainText
                                        font.bold: true
                                        opacity: cueRow.cueSkipped ? 0.65 : 1.0
                                        wrapMode: Text.Wrap
                                        Layout.fillWidth: true
                                    }

                                    Button {
                                        objectName: "retimePlayButton" + cueRow.index
                                        text: qsTr("Play")
                                        focusPolicy: Qt.NoFocus
                                        onClicked: panel.bridge.playRetimeCue(cueRow.cueIndex)
                                    }

                                    // Wrap the checkbox so HoverHandler still shows the conflict,
                                    // mutating-apply, or locked explanation while disabled.
                                    Item {
                                        implicitWidth: skipCheck.implicitWidth
                                        implicitHeight: skipCheck.implicitHeight

                                        CheckBox {
                                            id: skipCheck

                                            objectName: "retimeSkipCheck" + cueRow.index
                                            text: qsTr("Skip")
                                            focusPolicy: Qt.NoFocus
                                            checked: cueRow.cueSkipped
                                            enabled: !panel.detail.retimeLocked
                                                     && !panel.bridge.jobMutatingApply
                                                     && cueRow.cueSkipConflict === ""
                                            // Re-bind after Qt's built-in toggle so local checked
                                            // state stays synchronized with core's authoritative
                                            // modelData.skipped even when a toggle is refused.
                                            onClicked: {
                                                skipCheck.checked =
                                                    Qt.binding(() => cueRow.cueSkipped);
                                                panel.bridge.toggleRetimeSkip(cueRow.cueIndex);
                                            }
                                        }

                                        HoverHandler {
                                            id: skipHover
                                        }

                                        ToolTip {
                                            id: skipTip

                                            objectName: "retimeSkipToolTip" + cueRow.index
                                            text: panel.detail.retimeLocked
                                                  ? qsTr("Already applied; restore .orig or "
                                                         + "recheck to change skips")
                                                  : panel.bridge.jobMutatingApply
                                                    ? qsTr("Fixes are still being applied")
                                                    : cueRow.cueSkipConflict
                                            visible: skipHover.hovered && text !== ""
                                            delay: 400

                                            contentItem: Text {
                                                text: skipTip.text
                                                textFormat: Text.PlainText
                                                font: skipTip.font
                                                color: skipTip.palette.toolTipText
                                                wrapMode: Text.Wrap
                                            }
                                        }
                                    }
                                }

                                Label {
                                    text: cueRow.cueReason
                                    textFormat: Text.PlainText
                                    visible: text !== ""
                                    opacity: 0.75
                                    wrapMode: Text.Wrap
                                    Layout.fillWidth: true
                                }

                                Label {
                                    text: cueRow.cueText
                                    textFormat: Text.PlainText
                                    visible: text !== ""
                                    opacity: cueRow.cueSkipped ? 0.65 : 1.0
                                    wrapMode: Text.Wrap
                                    Layout.fillWidth: true
                                }

                                Label {
                                    text: cueRow.cueSkipConflict
                                    textFormat: Text.PlainText
                                    visible: !panel.detail.retimeLocked && text !== ""
                                    opacity: 0.75
                                    wrapMode: Text.Wrap
                                    Layout.fillWidth: true
                                }
                            }
                        }
                    }

                    ToolButton {
                        id: technical

                        objectName: "technical"
                        text: (checked ? "▾ " : "▸ ") + qsTr("Technical details")
                        checkable: true
                        focusPolicy: Qt.NoFocus
                        Layout.topMargin: 6
                    }
                    Lines {
                        objectName: "technicalLines"
                        each: panel.detail.technical
                        visible: technical.checked
                        opacity: 0.7
                        Layout.fillWidth: true
                    }
                }

                // Only between the two: alone, the log has nothing above it to be set off from.
                Rectangle {
                    objectName: "episodeLogDivider"
                    color: panel.separator
                    implicitHeight: 1
                    visible: logHeading.visible && finding.visible
                    Layout.fillWidth: true
                    Layout.topMargin: 10
                }
                // Wrapped at the column's width: unwrapped, the heading is as wide as its words at
                // the least, the column lays out all it holds at least that wide, and the view cuts
                // every block of the finding at its right edge.
                Heading {
                    id: logHeading

                    objectName: "episodeLogHeading"
                    text: qsTr("What the check said of %1").arg(panel.bridge.episodeName)
                    textFormat: Text.PlainText
                    visible: panel.bridge.episodeName !== ""
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }
                Lines {
                    objectName: "episodeLog"
                    each: panel.bridge.episodeLog
                    Layout.fillWidth: true
                }
            }
        }
    }
}
