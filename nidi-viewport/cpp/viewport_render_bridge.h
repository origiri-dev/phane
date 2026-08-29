#pragma once
#include <cstdint>

// Implemented in Rust (src/render_bridge.rs).
extern "C" {

// Call from ViewportRenderNode::render(), while Qt's own VkCommandBuffer
// for this frame is actively recording a render pass. `cmd`/`renderPass`
// are the raw handles for the frame being recorded (from
// QRhiCommandBuffer::nativeHandles() / QRhiRenderPassDescriptor::nativeHandles()).
// `mvp` points to 16 floats (column-major mat4x4, e.g.
// QMatrix4x4::constData()) mapping the item's local pixel coordinates to
// clip space. `scissorX/Y/Width/Height` are the item's on-screen rect in
// render target (physical) pixel coordinates. `itemPtr` is the owning
// ViewportRenderItem's nativeHandle(), used to schedule the next repaint
// (the mesh animates on its own, so it must keep asking Qt to call it
// again next frame rather than waiting for some QML property to change).
// Returns false if the Rust-side renderer has not been installed yet, or
// if the Vulkan calls failed.
bool viewportRenderNodeRecord(
    uint64_t cmd,
    uint64_t renderPass,
    float viewportWidth,
    float viewportHeight,
    uint32_t sampleCount,
    const float* mvp,
    int32_t scissorX,
    int32_t scissorY,
    uint32_t scissorWidth,
    uint32_t scissorHeight,
    uint64_t itemPtr
);

// Call from ViewportRenderItem's destructor.
void viewportItemUnregister(uint64_t itemPtr);

// Called from ViewportRenderItem's mouse event overrides (GUI thread).
// `x`/`y` are in the item's local pixel coordinates -- the same space
// vertices are authored in for viewportRenderNodeRecord's mvp, so the
// Rust side can invert its own screen->mesh mapping without needing to
// know about Qt's coordinate systems at all.
void viewportMousePress(uint64_t itemPtr, float x, float y);
// Right-click: only does anything in edit mode (see viewportSetEditMode),
// where it toggles a permanent pin on the nearest particle.
void viewportMouseRightPress(uint64_t itemPtr, float x, float y);
void viewportMouseMove(uint64_t itemPtr, float x, float y);
void viewportMouseRelease(uint64_t itemPtr);

// Called from ViewportRenderItem::wheelEvent (GUI thread). `angleDeltaY`
// is QWheelEvent::angleDelta().y().
void viewportWheel(uint64_t itemPtr, float angleDeltaY);

// Get/set the *selected* node's Transform (see ViewportRenderItem's
// nodeX/nodeY/nodeRotationDegrees/nodeScale Q_PROPERTYs).
void viewportGetNodeTransform(
    uint64_t itemPtr,
    float *x,
    float *y,
    float *rotationDegrees,
    float *scale
);
void viewportSetNodeTransform(
    uint64_t itemPtr,
    float x,
    float y,
    float rotationDegrees,
    float scale
);

// Node list / selection, for an outliner + the properties panel above.
// `index` is a position into creation order, not any kind of stable
// NodeId -- see ViewportRenderItem::nodeLabels().
uint32_t viewportNodeCount(uint64_t itemPtr);
int32_t viewportSelectedNodeIndex(uint64_t itemPtr); // -1 if none selected
void viewportSelectNode(uint64_t itemPtr, uint32_t index);
void viewportAddNode(uint64_t itemPtr);

// Editor-wide Edit/Simulate mode toggle (see ViewportRenderItem::editMode).
bool viewportGetEditMode(uint64_t itemPtr);
void viewportSetEditMode(uint64_t itemPtr, bool on);

}
