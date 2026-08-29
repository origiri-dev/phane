#pragma once
#include <cstdint>

// Generic bridge for applying an externally-created (Rust/wgpu-hal) Vulkan
// device to a Qt Quick QQuickWindow, so both draw through the same VkDevice.
//
// Call order contract (caller must follow this):
//   configureQuickGraphicsApiVulkan()   (before QGuiApplication construction)
//     -> initializeSharedVulkanInstance()
//     -> (caller creates the QQuickWindow, before its scene graph inits)
//     -> applyVulkanToWindow(window, ...)
//     -> (at app shutdown) releaseSharedVulkanInstance()
// Behavior is undefined if this order isn't followed.

extern "C" {

// Step 0: call before QGuiApplication construction. Pins Qt Quick's RHI
// backend to Vulkan (separate from setVulkanInstance/setGraphicsDevice).
void configureQuickGraphicsApiVulkan();

// Step 1: call after QGuiApplication construction. Wraps an
// already-created VkInstance handle in a QVulkanInstance. Returns true on
// success.
bool initializeSharedVulkanInstance(uint64_t vkInstanceHandle);

// Step 2: applies to an existing QQuickWindow*:
//   - setVulkanInstance()
//   - setGraphicsDevice() (via QQuickGraphicsDevice::fromDeviceObjects)
//   - setPersistentGraphics(true) / setPersistentSceneGraph(true)
// Call before the window's scene graph has initialized (i.e. before it has
// rendered a frame). Returns true on success.
bool applyVulkanToWindow(
    uint64_t windowPtr,
    uint64_t vkPhysicalDevice,
    uint64_t vkDevice,
    uint32_t queueFamilyIndex,
    uint32_t queueIndex
);

// Call at shutdown, right before the Rust side drops its Vulkan objects.
void releaseSharedVulkanInstance();

} // extern "C"
