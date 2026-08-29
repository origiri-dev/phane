#pragma once
#include <QtCore/QStringList>
#include <QtQuick/QQuickItem>
#include <QtQuick/qsgrendernode.h>

// Injects draw commands directly into Qt's own in-flight
// VkCommandBuffer/VkRenderPass for this frame. Does not manage any shared
// VkImage or do a CPU-side device.poll(Wait) of its own.
class ViewportRenderNode : public QSGRenderNode
{
public:
    void setSize(const QSizeF &size) { m_size = size; }
    void setScissorRect(const QRect &rect) { m_scissorRect = rect; }
    void setItemPtr(quint64 itemPtr) { m_itemPtr = itemPtr; }

    QRectF rect() const override;
    QSGRenderNode::StateFlags changedStates() const override;
    QSGRenderNode::RenderingFlags flags() const override;
    void render(const RenderState *state) override;

private:
    QSizeF m_size;
    QRect m_scissorRect;
    quint64 m_itemPtr = 0;
};

class ViewportRenderItem : public QQuickItem
{
    Q_OBJECT
    // The mesh node's own Transform, exposed for a QML properties panel
    // (Origami.NumberInput fields) -- see PropertiesPanel.qml. 2D-only
    // subset for now (X/Y translation, single Z rotation, uniform scale),
    // matching the design doc's phased 2D -> 2.5D -> 3D extension.
    Q_PROPERTY(qreal nodeX READ nodeX WRITE setNodeX NOTIFY nodeTransformChanged)
    Q_PROPERTY(qreal nodeY READ nodeY WRITE setNodeY NOTIFY nodeTransformChanged)
    Q_PROPERTY(qreal nodeRotationDegrees READ nodeRotationDegrees WRITE setNodeRotationDegrees NOTIFY nodeTransformChanged)
    Q_PROPERTY(qreal nodeScale READ nodeScale WRITE setNodeScale NOTIFY nodeTransformChanged)
    // Node list / selection, for an outliner (OutlinerPanel.qml) alongside
    // the properties panel above. `nodeLabels`/`selectedNodeIndex` both
    // key off creation-order index, not any persistent id.
    Q_PROPERTY(QStringList nodeLabels READ nodeLabels NOTIFY nodesChanged)
    Q_PROPERTY(int selectedNodeIndex READ selectedNodeIndex WRITE selectNode NOTIFY nodesChanged)
    // Editor-wide Edit/Simulate toggle -- see mesh_render.rs's
    // `MeshRenderer::edit_mode` doc for what it changes.
    Q_PROPERTY(bool editMode READ editMode WRITE setEditMode NOTIFY editModeChanged)
public:
    explicit ViewportRenderItem(QQuickItem *parent = nullptr);
    ~ViewportRenderItem() override;

    Q_INVOKABLE quint64 nativeHandle() const { return reinterpret_cast<quint64>(this); }

    qreal nodeX() const;
    void setNodeX(qreal x);
    qreal nodeY() const;
    void setNodeY(qreal y);
    qreal nodeRotationDegrees() const;
    void setNodeRotationDegrees(qreal degrees);
    qreal nodeScale() const;
    void setNodeScale(qreal scale);

    QStringList nodeLabels() const;
    int selectedNodeIndex() const;
    void selectNode(int index);
    Q_INVOKABLE void addNode();

    bool editMode() const;
    void setEditMode(bool on);

signals:
    void nodeTransformChanged();
    void nodesChanged();
    void editModeChanged();

protected:
    QSGNode *updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *) override;
    void geometryChange(const QRectF &newGeometry, const QRectF &oldGeometry) override;

    void mousePressEvent(QMouseEvent *event) override;
    void mouseMoveEvent(QMouseEvent *event) override;
    void mouseReleaseEvent(QMouseEvent *event) override;
    void wheelEvent(QWheelEvent *event) override;
};

// Called once from the app's main(), before QML loads.
extern "C" void registerViewportItemQmlType();

// Called from Rust (from the render thread, inside
// viewportRenderNodeRecord) after scene content changes, to schedule the
// item's window to render another frame. Safe to call from any thread --
// see viewport_render_item.cpp's comment for why this uses
// QQuickWindow::update() rather than QQuickItem::update().
extern "C" void viewportItemRequestUpdate(uint64_t itemPtr);

// Called from Rust before overwriting GPU-visible buffers from the CPU;
// blocks until the GPU has finished this window's prior draw commands.
extern "C" void viewportWaitIdle(uint64_t itemPtr);
