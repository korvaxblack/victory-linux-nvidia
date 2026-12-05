// mremap probe: can a mapping of card memory (device-local + host-visible, the resizable BAR) be moved
// to a low address the title may be given, and does the card still see bytes written through it?
// Standalone Vulkan program; touches nothing of the game. Build: gcc -O2 probe.c -lvulkan -o probe
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>
#include <sys/mman.h>
#include <vulkan/vulkan.h>

#define CHECK(x) do { VkResult r_ = (x); if (r_ != VK_SUCCESS) { printf("FAIL %s = %d\n", #x, r_); exit(1); } } while (0)
static size_t SIZE = 64u << 20;
#define TARGET ((void *)0x5000000000ull) /* 320 GiB: inside 4 GiB..2^40, the title's usual range */

static VkDevice dev; static VkPhysicalDevice pd; static VkQueue q; static uint32_t qf;
static VkPhysicalDeviceMemoryProperties mp;

static uint32_t find_type(uint32_t bits, VkMemoryPropertyFlags want, VkMemoryPropertyFlags avoid) {
    for (uint32_t i = 0; i < mp.memoryTypeCount; i++)
        if ((bits & (1u << i)) && (mp.memoryTypes[i].propertyFlags & want) == want &&
            !(mp.memoryTypes[i].propertyFlags & avoid))
            return i;
    return UINT32_MAX;
}

static void buffer(VkMemoryPropertyFlags want, VkMemoryPropertyFlags avoid, VkBuffer *b, VkDeviceMemory *m, uint32_t *type) {
    VkBufferCreateInfo bi = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, 0, 0, SIZE,
        VK_BUFFER_USAGE_TRANSFER_SRC_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT, VK_SHARING_MODE_EXCLUSIVE};
    CHECK(vkCreateBuffer(dev, &bi, 0, b));
    VkMemoryRequirements r; vkGetBufferMemoryRequirements(dev, *b, &r);
    *type = find_type(r.memoryTypeBits, want, avoid);
    if (*type == UINT32_MAX) { printf("FAIL no memory type with flags 0x%x\n", want); exit(1); }
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, r.size, *type};
    CHECK(vkAllocateMemory(dev, &ai, 0, m));
    CHECK(vkBindBufferMemory(dev, *b, *m, 0));
}

// One submission: copy src -> dst, or fill dst with `fill` when src is null.
static void run(VkBuffer src, VkBuffer dst, uint32_t fill) {
    VkCommandPoolCreateInfo pi = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, 0, 0, qf};
    VkCommandPool pool; CHECK(vkCreateCommandPool(dev, &pi, 0, &pool));
    VkCommandBufferAllocateInfo ci = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, 0, pool, VK_COMMAND_BUFFER_LEVEL_PRIMARY, 1};
    VkCommandBuffer cb; CHECK(vkAllocateCommandBuffers(dev, &ci, &cb));
    VkCommandBufferBeginInfo bi = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, 0, VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT};
    CHECK(vkBeginCommandBuffer(cb, &bi));
    VkMemoryBarrier hb = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, 0, VK_ACCESS_HOST_WRITE_BIT, VK_ACCESS_TRANSFER_READ_BIT | VK_ACCESS_TRANSFER_WRITE_BIT};
    vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_HOST_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 1, &hb, 0, 0, 0, 0);
    if (src) { VkBufferCopy c = {0, 0, (VkDeviceSize)SIZE}; vkCmdCopyBuffer(cb, src, dst, 1, &c); }
    else vkCmdFillBuffer(cb, dst, 0, SIZE, fill);
    VkMemoryBarrier tb = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, 0, VK_ACCESS_TRANSFER_WRITE_BIT, VK_ACCESS_HOST_READ_BIT};
    vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &tb, 0, 0, 0, 0);
    CHECK(vkEndCommandBuffer(cb));
    VkFenceCreateInfo fi = {VK_STRUCTURE_TYPE_FENCE_CREATE_INFO}; VkFence f; CHECK(vkCreateFence(dev, &fi, 0, &f));
    VkSubmitInfo si = {VK_STRUCTURE_TYPE_SUBMIT_INFO, 0, 0, 0, 0, 1, &cb};
    CHECK(vkQueueSubmit(q, 1, &si, f));
    CHECK(vkWaitForFences(dev, 1, &f, VK_TRUE, 5000000000ull));
    vkDestroyFence(dev, f, 0); vkDestroyCommandPool(dev, pool, 0);
}

// step: card memory read by the processor is uncached and slow, so it is sampled (every step-th word)
static int same_step(const uint32_t *p, uint32_t (*want)(size_t), size_t step) {
    for (size_t i = 0; i < SIZE / 4; i += step) if (p[i] != want(i)) { printf("  first difference at word %zu: 0x%08x != 0x%08x\n", i, p[i], want(i)); return 0; }
    return 1;
}
static int same(const uint32_t *p, uint32_t (*want)(size_t)) { return same_step(p, want, 1); }
static uint32_t pat_a(size_t i) { return (uint32_t)(i * 2654435761u) ^ 0xA5A5A5A5u; }
static uint32_t pat_fill(size_t i) { (void)i; return 0x5EEDC0DEu; }
static uint32_t pat_b(size_t i) { return (uint32_t)(i * 40503u) + 7u; }

