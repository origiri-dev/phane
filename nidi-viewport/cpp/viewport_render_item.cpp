#include "viewport_render_item.h"
#include "viewport_render_bridge.h"

#include <QtQml/qqml.h>
#include <QtGui/rhi/qrhi.h>
#include <QtGui/rhi/qrhi_platform.h>
#include <QtGui/QMouseEvent>
#include <QtGui/QWheelEvent>
#include <QtCore/QDebug>
#include <QtQuick/QQuickWindow>

#include <algorithm>

#include <vulkan/vulkan.h>

QRectF ViewportRenderNode::rect() const
{
    return QRectF(QPointF(0, 0), m_size);
}

QSGRenderNode::StateFlags ViewportRenderNode::changedStates() const
{
    // vkCmdSetViewport/vkCmdSetScissor are Vulkan dynamic state that stick
    // to the command buffer rather than the pipeline, so Qt's own
    // subsequent draws on the same buffer need to be told to set these
    // again.
    return QSGRenderNode::ViewportState | QSGRenderNode::ScissorState;
}

QSGRenderNode::RenderingFlags ViewportRenderNode::flags() const
{
    return QSGRenderNode::BoundedRectRendering;
}

void ViewportRenderNode::render(const RenderState *state)
{
    QRhiCommandBuffer *cb = commandBuffer();
    QRhiRenderTarget *rt = renderTarget();
    if (!cb || !rt || m_size.isEmpty())
        return;

    auto *cbHandles = static_cast<const QRhiVulkanCommandBufferNativeHandles *>(cb->nativeHandles());
    if (!cbHandles || !cbHandles->commandBuffer)
        return;

    QRhiRenderPassDescriptor *rpDesc = rt->renderPassDescriptor();
    if (!rpDesc)
        return;
    auto *rpHandles = static_cast<const QRhiVulkanRenderPassNativeHandles *>(rpDesc->nativeHandles());
    if (!rpHandles || !rpHandles->renderPass)
        return;

    // matrix() maps this item's own local coordinates (plain pixels, this
    // item's coordinate system) to scene coordinates; projectionMatrix()
    // maps scene to clip space. So vertices authored directly in item-local
    // pixel coordinates need no extra scaling here.
    const QMatrix4x4 mvp = *state->projectionMatrix() * (*matrix());

    viewportRenderNodeRecord(
        reinterpret_cast<uint64_t>(cbHandles->commandBuffer),
        reinterpret_cast<uint64_t>(rpHandles->renderPass),
        float(rt->pixelSize().width()),
        float(rt->pixelSize().height()),
        uint32_t(rt->sampleCount()),
        mvp.constData(),
        m_scissorRect.x(),
        m_scissorRect.y(),
        uint32_t(std::max(0, m_scissorRect.width())),
        uint32_t(std::max(0, m_scissorRect.height())),
        m_itemPtr
    );
}

ViewportRenderItem::ViewportRenderItem(QQuickItem *parent)
    : QQuickItem(parent)
{
    setFlag(ItemHasContents, true);
    setAcceptedMouseButtons(Qt::LeftButton | Qt::RightButton);
}

ViewportRenderItem::~ViewportRenderItem()
{
    viewportItemUnregister(reinterpret_cast<uint64_t>(this));
}

qreal ViewportRenderItem::nodeX() const
{
    float x = 0, y = 0, rot = 0, scale = 1;
    viewportGetNodeTransform(reinterpret_cast<uint64_t>(this), &x, &y, &rot, &scale);
    return x;
}

void ViewportRenderItem::setNodeX(qreal x)
{
    float curX = 0, curY = 0, curRot = 0, curScale = 1;
    viewportGetNodeTransform(reinterpret_cast<uint64_t>(this), &curX, &curY, &curRot, &curScale);
    viewportSetNodeTransform(reinterpret_cast<uint64_t>(this), float(x), curY, curRot, curScale);
    emit nodeTransformChanged();
}

qreal ViewportRenderItem::nodeY() const
{
    float x = 0, y = 0, rot = 0, scale = 1;
    viewportGetNodeTransform(reinterpret_cast<uint64_t>(this), &x, &y, &rot, &scale);
    return y;
}

void ViewportRenderItem::setNodeY(qreal y)
{
    float curX = 0, curY = 0, curRot = 0, curScale = 1;
    viewportGetNodeTransform(reinterpret_cast<uint64_t>(this), &curX, &curY, &curRot, &curScale);
    viewportSetNodeTransform(reinterpret_cast<uint64_t>(this), curX, float(y), curRot, curScale);
    emit nodeTransformChanged();
}

qreal ViewportRenderItem::nodeRotationDegrees() const
{
    float x = 0, y = 0, rot = 0, scale = 1;
    viewportGetNodeTransform(reinterpret_cast<uint64_t>(this), &x, &y, &rot, &scale);
    return rot;
}

void ViewportRenderItem::setNodeRotationDegrees(qreal degrees)
{
    float curX = 0, curY = 0, curRot = 0, curScale = 1;
    viewportGetNodeTransform(reinterpret_cast<uint64_t>(this), &curX, &curY, &curRot, &curScale);
    viewportSetNodeTransform(reinterpret_cast<uint64_t>(this), curX, curY, float(degrees), curScale);
    emit nodeTransformChanged();
}

qreal ViewportRenderItem::nodeScale() const
{
    float x = 0, y = 0, rot = 0, scale = 1;
    viewportGetNodeTransform(reinterpret_cast<uint64_t>(this), &x, &y, &rot, &scale);
    return scale;
}

