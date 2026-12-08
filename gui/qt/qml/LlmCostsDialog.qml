// Modal LLM usage and cost summary for Help ▸ LLM Costs. Opens in a Popup.Window above the
// embedded video window, tracks bridge.spentLines reactively while open, and restores window
// activation and list focus when closed.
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

    objectName: "llmCostsDialog"
    title: qsTr("LLM Costs")
    anchors.centerIn: parent
    width: Math.min(dialog.parentWindow.width - 40,
                    Math.max(460, Math.ceil(footerRow.implicitWidth + dialog.leftPadding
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
        const view = costsScroll.contentItem as Flickable;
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

    contentItem: ScrollView {
        id: costsScroll

        clip: true
        implicitHeight: costsBody.implicitHeight
        contentHeight: costsBody.implicitHeight
        contentWidth: availableWidth
        activeFocusOnTab: contentHeight > availableHeight
        Keys.onUpPressed: costsBar.decrease()
        Keys.onDownPressed: costsBar.increase()
        ScrollBar.vertical: ScrollBar { id: costsBar }

        ColumnLayout {
            id: costsBody

            width: Math.max(0, costsScroll.availableWidth - costsBar.implicitWidth)
            spacing: 8

            Label {
                objectName: "llmCostsTitle"
                text: dialog.bridge.title
                textFormat: Text.PlainText
                font.bold: true
                wrapMode: Text.Wrap
                Layout.fillWidth: true
            }
            ColumnLayout {
                objectName: "llmCostsBody"
                spacing: 4
                Layout.fillWidth: true

                Repeater {
                    model: dialog.bridge.spentLines

                    Label {
                        required property string modelData

                        text: modelData
                        textFormat: Text.PlainText
                        wrapMode: Text.Wrap
                        Layout.fillWidth: true
                    }
                }
                Label {
                    objectName: "llmCostsEmpty"
                    visible: dialog.bridge.spentLines.length === 0
                    text: qsTr("No LLM usage recorded for this review.")
                    textFormat: Text.PlainText
                    opacity: 0.7
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }
            }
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

            objectName: "llmCostsClose"
            text: qsTr("Close")
            Layout.rightMargin: 8
            Layout.bottomMargin: 8
            onClicked: dialog.close()
            Keys.onUpPressed: costsBar.decrease()
            Keys.onDownPressed: costsBar.increase()
            Keys.onReturnPressed: closeButton.clicked()
            Keys.onEnterPressed: closeButton.clicked()
        }
    }
}