int main(int argc, char **argv) {
    setvbuf(stdout, 0, _IONBF, 0);
    if (argc > 1) SIZE = (size_t)strtoull(argv[1], 0, 0) << 20;
    int occupy = argc > 2;
    printf("size %zu MiB, target %s\n", SIZE >> 20, occupy ? "already mapped (anonymous, as the title's allocation)" : "free");
    VkApplicationInfo app = {VK_STRUCTURE_TYPE_APPLICATION_INFO, 0, "mremap-probe", 1, 0, 0, VK_API_VERSION_1_1};
    VkInstanceCreateInfo ii = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, 0, 0, &app};
    VkInstance inst; CHECK(vkCreateInstance(&ii, 0, &inst));
    uint32_t n = 8; VkPhysicalDevice pds[8]; CHECK(vkEnumeratePhysicalDevices(inst, &n, pds));
    pd = VK_NULL_HANDLE;
    for (uint32_t i = 0; i < n; i++) { VkPhysicalDeviceProperties p; vkGetPhysicalDeviceProperties(pds[i], &p);
        if (p.deviceType == VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU) { pd = pds[i]; printf("device: %s, driver 0x%x\n", p.deviceName, p.driverVersion); break; } }
    if (!pd) { printf("FAIL no discrete GPU\n"); return 1; }
    vkGetPhysicalDeviceMemoryProperties(pd, &mp);
    uint32_t ne = 0; vkEnumerateDeviceExtensionProperties(pd, 0, &ne, 0);
    VkExtensionProperties *ex = calloc(ne, sizeof *ex); vkEnumerateDeviceExtensionProperties(pd, 0, &ne, ex);
    int placed = 0; for (uint32_t i = 0; i < ne; i++) if (!strcmp(ex[i].extensionName, "VK_EXT_map_memory_placed")) placed = 1;
    printf("VK_EXT_map_memory_placed offered: %s\n", placed ? "yes" : "no");
    uint32_t nq = 16; VkQueueFamilyProperties qp[16]; vkGetPhysicalDeviceQueueFamilyProperties(pd, &nq, qp);
    for (qf = 0; qf < nq && !(qp[qf].queueFlags & VK_QUEUE_TRANSFER_BIT || qp[qf].queueFlags & VK_QUEUE_GRAPHICS_BIT); qf++) {}
    float pri = 1; VkDeviceQueueCreateInfo qi = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, 0, 0, qf, 1, &pri};
    VkDeviceCreateInfo di = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, 0, 0, 1, &qi};
    CHECK(vkCreateDevice(pd, &di, 0, &dev)); vkGetDeviceQueue(dev, qf, 0, &q);

    VkBuffer bar, rb; VkDeviceMemory barm, rbm; uint32_t bt, rt;
    buffer(VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT | VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, 0, &bar, &barm, &bt);
    buffer(VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_CACHED_BIT, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, &rb, &rbm, &rt);
    printf("card buffer: memory type %u (flags 0x%x, heap %u); read-back: type %u\n", bt, mp.memoryTypes[bt].propertyFlags, mp.memoryTypes[bt].heapIndex, rt);
    void *orig, *rbp; CHECK(vkMapMemory(dev, barm, 0, SIZE, 0, &orig)); CHECK(vkMapMemory(dev, rbm, 0, SIZE, 0, &rbp));
    printf("driver mapped the card buffer at %p\n", orig);

    // Baseline through the driver's own mapping.
    uint32_t *o = orig; for (size_t i = 0; i < SIZE / 4; i++) o[i] = pat_b(i);
    run(bar, rb, 0); printf("0. baseline, card reads what the processor wrote through the driver's mapping: %s\n", same(rbp, pat_b) ? "PASS" : "FAIL");

    // 1. Move it.
    if (occupy) { void *a = mmap(TARGET, SIZE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE, -1, 0); if (a != TARGET) { perror("occupy"); return 3; } memset(a, 0x11, SIZE); }
    void *moved = mremap(orig, SIZE, SIZE, MREMAP_MAYMOVE | MREMAP_FIXED, TARGET);
    if (moved == MAP_FAILED) { perror("1. mremap to the low address"); printf("RESULT: the kernel refuses to move this mapping\n"); return 2; }
    printf("1. mremap moved it to %p: PASS\n", moved);
    printf("   old address still mapped: %s\n", msync(orig, 4096, MS_ASYNC) == 0 ? "yes (unexpected)" : "no (a hole, as expected)");

    // 2. Processor writes through the moved mapping, card reads.
    uint32_t *m = moved; for (size_t i = 0; i < SIZE / 4; i++) m[i] = pat_a(i);
    run(bar, rb, 0); int t2 = same(rbp, pat_a);
    printf("2. card reads what the processor wrote through the moved mapping: %s\n", t2 ? "PASS" : "FAIL");
    // 3. Card writes, processor reads through the moved mapping.
    run(0, bar, 0x5EEDC0DEu); int t3 = same_step(moved, pat_fill, 1021);
    printf("3. processor reads what the card wrote, through the moved mapping: %s\n", t3 ? "PASS" : "FAIL");

    // 4. Move it back, so the driver unmaps its own address.
    void *back = mremap(moved, SIZE, SIZE, MREMAP_MAYMOVE | MREMAP_FIXED, orig);
    printf("4. moved back to the driver's address: %s\n", back == orig ? "PASS" : "FAIL");
    int t4 = 0; if (back == orig) { for (size_t i = 0; i < SIZE / 4; i++) o[i] = pat_b(i); run(bar, rb, 0); t4 = same(rbp, pat_b);
        printf("   card still reads through it afterwards: %s\n", t4 ? "PASS" : "FAIL"); }
    vkUnmapMemory(dev, barm); vkUnmapMemory(dev, rbm);
    vkFreeMemory(dev, barm, 0); vkFreeMemory(dev, rbm, 0); vkDestroyBuffer(dev, bar, 0); vkDestroyBuffer(dev, rb, 0);
    vkDestroyDevice(dev, 0); vkDestroyInstance(inst, 0);
    printf("RESULT: %s\n", t2 && t3 && t4 ? "moving the card mapping works on this driver" : "moving the card mapping does NOT work");
    return !(t2 && t3 && t4);
}
