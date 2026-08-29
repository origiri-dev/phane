import QtQuick
import QtQuick.Layouts
import la.cettila.Origami 1.0 as Origami
import dev.nidi.App 1.0

// The mesh node's Transform, editable live -- see
// ViewportRenderItem::nodeX()/etc. (nidi-viewport/cpp/viewport_render_item.h)
// and the design doc's ギズモの役割分担 table ("Transform数値のパネル表示・
// 同期はQML側"). Reads/writes AppContext.viewportItem rather than taking a
// direct reference, since PaneView pane Components can't see each other's
// QML ids across files.
ColumnLayout {
    id: root
    readonly property var target: AppContext.viewportItem

    spacing: 12
    Layout.margins: 16

    Origami.Label {
        text: "Transform"
        font.bold: true
    }

    GridLayout {
        columns: 2
        columnSpacing: 8
        rowSpacing: 8
        enabled: root.target !== null

        Origami.Label { text: "X" }
        Origami.NumberInput {
            from: -5; to: 5; stepSize: 0.05; decimals: 2
            value: root.target ? root.target.nodeX : 0
            onValueChangeRequested: value => {
                if (root.target)
                    root.target.nodeX = value;
            }
        }

        Origami.Label { text: "Y" }
        Origami.NumberInput {
            from: -5; to: 5; stepSize: 0.05; decimals: 2
            value: root.target ? root.target.nodeY : 0
            onValueChangeRequested: value => {
                if (root.target)
                    root.target.nodeY = value;
            }
        }

        Origami.Label { text: "Rotation" }
        Origami.NumberInput {
            from: -360; to: 360; stepSize: 1; decimals: 1
            value: root.target ? root.target.nodeRotationDegrees : 0
            onValueChangeRequested: value => {
                if (root.target)
                    root.target.nodeRotationDegrees = value;
            }
        }

        Origami.Label { text: "Scale" }
        Origami.NumberInput {
            from: 0.1; to: 3; stepSize: 0.05; decimals: 2
            value: root.target ? root.target.nodeScale : 1
            onValueChangeRequested: value => {
                if (root.target)
                    root.target.nodeScale = value;
            }
        }
    }

    Item {
        Layout.fillHeight: true
    }
}
