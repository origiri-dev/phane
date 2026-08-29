#include "vulkan_window_bridge.h"

#include <QtGui/QVulkanInstance>
#include <QtQuick/QQuickWindow>
#include <QtQuick/QQuickGraphicsDevice>
#include <QtQuick/QSGRendererInterface>
#include <QtCore/QDebug>

#include <vulkan/vulkan.h>

namespace {

// One per process. This QVulkanInstance only borrows the handle -- the
// actual VkInstance is owned and destroyed by the Rust side (wgpu-hal).
// releaseSharedVulkanInstance() must detach Qt's reference before the Rust
// side drops it.
QVulkanInstance* g_vulkanInstance = nullptr;

} // namespace

extern "C" {

void configureQuickGraphicsApiVulkan()
{
    QQuickWindow::setGraphicsApi(QSGRendererInterface::Vulkan);
}

bool initializeSharedVulkanInstance(uint64_t vkInstanceHandle)
{
    if (g_vulkanInstance != nullptr) {
        qWarning() << "initializeSharedVulkanInstance: already initialized";
        return false;
    }

    if (vkInstanceHandle == 0) {
        qWarning() << "initializeSharedVulkanInstance: null VkInstance handle";
        return false;
    }

    g_vulkanInstance = new QVulkanInstance();
    g_vulkanInstance->setVkInstance(reinterpret_cast<VkInstance>(vkInstanceHandle));

    if (!g_vulkanInstance->create()) {
        qWarning() << "initializeSharedVulkanInstance: QVulkanInstance::create() failed."
                   << "Check that VK_KHR_surface and the platform WSI extension"
                   << "were enabled when the VkInstance was created in Rust.";
        delete g_vulkanInstance;
        g_vulkanInstance = nullptr;
        return false;
    }

    return true;
}

bool applyVulkanToWindow(
    uint64_t windowPtr,
    uint64_t vkPhysicalDevice,
    uint64_t vkDevice,
    uint32_t queueFamilyIndex,
    uint32_t queueIndex)
{
    if (g_vulkanInstance == nullptr) {
        qWarning() << "applyVulkanToWindow: call initializeSharedVulkanInstance() first";
        return false;
    }

    if (windowPtr == 0) {
        qWarning() << "applyVulkanToWindow: null QQuickWindow pointer";
        return false;
    }

    auto* window = reinterpret_cast<QQuickWindow*>(windowPtr);

    window->setVulkanInstance(g_vulkanInstance);

    QQuickGraphicsDevice qqDevice = QQuickGraphicsDevice::fromDeviceObjects(
        reinterpret_cast<VkPhysicalDevice>(vkPhysicalDevice),
        reinterpret_cast<VkDevice>(vkDevice),
        static_cast<int>(queueFamilyIndex),
        static_cast<int>(queueIndex)
    );
    window->setGraphicsDevice(qqDevice);

    // An externally-injected VkDevice makes Qt's own
    // QSGRenderThread::invalidateGraphics()/destroyRhi() path (triggered
    // when the window is temporarily hidden/unexposed) try to destroy an
    // RHI/device it didn't create, which crashes. Keep it persistent so
    // Qt never takes that path.
    window->setPersistentGraphics(true);
    window->setPersistentSceneGraph(true);

    return true;
}

void releaseSharedVulkanInstance()
{
    if (g_vulkanInstance != nullptr) {
        delete g_vulkanInstance;
        g_vulkanInstance = nullptr;
    }
}

} // extern "C"
