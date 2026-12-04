// A play or pause mark: two bars, the mark of Pause, or a triangle pointing right, the mark of
// Play. It says nothing of the video by itself: its holder says which to draw, and so what it
// means, the state in the video's corner and what a click does on the control bar's Play/Pause.
// Drawn from shapes rather than a font's glyphs, as a font can draw the media symbols as colour
// emoji, which take no colour of the palette's and need not match the text beside them. As wide
// either way, so that a change moves nothing beside it.
import QtQuick

Item {
    id: glyph

    // The two bars where true, the triangle where false.
    required property bool bars
    property color colour: "white"
    // Its height, the triangle's; the bars are a little shorter, and both scale with it.
    property real size: 16

    implicitWidth: size * 3 / 4
    implicitHeight: size

    // In whole pixels, so that the two bars draw alike at any size.
    Row {
        objectName: "barsMark"
        anchors.centerIn: parent
        spacing: Math.round(glyph.size / 4)
        visible: glyph.bars

        Rectangle {
            width: Math.round(glyph.size / 4)
            height: Math.round(glyph.size * 14 / 16)
            color: glyph.colour
        }
        Rectangle {
            width: Math.round(glyph.size / 4)
            height: Math.round(glyph.size * 14 / 16)
            color: glyph.colour
        }
    }

    // A square turned on its corner, of which the clip keeps the half that points right; set a
    // little right of the middle, where the eye takes a triangle's middle to be.
    Item {
        objectName: "triangleMark"
        anchors.centerIn: parent
        anchors.horizontalCenterOffset: glyph.size / 16
        width: glyph.size / 2
        height: glyph.size
        clip: true
        visible: !glyph.bars

        Rectangle {
            x: -width / 2
            y: (parent.height - height) / 2
            width: parent.height / Math.SQRT2
            height: width
            rotation: 45
            antialiasing: true
            color: glyph.colour
        }
    }
}
