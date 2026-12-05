// The video's control bar, in three groups: Play/Pause, with a mark and a word for what a click
// does, to how the video will land while an open is under way (the mark in the video's corner keeps
// the state), beside the time mpv last said, or dimmed dashes in its room while mpv has none; the
// seeks, back and forward 5 s and a frame each way; and Pop Out, Pop In while the video is out. It
// has two places, each with a bar of its own: the details panel's row under the video while the
// video is in, and under the video in the video's own window while it is out; one shows at a time,
// and the hidden one's parts are kept from a screen reader. Each button sends what the Video menu's
// item of its name sends, and waits while that item does. The bar wraps between its groups and
// never inside one, as a group split across lines reads as two controls; so its least width, which
// the details panel keeps, is its widest group's. Its buttons are ToolButtons, as Fusion's Button
// has a floor of 80 px that would make the bar wider than the panel at every size of text. None
// takes the keys, so that a click leaves them where they were.
import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import Subcheck

Control {
    id: bar

    required property SessionBridge bridge
    // Whether the video is paused, or shows nothing that could play.
    required property bool paused
    // Whether a click plays, which the button's mark and word say: while the video is paused, but
    // for an open under way that will land playing, which a click lands paused.
    readonly property bool showsPlay: bar.bridge.videoWaits ? bar.paused && !bar.bridge.opensPlaying
                                                            : bar.paused
    // Where the video is, as mpv last said it; empty while it has no place to say.
    required property string clock
    // Whether the video's window is out of the details panel, where Pop In puts it back.
    required property bool out
    // Whether the window's keys reach review: the bar waits while Settings is open, as the Video
    // menu's items do.
    required property bool keysToReview
    // Whether the video's window can go out, and come back in.
    property bool canPopOut
    // The least width that shows each group whole: the widest group, on a line of its own.
    readonly property real leastWidth: Math.ceil(Math.max(playGroup.implicitWidth,
                                                          seekGroup.implicitWidth,
                                                          popGroup.implicitWidth))
                                       + leftPadding + rightPadding
    // The least width that holds the three groups on one line, as the Flow lays them: end to end,
    // its spacing between them.
    readonly property real oneLineWidth: Math.ceil(playGroup.implicitWidth
                                                   + seekGroup.implicitWidth
                                                   + popGroup.implicitWidth + 2 * groups.spacing)
                                         + leftPadding + rightPadding
    // The room between its groups, beside each other on a line and between its lines.
    readonly property real groupSpacing: groups.spacing

    // Pop Out, or Pop In, was clicked: the window takes the video out or puts it back.
    signal popAsked()

    // The bar's height were it `width` wide, its groups wrapped as its Flow wraps them: a group
    // that would pass the line's end starts a line, but for a line's first, and a line is as tall
    // as its tallest group. The window keeps room for the bar at a width it is not laid out at.
    function heightAt(width: real): real {
        const room = width - bar.leftPadding - bar.rightPadding;
        let height = 0;
        let line = 0;
        let x = 0;
        for (const group of [playGroup, seekGroup, popGroup]) {
            if (x > 0 && x + group.implicitWidth > room) {
                height += line + groups.spacing;
                line = 0;
                x = 0;
            }
            x += group.implicitWidth + groups.spacing;
            line = Math.max(line, group.implicitHeight);
        }
        return height + line + bar.topPadding + bar.bottomPadding;
    }

    objectName: "controlBar"
    enabled: keysToReview
    leftPadding: 8
    rightPadding: 8
    topPadding: 6
    bottomPadding: 6

    background: Rectangle {
        color: bar.palette.window
    }

    // The mark as tall as the word's letters reach, so that it grows with the text.
    FontMetrics {
        id: wordFont

        font: playWord.font
    }
    // Room for the wider word, so that a toggle moves neither the button nor the clock, and the
    // bar needs as much room for a line playing as paused.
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
    // Room for any time under ten hours, and for the dashes in its place while there is none, so
    // that the bar moves neither as the time does nor as the first comes. A font's figure dash is
    // as wide as its figures; a font with none borrows another's, which can be wider.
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

    // Each part is kept from a screen reader while hidden: a hidden item is still told, and of the
    // two bars, the row's and the video's pane's, one is always hidden, so that each part would be
    // told twice.
    contentItem: Flow {
        id: groups

        spacing: 6

        RowLayout {
            id: playGroup

            spacing: 2

            ToolButton {
                id: playButton

                objectName: "playButton"
                enabled: bar.bridge.canPlayPause
                text: bar.showsPlay ? qsTr("Play") : qsTr("Pause")
                focusPolicy: Qt.NoFocus
                Accessible.name: qsTr("Play/Pause")
                Accessible.ignored: !visible
                onClicked: bar.bridge.pause()

                // The mark and the word say what a click does, as a player's button does: the
                // triangle and Play while the video is paused, the two bars and Pause while it
                // plays, or while an open under way will land playing. The mark in the video's
                // corner shows the state.
                contentItem: RowLayout {
                    spacing: playButton.spacing

                    PlayGlyph {
                        bars: !bar.showsPlay
                        colour: playButton.palette.buttonText
                        size: wordFont.ascent
                    }
                    Label {
                        id: playWord

                        objectName: "playWord"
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

                // Shaped like a time, for while mpv has none to say: dimmed, as the rows dim their
                // reason line, and heard by a screen reader as words: that the video opens while
                // Show in Video waits, as nothing shows yet, and else that there is none.
                readonly property string dashes: "‒:‒‒:‒‒.‒‒‒"
                readonly property bool saysTime: bar.clock !== ""

                objectName: "clockLabel"
                text: saysTime ? bar.clock : dashes
                opacity: saysTime ? 1 : 0.7
                textFormat: Text.PlainText
                // Figures of one width, where the font has them, so that every time takes the
                // room measured for one: a font whose figures differ in width would draw some
                // times wider than that.
                font.features: {
                    "tnum": 1
                }
                Accessible.name: saysTime ? bar.clock
                                          : bar.bridge.videoWaits ? qsTr("Opening video")
                                                                  : qsTr("No video")
                Accessible.ignored: !visible
                Layout.preferredWidth: Math.ceil(Math.max(clockRoom.advanceWidth,
                                                          dashesRoom.advanceWidth))
            }
        }
        RowLayout {
            id: seekGroup

            spacing: 2

            ToolButton {
                objectName: "back5Button"
                text: qsTr("−5 s")
                focusPolicy: Qt.NoFocus
                Accessible.name: qsTr("Back 5 s")
                Accessible.ignored: !visible
                onClicked: bar.bridge.seek(-5)
            }
            ToolButton {
                objectName: "previousFrameButton"
                text: qsTr("‹ Frame")
                focusPolicy: Qt.NoFocus
                Accessible.name: qsTr("Previous Frame")
                Accessible.ignored: !visible
                onClicked: bar.bridge.previousFrame()
            }
            ToolButton {
                objectName: "nextFrameButton"
                text: qsTr("Frame ›")
                focusPolicy: Qt.NoFocus
                Accessible.name: qsTr("Next Frame")
                Accessible.ignored: !visible
                onClicked: bar.bridge.nextFrame()
            }
            ToolButton {
                objectName: "forward5Button"
                text: qsTr("+5 s")
                focusPolicy: Qt.NoFocus
                Accessible.name: qsTr("Forward 5 s")
                Accessible.ignored: !visible
                onClicked: bar.bridge.seek(5)
            }
        }
        RowLayout {
            id: popGroup

            spacing: 2

            ToolButton {
                objectName: "popButton"
                text: bar.out ? qsTr("Pop In") : qsTr("Pop Out")
                enabled: bar.canPopOut
                focusPolicy: Qt.NoFocus
                Accessible.name: bar.out ? qsTr("Pop In") : qsTr("Pop Out")
                Accessible.ignored: !visible
                onClicked: bar.popAsked()
            }
        }
    }
}
