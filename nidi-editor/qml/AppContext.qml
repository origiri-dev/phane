pragma Singleton
import QtQuick

// "A context property reachable from anywhere" so separate PaneView tabs
// (Viewport, Properties, ...) can refer to the same live ViewportRenderItem
// without a pane-tree-wide property-threading scheme -- same pattern as
// origami's own PaneContext.qml. main.qml assigns viewportItem once its own
// Viewport pane's ViewportRenderItem exists.
QtObject {
    property var viewportItem: null
}
