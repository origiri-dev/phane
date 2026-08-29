import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import la.cettila.Origami 1.0 as Origami
import dev.nidi.App 1.0

// Lists every mesh node in the scene (see ViewportRenderItem::nodeLabels())
// and lets you pick which one PropertiesPanel.qml edits. See PropertiesPanel
// .qml's own comment for why this goes through the AppContext singleton
// rather than a direct id reference.
ColumnLayout {
    id: root
    readonly property var target: AppContext.viewportItem

    spacing: 8
    Layout.margins: 16

    RowLayout {
        Layout.fillWidth: true

        Origami.Label {
            text: "Outliner"
            font.bold: true
            Layout.fillWidth: true
        }

        Origami.ActionButton {
            text: "+ Add"
            enabled: root.target !== null
            onClicked: {
                if (root.target)
                    root.target.addNode();
            }
        }
    }

    ListView {
        Layout.fillWidth: true
        Layout.fillHeight: true
        clip: true
        model: root.target ? root.target.nodeLabels : []
        delegate: QQC2.ItemDelegate {
            required property string modelData
            required property int index

            width: ListView.view.width
            text: modelData
            highlighted: root.target && root.target.selectedNodeIndex === index
            onClicked: {
                if (root.target)
                    root.target.selectedNodeIndex = index;
            }
        }
    }
}