void ViewportRenderItem::setNodeScale(qreal scale)
{
    float curX = 0, curY = 0, curRot = 0, curScale = 1;
    viewportGetNodeTransform(reinterpret_cast<uint64_t>(this), &curX, &curY, &curRot, &curScale);
    viewportSetNodeTransform(reinterpret_cast<uint64_t>(this), curX, curY, curRot, float(scale));
    emit nodeTransformChanged();
}

QStringList ViewportRenderItem::nodeLabels() const
{
    const uint32_t count = viewportNodeCount(reinterpret_cast<uint64_t>(this));
    QStringList labels;
    labels.reserve(int(count));
    for (uint32_t i = 0; i < count; ++i) {
        labels << QStringLiteral("Mesh %1").arg(i + 1);
    }
    return labels;
}

int ViewportRenderItem::selectedNodeIndex() const
{
    return viewportSelectedNodeIndex(reinterpret_cast<uint64_t>(this));
}

void ViewportRenderItem::selectNode(int index)
{
    if (index < 0)
        return;
    viewportSelectNode(reinterpret_cast<uint64_t>(this), uint32_t(index));
    emit nodesChanged();
    emit nodeTransformChanged();
}

void ViewportRenderItem::addNode()
{
    viewportAddNode(reinterpret_cast<uint64_t>(this));
    emit nodesChanged();
    emit nodeTransformChanged();
}

bool ViewportRenderItem::editMode() const
{
    return viewportGetEditMode(reinterpret_cast<uint64_t>(this));
}

void ViewportRenderItem::setEditMode(bool on)
{
    viewportSetEditMode(reinterpret_cast<uint64_t>(this), on);
    emit editModeChanged();
}

void ViewportRenderItem::geometryChange(const QRectF &newGeometry, const QRectF &oldGeometry)
{
    QQuickItem::geometryChange(newGeometry, oldGeometry);
    if (newGeometry.size() != oldGeometry.size()) {
        update();
    }
}

void ViewportRenderItem::mousePressEvent(QMouseEvent *event)
{
    const QPointF pos = event->position();
    if (event->button() == Qt::RightButton) {
        viewportMouseRightPress(reinterpret_cast<uint64_t>(this), float(pos.x()), float(pos.y()));
        return;
    }
    viewportMousePress(reinterpret_cast<uint64_t>(this), float(pos.x()), float(pos.y()));
    // A press that lands on a particle can select a different node
    // entirely (see render_bridge.rs's on_mouse_press) without this
    // object having any other way to find out -- always refresh rather
    // than trying to track exactly when selection actually changed.
    emit nodesChanged();
    emit nodeTransformChanged();
}

void ViewportRenderItem::mouseMoveEvent(QMouseEvent *event)
{
    const QPointF pos = event->position();
    viewportMouseMove(reinterpret_cast<uint64_t>(this), float(pos.x()), float(pos.y()));
}

void ViewportRenderItem::mouseReleaseEvent(QMouseEvent *event)
{
    Q_UNUSED(event);
    viewportMouseRelease(reinterpret_cast<uint64_t>(this));
}

void ViewportRenderItem::wheelEvent(QWheelEvent *event)
{
    viewportWheel(reinterpret_cast<uint64_t>(this), float(event->angleDelta().y()));
    event->accept();
}

QSGNode *ViewportRenderItem::updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *)
{
    auto *node = static_cast<ViewportRenderNode *>(oldNode);
    if (!node) {
        node = new ViewportRenderNode();
    }
    node->setSize(QSizeF(std::max<qreal>(0, width()), std::max<qreal>(0, height())));
    node->setItemPtr(reinterpret_cast<quint64>(this));

    const QRectF sceneRect = mapRectToScene(boundingRect());
    const qreal dpr = window() ? window()->effectiveDevicePixelRatio() : 1.0;
    const QRect scissorRect(
        qRound(sceneRect.x() * dpr),
        qRound(sceneRect.y() * dpr),
        qRound(sceneRect.width() * dpr),
        qRound(sceneRect.height() * dpr)
    );
    node->setScissorRect(scissorRect);

    node->markDirty(QSGNode::DirtyMaterial);
    return node;
}

void viewportItemRequestUpdate(uint64_t itemPtr)
{
    if (itemPtr == 0)
        return;
    // This is called from viewportRenderNodeRecord(), i.e. from
    // ViewportRenderNode::render() on Qt's render thread --
    // QQuickItem::update() asserts it's only called from the GUI thread
    // or from updatePaintNode(), so it can't be used here (this is
    // exactly the "Updates can only be scheduled from GUI thread or from
    // QQuickItem::updatePaintNode()" warning, and without it nothing
    // requests the next frame, so the mesh only visibly redraws when
    // something else -- e.g. a window resize -- happens to trigger one).
    // QQuickWindow::update() is documented safe to call from any thread,
    // and is the same pattern already used in viewportWaitIdle() below.
    auto *item = reinterpret_cast<ViewportRenderItem *>(itemPtr);
    if (QQuickWindow *window = item->window()) {
        window->update();
    }
}

void viewportWaitIdle(uint64_t itemPtr)
{
    if (itemPtr == 0)
        return;
    auto *item = reinterpret_cast<ViewportRenderItem *>(itemPtr);
    QQuickWindow *window = item->window();
    if (!window)
        return;
    QRhi *rhi = window->rhi();
    if (!rhi)
        return;
    rhi->finish();
}

void registerViewportItemQmlType()
{
    qmlRegisterType<ViewportRenderItem>("dev.nidi.Viewport.native", 1, 0, "ViewportRenderItem");
}
