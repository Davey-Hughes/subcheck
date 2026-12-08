// Modal review picker for File ▸ Open Review… (Ctrl+O). Opens in a Popup.Window above the
// embedded video window, pre-selects the active review, supports Up/Down/Return/double-click,
// and restores window activation and list focus when dismissed.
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

    function openPicker() {
        if (dialog.visible) {
            return;
        }
        reviewList.currentIndex = reviewList.count > 0
                                  ? Math.max(0, dialog.bridge.folders.openRow()) : -1;
        if (dialog.videoOut) {
            dialog.parentWindow.requestActivate();
        }
        dialog.open();
    }

    function acceptCurrent() {
        if (reviewList.currentIndex >= 0 && reviewList.currentIndex < reviewList.count) {
            dialog.bridge.openFolder(reviewList.currentIndex);
            dialog.close();
        }
    }

    objectName: "openReviewDialog"
    title: qsTr("Open Review")
    anchors.centerIn: parent
    width: Math.min(dialog.parentWindow.width - 40,
                    Math.max(520, Math.ceil(footerRow.implicitWidth + dialog.leftPadding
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
        if (reviewList.count > 0 && reviewList.currentIndex >= 0) {
            reviewList.ensurePolished();
            reviewList.positionViewAtIndex(reviewList.currentIndex, ListView.Contain);
        }
        reviewList.forceActiveFocus();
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

    contentItem: Item {
        implicitHeight: reviewList.count > 0
                        ? Math.max(Math.min(reviewList.count, 4)
                                   * (2 * Math.ceil(metrics.lineSpacing) + 20),
                                   Math.min(Math.ceil(reviewList.contentHeight), 360))
                        : Math.ceil(emptyLabel.implicitHeight) + 32

        ListView {
            id: reviewList

            objectName: "openReviewList"
            anchors.fill: parent
            clip: true
            boundsBehavior: Flickable.StopAtBounds
            model: dialog.bridge.folders
            activeFocusOnTab: reviewList.count > 0
            keyNavigationEnabled: true
            Keys.onReturnPressed: dialog.acceptCurrent()
            Keys.onEnterPressed: dialog.acceptCurrent()

            ScrollBar.vertical: ListScrollBar {
                id: listScrollBar

                objectName: "openReviewScrollBar"
            }

            delegate: ItemDelegate {
                id: row

                required property int index
                required property string name
                required property string path
                required property int count

                readonly property color ink: row.highlighted ? row.palette.highlightedText
                                                             : row.palette.text

                objectName: "openReviewItem" + index
                width: ListView.view.width - listScrollBar.room
                highlighted: ListView.isCurrentItem
                focusPolicy: Qt.NoFocus
                onClicked: {
                    reviewList.currentIndex = row.index;
                    reviewList.forceActiveFocus();
                }
                onDoubleClicked: {
                    reviewList.currentIndex = row.index;
                    dialog.acceptCurrent();
                }

                contentItem: RowLayout {
                    spacing: 12

                    ColumnLayout {
                        spacing: 2
                        Layout.fillWidth: true
                        Layout.preferredWidth: 0

                        Label {
                            objectName: "openReviewName"
                            text: row.name
                            textFormat: Text.PlainText
                            font.bold: true
                            elide: Text.ElideRight
                            color: row.ink
                            Layout.fillWidth: true
                        }
                        Label {
                            objectName: "openReviewPath"
                            text: row.path
                            textFormat: Text.PlainText
                            opacity: 0.7
                            elide: Text.ElideMiddle
                            color: row.ink
                            Layout.fillWidth: true
                        }
                    }
                    Label {
                        objectName: "openReviewCount"
                        text: row.count > 0 ? row.count : ""
                        textFormat: Text.PlainText
                        opacity: 0.7
                        color: row.ink
                    }
                }
            }

            Label {
                id: emptyLabel

                objectName: "openReviewEmpty"
                anchors.centerIn: parent
                width: Math.max(0, reviewList.width - 24)
                visible: reviewList.count === 0
                text: qsTr("No reviews found.")
                textFormat: Text.PlainText
                horizontalAlignment: Text.AlignHCenter
                opacity: 0.7
                wrapMode: Text.Wrap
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
            id: cancelButton

            objectName: "openReviewCancel"
            text: qsTr("Cancel")
            Layout.bottomMargin: 8
            onClicked: dialog.close()
            Keys.onReturnPressed: cancelButton.clicked()
            Keys.onEnterPressed: cancelButton.clicked()
        }
        Button {
            id: openButton

            objectName: "openReviewOpen"
            text: qsTr("Open")
            highlighted: true
            enabled: reviewList.currentIndex >= 0 && reviewList.count > 0
            Layout.rightMargin: 8
            Layout.bottomMargin: 8
            onClicked: dialog.acceptCurrent()
            Keys.onReturnPressed: openButton.clicked()
            Keys.onEnterPressed: openButton.clicked()
        }
    }
}
