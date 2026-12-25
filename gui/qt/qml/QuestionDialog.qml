// Confirmation sheet for Apply Fixes, Check Episode Again, and Stop and Quit. Modeled on
// lineBreakDialog: opens in a Popup.Window above the embedded video when core asks a question,
// updates live quit progress in place without reopening, focuses the safe cancel button by
// default, and closes cleanly without answering false if core withdraws the question.
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import Subcheck

Dialog {
    id: dialog

    required property SessionBridge bridge
    required property ApplicationWindow parentWindow
    required property bool settingsOpen
    required property bool lineBreakOpen
    required property bool videoOut

    readonly property int currentId: dialog.bridge.fatal === "" && !dialog.settingsOpen
                                     && dialog.bridge.questionKind !== ""
                                     ? dialog.bridge.questionId : 0
    property int offeredId: 0
    property bool restoreActivation: false

    signal restoreFocus

    objectName: "questionDialog"
    title: dialog.bridge.questionTitle
    anchors.centerIn: parent
    width: Math.min(dialog.parentWindow.width - 40,
                    Math.max(520, Math.ceil(footerRow.implicitWidth + dialog.leftPadding
                                            + dialog.rightPadding)))
    // The video's own window would draw over an item popup.
    popupType: Popup.Window
    modal: true
    focus: true
    font: dialog.parentWindow.font
    closePolicy: Popup.CloseOnEscape

    onCurrentIdChanged: {
        if (dialog.offeredId !== 0 && dialog.offeredId !== currentId) {
            dialog.offeredId = 0;
            dialog.close();
        }
        if (currentId !== 0) {
            dialog.offeredId = currentId;
            if (dialog.videoOut) {
                dialog.parentWindow.requestActivate();
            }
            dialog.open();
        }
    }
    onOpened: cancelButton.forceActiveFocus()
    onAboutToHide: {
        // Qt clears the popup item's focus before the popup window gives up the keys.
        dialog.restoreActivation = dialog.parentWindow.active;
        const asking = dialog.offeredId !== 0;
        dialog.offeredId = 0;
        if (asking) {
            dialog.bridge.answerQuestion(false);
        }
    }
    // The popup window can still be relinquishing focus when it emits closed.
    onClosed: Qt.callLater(() => {
        if (!dialog.visible && !dialog.settingsOpen && !dialog.lineBreakOpen
                && dialog.bridge.fatal === "") {
            if (dialog.restoreActivation) {
                dialog.parentWindow.requestActivate();
            }
            if (!dialog.bridge.editing) {
                dialog.restoreFocus();
            }
        }
    })

    contentItem: ColumnLayout {
        spacing: 8

        Label {
            objectName: "questionHeading"
            text: dialog.bridge.questionHeading
            textFormat: Text.PlainText
            font.bold: true
            wrapMode: Text.Wrap
            Layout.fillWidth: true
        }
        Label {
            objectName: "questionBody"
            text: dialog.bridge.questionBody
            textFormat: Text.PlainText
            visible: text !== ""
            wrapMode: Text.Wrap
            Layout.fillWidth: true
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
            id: cancelButton

            objectName: "questionCancel"
            text: dialog.bridge.questionCancelLabel
            Layout.bottomMargin: 8
            onClicked: dialog.close()
            Keys.onReturnPressed: cancelButton.clicked()
            Keys.onEnterPressed: cancelButton.clicked()
        }
        Button {
            id: previewButton

            objectName: "questionPreview"
            text: qsTr("Preview Only")
            visible: dialog.bridge.questionCanPreview
            enabled: dialog.offeredId !== 0
            Layout.bottomMargin: 8
            onClicked: {
                dialog.offeredId = 0;
                dialog.bridge.previewFromApplyQuestion();
                dialog.close();
            }
            Keys.onReturnPressed: previewButton.clicked()
            Keys.onEnterPressed: previewButton.clicked()
        }
        Button {
            id: acceptButton

            objectName: "questionAccept"
            text: dialog.bridge.questionAcceptLabel
            highlighted: true
            enabled: dialog.offeredId !== 0
            Layout.rightMargin: 8
            Layout.bottomMargin: 8
            onClicked: {
                dialog.offeredId = 0;
                dialog.bridge.answerQuestion(true);
                dialog.close();
            }
            Keys.onReturnPressed: acceptButton.clicked()
            Keys.onEnterPressed: acceptButton.clicked()
        }
    }
}
