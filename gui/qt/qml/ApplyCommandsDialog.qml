// Modal sheet showing exported mkvmerge commands after an Export tracks only run. Opens in a
// Popup.Window above the embedded video window from the status bar's View Commands… button,
// displays read-only monospace commands and the follow-up verification hint, copies all commands to
// the clipboard with transient "Copied" feedback, and restores activation and focus when closed.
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
    property bool copied: false

    signal restoreFocus

    function openSheet() {
        if (dialog.visible) {
            return;
        }
        dialog.copied = false;
        copiedTimer.stop();
        if (dialog.videoOut) {
            dialog.parentWindow.requestActivate();
        }
        dialog.open();
    }

    objectName: "applyCommandsDialog"
    title: qsTr("Exported Commands")
    anchors.centerIn: parent
    width: Math.min(dialog.parentWindow.width - 40,
                    Math.max(540, Math.ceil(footerRow.implicitWidth + dialog.leftPadding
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
        const view = commandsScroll.contentItem as Flickable;
        if (view) {
            view.contentY = view.originY;
        }
        closeButton.forceActiveFocus();
    }
    onAboutToHide: {
        // Qt clears the popup item's focus before the popup window gives up the keys.
        dialog.restoreActivation = dialog.parentWindow.active;
    }
    // The popup window can still be relinquishing focus when it emits closed.
    onClosed: {
        copiedTimer.stop();
        Qt.callLater(() => {
            if (!dialog.visible && !dialog.otherDialogsOpen && dialog.bridge.fatal === "") {
                if (dialog.restoreActivation) {
                    dialog.parentWindow.requestActivate();
                }
                if (!dialog.bridge.editing) {
                    dialog.restoreFocus();
                }
            }
        });
    }

    Timer {
        id: copiedTimer

        interval: 2500
        repeat: false
        onTriggered: dialog.copied = false
    }

    contentItem: ColumnLayout {
        spacing: 10

        Label {
            text: qsTr("Run these mkvmerge commands to remux the exported subtitle tracks:")
            textFormat: Text.PlainText
            font.bold: true
            wrapMode: Text.Wrap
            Layout.fillWidth: true
        }

        Frame {
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.minimumHeight: 64
            Layout.preferredHeight: Math.min(Math.max(96, Math.ceil(commandsText.implicitHeight) + 20),
                                             320)

            ScrollView {
                id: commandsScroll

                anchors.fill: parent
                clip: true
                contentWidth: availableWidth
                ScrollBar.vertical: ListScrollBar {
                    id: commandsBar
                }

                TextArea {
                    id: commandsText

                    objectName: "applyCommandsText"
                    readOnly: true
                    selectByMouse: true
                    text: dialog.bridge.applyCommands.join("\n")
                    textFormat: TextEdit.PlainText
                    wrapMode: TextEdit.Wrap
                    font.family: "monospace"
                    font.pointSize: dialog.font.pointSize
                    // Keep the style's inset, plus the scroll bar's width while it shows, so
                    // wrapped commands stop clear of the bar.
                    rightPadding: plainCommands.rightPadding + commandsBar.room
                    Accessible.name: qsTr("Exported mkvmerge commands")

                    // A plain area of the style's own so rightPadding reads its inset without a
                    // binding loop or assuming left and right insets match.
                    TextArea {
                        id: plainCommands

                        font: commandsText.font
                        visible: false
                        Accessible.ignored: true
                    }
                }
            }
        }

        Label {
            id: hintLabel

            objectName: "applyCommandsHint"
            text: dialog.bridge.applyCheckHint !== ""
                  ? qsTr("After running the commands above, verify them with:\n%1\nOr choose Apply Fixes… ▸ Check remuxes in the GUI.")
                    .arg(dialog.bridge.applyCheckHint)
                  : qsTr("After running the commands above, choose Apply Fixes… ▸ Check remuxes in the GUI to verify them.")
            textFormat: Text.PlainText
            wrapMode: Text.Wrap
            opacity: 0.75
            Layout.fillWidth: true
        }
    }

    footer: RowLayout {
        id: footerRow

        spacing: 8

        Label {
            id: copiedLabel

            objectName: "applyCommandsCopied"
            text: qsTr("Copied")
            textFormat: Text.PlainText
            visible: dialog.copied
            opacity: 0.85
            Layout.leftMargin: 12
            Layout.bottomMargin: 8
        }
        Item {
            Layout.fillWidth: true
            Layout.leftMargin: 8
        }
        Button {
            id: copyAllButton

            objectName: "applyCommandsCopyAll"
            text: qsTr("Copy All")
            enabled: dialog.bridge.applyCommands.length > 0
            Layout.bottomMargin: 8
            onClicked: {
                dialog.bridge.copyText(dialog.bridge.applyCommands.join("\n"));
                dialog.copied = true;
                copiedTimer.restart();
            }
            Keys.onReturnPressed: copyAllButton.clicked()
            Keys.onEnterPressed: copyAllButton.clicked()
        }
        Button {
            id: closeButton

            objectName: "applyCommandsClose"
            text: qsTr("Close")
            Layout.rightMargin: 8
            Layout.bottomMargin: 8
            onClicked: dialog.close()
            Keys.onReturnPressed: closeButton.clicked()
            Keys.onEnterPressed: closeButton.clicked()
        }
    }
}
