// Modal keyboard shortcuts reference for Help ▸ Keyboard Shortcuts (?). Opens in a Popup.Window
// above the embedded video window, formats shortcuts with native platform glyphs/modifiers,
// scrolls with Up/Down, and restores window activation and list focus when closed.
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import Subcheck

Dialog {
    id: dialog

    required property SessionBridge bridge
    required property ApplicationWindow parentWindow
    required property bool otherDialogsOpen
    required property bool videoOut

    property bool restoreActivation: false

    signal restoreFocus

    function openSheet() {
        if (dialog.visible) {
            return;
        }
        if (dialog.videoOut) {
            dialog.parentWindow.requestActivate();
        }
        dialog.open();
    }

    component SectionTitle: Label {
        font.bold: true
        textFormat: Text.PlainText
        wrapMode: Text.Wrap
        Layout.columnSpan: 2
        Layout.fillWidth: true
        Layout.topMargin: 8
    }

    component KeyCell: Label {
        font.bold: true
        textFormat: Text.PlainText
        Layout.alignment: Qt.AlignLeft | Qt.AlignTop
    }

    component DescCell: Label {
        textFormat: Text.PlainText
        wrapMode: Text.Wrap
        Layout.fillWidth: true
        Layout.alignment: Qt.AlignLeft | Qt.AlignTop
    }

    objectName: "shortcutsDialog"
    title: qsTr("Keyboard Shortcuts")
    anchors.centerIn: parent
    width: Math.min(dialog.parentWindow.width - 40,
                    Math.max(560, Math.ceil(36 * metrics.averageCharacterWidth),
                             Math.ceil(footerRow.implicitWidth + dialog.leftPadding
                                       + dialog.rightPadding)))
    height: Math.min(dialog.parentWindow.height - 40, dialog.implicitHeight)
    // The video's own window would draw over an item popup.
    popupType: Popup.Window
    modal: true
    focus: true
    font: dialog.parentWindow.font
    closePolicy: Popup.CloseOnEscape

    onOpened: {
        footerRow.ensurePolished();
        const view = shortcutsScroll.contentItem as Flickable;
        view.contentY = view.originY;
        closeButton.forceActiveFocus();
    }
    onAboutToHide: {
        // Qt clears the popup item's focus before the popup window gives up the keys.
        dialog.restoreActivation = dialog.parentWindow.active;
    }
    // The popup window can still be relinquishing focus when it emits closed.
    onClosed: Qt.callLater(() => {
        if (!dialog.visible && !dialog.otherDialogsOpen && dialog.bridge.fatal === "") {
            if (dialog.restoreActivation) {
                dialog.parentWindow.requestActivate();
            }
            if (!dialog.bridge.editing) {
                dialog.restoreFocus();
            }
        }
    })

    FontMetrics {
        id: metrics

        font: dialog.font
    }

    contentItem: ScrollView {
        id: shortcutsScroll

        objectName: "shortcutsScroll"
        clip: true
        implicitHeight: shortcutsBody.implicitHeight
        contentHeight: shortcutsBody.implicitHeight
        contentWidth: availableWidth
        activeFocusOnTab: contentHeight > availableHeight
        Keys.onUpPressed: shortcutsBar.decrease()
        Keys.onDownPressed: shortcutsBar.increase()
        ScrollBar.vertical: ScrollBar {
            id: shortcutsBar

            objectName: "shortcutsScrollBar"
        }

        GridLayout {
            id: shortcutsBody

            objectName: "shortcutsBody"
            width: Math.max(0, shortcutsScroll.availableWidth - shortcutsBar.implicitWidth)
            columns: 2
            columnSpacing: 16
            rowSpacing: 4

            SectionTitle {
                text: qsTr("Navigation")
                Layout.topMargin: 0
            }
            KeyCell { text: "J / ↓" }
            DescCell { text: qsTr("Next finding") }
            KeyCell { text: "K / ↑" }
            DescCell { text: qsTr("Previous finding") }
            KeyCell { text: dialog.bridge.nativeShortcut("Home") + " / G" }
            DescCell { text: qsTr("First finding") }
            KeyCell {
                text: dialog.bridge.nativeShortcut("End") + " / "
                      + dialog.bridge.nativeShortcut("Shift+G")
            }
            DescCell { text: qsTr("Last finding") }
            KeyCell {
                text: dialog.bridge.nativeShortcut("PgUp") + " / "
                      + dialog.bridge.nativeShortcut("PgDown")
            }
            DescCell { text: qsTr("Page up / down") }
            KeyCell { text: "N / P" }
            DescCell { text: qsTr("Next / previous episode") }
            KeyCell { text: dialog.bridge.nativeShortcut("Return") }
            DescCell { text: qsTr("Show or hide each episode") }
            KeyCell { text: dialog.bridge.nativeShortcut("Ctrl+F") }
            DescCell { text: qsTr("Find") }
            KeyCell { text: "F" }
            DescCell { text: qsTr("Cycle filter") }

            SectionTitle { text: qsTr("Decisions & Editing") }
            KeyCell { text: "A" }
            DescCell { text: qsTr("Accept") }
            KeyCell { text: "R" }
            DescCell { text: qsTr("Reject") }
            KeyCell { text: "E" }
            DescCell { text: qsTr("Edit wording") }
            KeyCell { text: "L" }
            DescCell { text: qsTr("Keep the line break") }
            KeyCell { text: "X" }
            DescCell { text: qsTr("Back to undecided") }
            KeyCell { text: "U / " + dialog.bridge.nativeShortcut("Ctrl+Z") }
            DescCell { text: qsTr("Undo") }
            KeyCell { text: dialog.bridge.nativeShortcut("Ctrl+C") }
            DescCell { text: qsTr("Copy subtitle line") }

            SectionTitle { text: qsTr("Video") }
            KeyCell { text: "O" }
            DescCell { text: qsTr("Show in video") }
            KeyCell { text: dialog.bridge.nativeShortcut("Space") }
            DescCell { text: qsTr("Play/Pause") }
            KeyCell { text: "← / →" }
            DescCell { text: qsTr("Back / forward 5 s") }
            KeyCell { text: ", / ." }
            DescCell { text: qsTr("Back / forward 1 s") }
            KeyCell { text: "[ / ]" }
            DescCell { text: qsTr("Previous / next frame") }
            KeyCell { text: dialog.bridge.nativeShortcut("Shift+O") }
            DescCell { text: qsTr("Close video") }

            SectionTitle { text: qsTr("Reviews, View & Jobs") }
            KeyCell { text: dialog.bridge.nativeShortcut("Ctrl+N") }
            DescCell { text: qsTr("Check a Folder…") }
            KeyCell { text: dialog.bridge.nativeShortcut("Ctrl+O") }
            DescCell { text: qsTr("Open review") }
            KeyCell {
                text: dialog.bridge.nativeShortcut("Ctrl+1") + " / "
                      + dialog.bridge.nativeShortcut("Ctrl+2")
            }
            DescCell { text: qsTr("List / One by One") }
            KeyCell { text: "V" }
            DescCell { text: qsTr("Show folders / newest check") }
            KeyCell { text: "C" }
            DescCell { text: qsTr("Check episode again") }
            KeyCell { text: dialog.bridge.nativeShortcut("Shift+A") }
            DescCell { text: qsTr("Apply fixes") }
            KeyCell { text: dialog.bridge.nativeShortcut("Shift+D") }
            DescCell { text: qsTr("Preview fixes") }
            KeyCell { text: dialog.bridge.nativeShortcut("Ctrl+,") }
            DescCell { text: qsTr("Settings") }
            KeyCell { text: dialog.bridge.nativeShortcut("Ctrl+W") }
            DescCell { text: qsTr("Close") }
            KeyCell { text: "Q / " + dialog.bridge.nativeShortcut("Ctrl+Q") }
            DescCell { text: qsTr("Quit") }
            KeyCell { text: "?" }
            DescCell { text: qsTr("Keyboard shortcuts") }
        }
    }

    footer: RowLayout {
        id: footerRow

        spacing: 8

        Item {
            Layout.fillWidth: true
            Layout.leftMargin: 8
        }
        Button {
            id: closeButton

            objectName: "shortcutsClose"
            text: qsTr("Close")
            Layout.rightMargin: 8
            Layout.bottomMargin: 8
            onClicked: dialog.close()
            Keys.onUpPressed: shortcutsBar.decrease()
            Keys.onDownPressed: shortcutsBar.increase()
            Keys.onReturnPressed: closeButton.clicked()
            Keys.onEnterPressed: closeButton.clicked()
        }
    }
}
