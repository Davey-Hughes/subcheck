// Dedicated non-modal video preview window shared by Check Timing, Check Audio Sync, and
// Preview ASR Retime. Lazy-loads MpvItem on first open so unused sessions create zero extra
// libmpv instances, and closes playback immediately on hide or main-window shutdown.
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import Subcheck

ApplicationWindow {
    id: win

    required property ToolVideoBridge toolVideo
    required property WindowSettings settings
    required property ApplicationWindow parentWindow

    property bool everOpened: false

    readonly property bool darkPalette: win.palette.window.hslLightness < 0.5
    readonly property MpvItem loadedVideo: videoLoader.item as MpvItem
    readonly property string videoClock: win.loadedVideo !== null ? win.loadedVideo.clock : ""
    readonly property bool shortcutsActive: win.visible && !audioCombo.popup.visible

    function openPreview(file: string, atMs: double, exactFrame: bool, sid: int, aid: int,
                         play: bool, forcePause: bool, title: string, audioChoices: var) {
        win.everOpened = true;
        win.toolVideo.openPreview(file, atMs, exactFrame, sid, aid, play, forcePause, title,
                                  audioChoices);
        win.settings.showReportWindow(win, win.parentWindow, "toolVideo");
        win.raise();
        win.requestActivate();
    }

    function closeTool() {
        if (win.visible) {
            win.close();
            return;
        }
        if (win.toolVideo.hasFile) {
            win.toolVideo.closePreview();
        }
        win.settings.keepReportWindow("toolVideo");
    }

    function syncAudioIndex() {
        const choices = win.toolVideo.audioChoices;
        for (let i = 0; i < choices.length; ++i) {
            if (Number(choices[i].aid) === win.toolVideo.currentAid) {
                audioCombo.currentIndex = i;
                return;
            }
        }
        audioCombo.currentIndex = choices.length > 0 ? 0 : -1;
    }

    objectName: "toolVideoWindow"
    flags: Qt.Window
    modality: Qt.NonModal
    transientParent: null
    visible: false
    minimumWidth: 480
    minimumHeight: 320
    font.pointSize: win.settings.windowTextSize
    title: win.toolVideo.titleText !== ""
           ? qsTr("%1 · subcheck").arg(win.toolVideo.titleText)
           : qsTr("Video Preview · subcheck")

    onClosing: {
        win.settings.keepReportWindow("toolVideo");
        win.toolVideo.closePreview();
    }

    Connections {
        target: win.toolVideo

        function onAudioChoicesChanged() {
            win.syncAudioIndex();
        }

        function onCurrentAidChanged() {
            win.syncAudioIndex();
        }
    }

    Shortcut {
        enabled: win.shortcutsActive && win.toolVideo.hasFile
        sequence: "Space"
        onActivated: win.toolVideo.togglePlayPause()
    }
    Shortcut {
        enabled: win.shortcutsActive && win.toolVideo.hasFile
        sequence: "Left"
        onActivated: win.toolVideo.seekBy(-5)
    }
    Shortcut {
        enabled: win.shortcutsActive && win.toolVideo.hasFile
        sequence: "Right"
        onActivated: win.toolVideo.seekBy(5)
    }
    Shortcut {
        enabled: win.shortcutsActive && win.toolVideo.hasFile
        sequence: ","
        onActivated: win.toolVideo.seekBy(-1)
    }
    Shortcut {
        enabled: win.shortcutsActive && win.toolVideo.hasFile
        sequence: "."
        onActivated: win.toolVideo.seekBy(1)
    }
    Shortcut {
        enabled: win.shortcutsActive && win.toolVideo.hasFile
        sequence: "["
        onActivated: win.toolVideo.stepFrame(-1)
    }
    Shortcut {
        enabled: win.shortcutsActive && win.toolVideo.hasFile
        sequence: "]"
        onActivated: win.toolVideo.stepFrame(1)
    }
    Shortcut {
        enabled: win.shortcutsActive
        sequences: ["Ctrl+W", "Escape"]
        onActivated: win.close()
    }

    FontMetrics {
        id: wordFont

        font: playWord.font
    }
    TextMetrics {
        id: playRoom

        font: playWord.font
        text: qsTr("Play")
    }
    TextMetrics {
        id: pauseRoom

        font: playWord.font
        text: qsTr("Pause")
    }
    TextMetrics {
        id: clockRoom

        font: clockLabel.font
        text: "0:00:00.000"
    }
    TextMetrics {
        id: dashesRoom

        font: clockLabel.font
        text: clockLabel.dashes
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        Rectangle {
            color: "black"
            Layout.fillWidth: true
            Layout.fillHeight: true

            Loader {
                id: videoLoader

                objectName: "toolVideoLoader"
                anchors.fill: parent
                active: win.everOpened
                sourceComponent: MpvItem {
                    id: mpvItem

                    objectName: "toolVideoItem"
                    player: win.toolVideo.player
                    onShowingChanged: win.toolVideo.setVideoState(mpvItem.showing, mpvItem.paused)
                    // Preserve bridge-driven showing state when a fake mpv has not emitted
                    // vo-configured yet, while still letting real vo-configured transitions clear it.
                    onPausedChanged: win.toolVideo.setVideoState(
                        mpvItem.showing || win.toolVideo.showing, mpvItem.paused)
                }
            }

            PlayIndicator {
                objectName: "toolPlayIndicator"
                anchors.top: parent.top
                anchors.right: parent.right
                anchors.margins: 8
                paused: win.toolVideo.showsPlay
                visible: win.toolVideo.showing
            }

            Rectangle {
                objectName: "toolVideoLoadingBacking"
                anchors.centerIn: parent
                width: loading.width + 16
                height: loading.height + 16
                radius: 6
                color: Qt.alpha(win.palette.window, 0.85)
                visible: loading.running

                LoadingArc {
                    id: loading

                    objectName: "toolVideoLoading"
                    anchors.centerIn: parent
                    running: win.toolVideo.videoLoading
                    Accessible.name: qsTr("Loading video")
                }
            }

            Control {
                id: errorBanner

                property alias text: errorLabel.text

                objectName: "toolVideoError"
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                anchors.margins: 8
                visible: win.toolVideo.errorText !== ""
                leftPadding: 10
                rightPadding: 10
                topPadding: 8
                bottomPadding: 8

                background: Rectangle {
                    radius: 4
                    color: Qt.alpha(win.palette.window, 0.92)
                    border.color: win.darkPalette ? "#ff7b72" : "#c62828"
                    border.width: 1
                }

                contentItem: Label {
                    id: errorLabel

                    objectName: "toolVideoErrorText"
                    text: win.toolVideo.errorText
                    textFormat: Text.PlainText
                    color: win.darkPalette ? "#ff7b72" : "#c62828"
                    wrapMode: Text.Wrap
                }
            }
        }

        Control {
            id: transportBar

            objectName: "toolTransportBar"
            leftPadding: 8
            rightPadding: 8
            topPadding: 6
            bottomPadding: 6
            Layout.fillWidth: true

            background: Rectangle {
                color: win.palette.window
            }

            contentItem: Flow {
                spacing: 6

                RowLayout {
                    spacing: 2

                    ToolButton {
                        id: playButton

                        objectName: "toolPlayButton"
                        enabled: win.toolVideo.hasFile
                        text: win.toolVideo.showsPlay ? qsTr("Play") : qsTr("Pause")
                        focusPolicy: Qt.NoFocus
                        Accessible.name: qsTr("Play/Pause")
                        onClicked: win.toolVideo.togglePlayPause()

                        contentItem: RowLayout {
                            spacing: playButton.spacing

                            PlayGlyph {
                                bars: !win.toolVideo.showsPlay
                                colour: playButton.palette.buttonText
                                size: wordFont.ascent
                            }

                            Label {
                                id: playWord

                                objectName: "toolPlayWord"
                                text: playButton.text
                                textFormat: Text.PlainText
                                font: playButton.font
                                color: playButton.palette.buttonText
                                Layout.preferredWidth: Math.ceil(Math.max(playRoom.advanceWidth,
                                                                          pauseRoom.advanceWidth))
                            }
                        }
                    }

                    Label {
                        id: clockLabel

                        readonly property string dashes: "‒:‒‒:‒‒.‒‒‒"
                        readonly property bool saysTime: win.videoClock !== ""

                        objectName: "toolClockLabel"
                        text: saysTime ? win.videoClock : dashes
                        opacity: saysTime ? 1 : 0.7
                        textFormat: Text.PlainText
                        font.features: {
                            "tnum": 1
                        }
                        Accessible.name: saysTime ? win.videoClock : qsTr("No video")
                        Layout.preferredWidth: Math.ceil(Math.max(clockRoom.advanceWidth,
                                                                  dashesRoom.advanceWidth))
                    }
                }

                RowLayout {
                    spacing: 2

                    ToolButton {
                        objectName: "toolBack5Button"
                        enabled: win.toolVideo.hasFile
                        text: qsTr("−5 s")
                        focusPolicy: Qt.NoFocus
                        Accessible.name: qsTr("Back 5 s")
                        onClicked: win.toolVideo.seekBy(-5)
                    }

                    ToolButton {
                        objectName: "toolPreviousFrameButton"
                        enabled: win.toolVideo.hasFile
                        text: qsTr("‹ Frame")
                        focusPolicy: Qt.NoFocus
                        Accessible.name: qsTr("Previous Frame")
                        onClicked: win.toolVideo.stepFrame(-1)
                    }

                    ToolButton {
                        objectName: "toolNextFrameButton"
                        enabled: win.toolVideo.hasFile
                        text: qsTr("Frame ›")
                        focusPolicy: Qt.NoFocus
                        Accessible.name: qsTr("Next Frame")
                        onClicked: win.toolVideo.stepFrame(1)
                    }

                    ToolButton {
                        objectName: "toolForward5Button"
                        enabled: win.toolVideo.hasFile
                        text: qsTr("+5 s")
                        focusPolicy: Qt.NoFocus
                        Accessible.name: qsTr("Forward 5 s")
                        onClicked: win.toolVideo.seekBy(5)
                    }
                }

                RowLayout {
                    visible: win.toolVideo.audioChoices.length > 1
                    spacing: 6

                    Label {
                        id: audioLabel

                        text: qsTr("Audio:")
                        textFormat: Text.PlainText
                    }

                    ComboBox {
                        id: audioCombo

                        objectName: "toolAudioCombo"
                        enabled: win.toolVideo.hasFile && win.toolVideo.audioChoices.length > 1
                        focusPolicy: Qt.NoFocus
                        model: win.toolVideo.audioChoices
                        textRole: "label"
                        valueRole: "aid"
                        implicitContentWidthPolicy: ComboBox.WidestText
                        Layout.maximumWidth: Math.max(
                            120,
                            transportBar.availableWidth - audioLabel.implicitWidth - 12)
                        Accessible.name: qsTr("Audio track")
                        Component.onCompleted: win.syncAudioIndex()
                        onModelChanged: win.syncAudioIndex()
                        onActivated: index => {
                            const choices = win.toolVideo.audioChoices;
                            if (index >= 0 && index < choices.length) {
                                win.toolVideo.selectAudioTrack(Number(choices[index].aid));
                            }
                        }
                    }
                }
            }
        }
    }
}
