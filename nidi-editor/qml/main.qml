import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import la.cettila.Origami 1.0 as Origami
import dev.nidi.Viewport.native 1.0
import dev.nidi.App 1.0

QQC2.ApplicationWindow {
    id: window
    visible: true
    width: 1280
    height: 800
    minimumWidth: 720
    minimumHeight: 480
    title: "Nidi Editor"

    header: QQC2.ToolBar {
        RowLayout {
            anchors.fill: parent
            anchors.leftMargin: 16
            anchors.rightMargin: 16

            Origami.Label {
                text: "Nidi Editor"
                font.bold: true
                font.pixelSize: 16
            }

            Item {
                Layout.fillWidth: true
            }

            Origami.ActionButton {
                readonly property var target: AppContext.viewportItem
                text: target && target.editMode ? "Edit Mode: ON" : "Edit Mode: OFF"
                enabled: target !== null
                onClicked: {
                    if (target)
                        target.editMode = !target.editMode;
                }
            }
        }
    }

    Origami.PaneView {
        id: paneView
        anchors.fill: parent
        initialTabs: [
            { title: "Viewport", component: viewportComponent, viewType: "viewport" },
            { title: "Outliner", component: outlinerComponent, viewType: "outliner" },
            { title: "Properties", component: propertiesComponent, viewType: "properties" }
        ]
    }

    Component {
        id: viewportComponent
        ViewportRenderItem {
            Component.onCompleted: AppContext.viewportItem = this
        }
    }

    Component {
        id: outlinerComponent
        OutlinerPanel {}
    }

    Component {
        id: propertiesComponent
        PropertiesPanel {}
    }
}
