// K4's D3D11 user-mode driver (k4wddm.inf names it), for testing W5b's
// device calls in QEMU: just enough of a WDDM 2.0 user-mode driver to make
// a device the way a real one starts. CreateDevice makes a paging queue
// and reads its fence through the read-only mapping it gets, makes a
// monitored fence and a semaphore, makes a context with private data (K4
// gives it a context allocation), passes an escape on the device, then
// makes allocations: a resource of two (a buffer in the aperture, one in
// video memory) and one on its own, each mapped in the GPU address space,
// made resident and written and read back through Lock2. DestroyDevice
// undoes it all. Every step is printed (kmt2 is the runtime).
#include <windows.h>
#include <stdio.h>
#include <d3dkmthk.h>
#include <d3d10umddi.h>

#define K4_INTERFACE ((D3D11_DDI_MAJOR_VERSION << 16) | 32)
#define K4_BUILD 1

// K4's private data for an allocation (k4wddm.c's K4ALLOCDATA).
typedef struct { ULONG Type, Width, Height, Pitch; } K4ALLOCDATA;
#define K4_BUFFER 0x100   // in the aperture
#define K4_VRAM 0x101     // in video memory

typedef struct Device {
    const D3DDDI_DEVICECALLBACKS *cb;
    HANDLE rt;
    D3DKMT_HANDLE queue;
    D3DKMT_HANDLE fence, semaphore;
    HANDLE context;
    D3DKMT_HANDLE alone;  // the allocation on its own
    int resource;         // its address is the runtime's resource handle
    UINT64 range;         // a reserved GPU range
} Device;

static HRESULT APIENTRY GetSupportedVersions(D3D10DDI_HADAPTER a, UINT32 *n, UINT64 *v) {
    if (v) {
        if (*n < 1) return E_INVALIDARG;
        v[0] = ((UINT64)K4_INTERFACE << 32) | ((UINT64)K4_BUILD << 16);
    }
    *n = 1;
    return S_OK;
}

static SIZE_T APIENTRY CalcPrivateDeviceSize(D3D10DDI_HADAPTER a, const D3D10DDIARG_CALCPRIVATEDEVICESIZE *c) {
    return sizeof(Device);
}

static void APIENTRY DestroyDevice(D3D10DDI_HDEVICE h) {
    Device *d = (Device *)h.pDrvPrivate;
    HRESULT hr;
    if (d->range) {
        D3DDDICB_FREEGPUVIRTUALADDRESS f = {d->range, 1 << 20};
        hr = d->cb->pfnFreeGpuVirtualAddressCb(d->rt, &f);
        printf("k4umd11: FreeGpuVirtualAddress -> %#lx\n", hr);
    }
    if (d->alone) {
        D3DDDICB_DEALLOCATE2 da = {0};
        da.NumAllocations = 1;
        da.HandleList = &d->alone;
        hr = d->cb->pfnDeallocate2Cb(d->rt, &da);
        printf("k4umd11: Deallocate2 (the allocation on its own) -> %#lx\n", hr);
    }
    if (d->resource) {
        D3DDDICB_DEALLOCATE2 da = {0};
        da.hResource = &d->resource;
        hr = d->cb->pfnDeallocate2Cb(d->rt, &da);
        printf("k4umd11: Deallocate2 (the resource) -> %#lx\n", hr);
    }
    if (d->context) {
        D3DDDICB_DESTROYCONTEXT dc = {d->context};
        hr = d->cb->pfnDestroyContextCb(d->rt, &dc);
        printf("k4umd11: DestroyContext -> %#lx\n", hr);
    }
    if (d->fence) {
        D3DDDICB_DESTROYSYNCHRONIZATIONOBJECT ds = {d->fence};
        hr = d->cb->pfnDestroySynchronizationObjectCb(d->rt, &ds);
        printf("k4umd11: DestroySynchronizationObject (monitored fence) -> %#lx\n", hr);
    }
    if (d->semaphore) {
        D3DDDICB_DESTROYSYNCHRONIZATIONOBJECT ds = {d->semaphore};
        hr = d->cb->pfnDestroySynchronizationObjectCb(d->rt, &ds);
        printf("k4umd11: DestroySynchronizationObject (semaphore) -> %#lx\n", hr);
    }
    if (d->queue) {
        D3DDDI_DESTROYPAGINGQUEUE dq = {d->queue};
        hr = d->cb->pfnDestroyPagingQueueCb(d->rt, &dq);
        printf("k4umd11: DestroyPagingQueue -> %#lx\n", hr);
    }
}

// Map one allocation in the GPU address space (inside `base`'s range if
// given), and write and read it back through Lock2.
static HRESULT use(Device *d, const char *what, D3DKMT_HANDLE h, UINT64 pages, UINT64 base, UINT32 pattern) {
    D3DDDI_MAPGPUVIRTUALADDRESS m = {0};
    D3DDDICB_LOCK2 l = {0};
    D3DDDICB_UNLOCK2 u = {0};
    HRESULT hr;
    m.hPagingQueue = d->queue;
    m.BaseAddress = base;
    m.hAllocation = h;
    m.SizeInPages = pages;
    m.Protection.Write = 1;
    hr = d->cb->pfnMapGpuVirtualAddressCb(d->rt, &m);
    printf("k4umd11: MapGpuVirtualAddress (%s) -> %#lx, at %s\n", what, hr,
           !m.VirtualAddress ? "nothing" : base ? (m.VirtualAddress == base ? "the reserved range" : "somewhere else") : "an address of its own");
    if (FAILED(hr)) return hr;
    l.hAllocation = h;
    hr = d->cb->pfnLock2Cb(d->rt, &l);
    if (FAILED(hr) || !l.pData) {
        printf("k4umd11: Lock2 (%s) -> %#lx\n", what, hr);
        return FAILED(hr) ? hr : E_FAIL;
    }
    {
        volatile UINT32 *p = (volatile UINT32 *)l.pData;
        UINT32 before = p[0], last;
        p[0] = pattern;
        p[pages * 1024 - 1] = ~pattern;
        last = p[pages * 1024 - 1];
        printf("k4umd11: Lock2 (%s) -> %#lx: first word was %#x, wrote %#x and read back %#x, last word %s\n",
               what, hr, before, pattern, p[0], last == ~pattern ? "too" : "wrong");
    }
    u.hAllocation = h;
    hr = d->cb->pfnUnlock2Cb(d->rt, &u);
    printf("k4umd11: Unlock2 (%s) -> %#lx\n", what, hr);
    return hr;
}

static HRESULT allocations(Device *d) {
    K4ALLOCDATA data[3] = {{K4_BUFFER, 8192, 1, 8192}, {K4_VRAM, 65536, 1, 65536}, {K4_BUFFER, 4096, 1, 4096}};
    D3DDDI_ALLOCATIONINFO2 info[2] = {0}, one = {0};
    D3DDDICB_ALLOCATE a = {0};
    D3DDDI_RESERVEGPUVIRTUALADDRESS r = {0};
    D3DDDI_MAKERESIDENT mr = {0};
    D3DKMT_HANDLE list[3];
    UINT32 res = 0x4B34;
    HRESULT hr;
    int i;

    // A resource of two.
    for (i = 0; i < 2; i++) {
        info[i].pPrivateDriverData = &data[i];
        info[i].PrivateDriverDataSize = sizeof data[i];
    }
    a.pPrivateDriverData = &res;
    a.PrivateDriverDataSize = sizeof res;
    a.hResource = &d->resource;
    a.NumAllocations = 2;
    a.pAllocationInfo2 = info;
    hr = d->cb->pfnAllocateCb(d->rt, &a);
    printf("k4umd11: Allocate (a resource of two) -> %#lx, resource %s, allocations %s and %s\n", hr, a.hKMResource ? "made" : "none",
           info[0].hAllocation ? "made" : "none", info[1].hAllocation ? "made" : "none");
    if (FAILED(hr)) return hr;
    d->resource = 1;

    // One on its own.
    one.pPrivateDriverData = &data[2];
    one.PrivateDriverDataSize = sizeof data[2];
    a.pPrivateDriverData = NULL;
    a.PrivateDriverDataSize = 0;
    a.hResource = NULL;
    a.NumAllocations = 1;
    a.pAllocationInfo2 = &one;
    hr = d->cb->pfnAllocateCb(d->rt, &a);
    printf("k4umd11: Allocate (one on its own) -> %#lx, allocation %s\n", hr, one.hAllocation ? "made" : "none");
    if (FAILED(hr)) return hr;
    d->alone = one.hAllocation;

    list[0] = info[0].hAllocation;
    list[1] = info[1].hAllocation;
    list[2] = one.hAllocation;
    mr.hPagingQueue = d->queue;
    mr.NumAllocations = 3;
    mr.AllocationList = list;
    hr = d->cb->pfnMakeResidentCb(d->rt, &mr);
    printf("k4umd11: MakeResident (3) -> %#lx, paging fence %llu\n", hr, mr.PagingFenceValue);
    if (FAILED(hr)) return hr;

    r.hPagingQueue = d->queue;
    r.Size = 1 << 20;
    r.ReservationType = D3DDDIGPUVIRTUALADDRESS_RESERVE_NO_ACCESS;
    hr = d->cb->pfnReserveGpuVirtualAddressCb(d->rt, &r);
    printf("k4umd11: ReserveGpuVirtualAddress (1 MiB) -> %#lx, %s\n", hr, r.VirtualAddress ? "reserved" : "nothing");
    if (FAILED(hr)) return hr;
    d->range = r.VirtualAddress;

    hr = use(d, "aperture buffer", info[0].hAllocation, 2, 0, 0x4B340001);
    if (SUCCEEDED(hr)) hr = use(d, "video memory buffer", info[1].hAllocation, 16, d->range + 0x10000, 0x4B340002);
    if (SUCCEEDED(hr)) hr = use(d, "buffer on its own", one.hAllocation, 1, 0, 0x4B340003);
    if (FAILED(hr)) return hr;
    {
        D3DDDICB_EVICT ev = {0};
        ev.NumAllocations = 1;
        ev.AllocationList = &list[2];
        hr = d->cb->pfnEvictCb(d->rt, &ev);
        printf("k4umd11: Evict (1) -> %#lx\n", hr);
    }
    {
        // K4 busy for 10 s in an escape: the kernel saves its log while a
        // device is open, and samples a call stuck that long.
        D3DDDICB_ESCAPE e = {0};
        UINT32 esc[2] = {0x4B35, 0};
        e.hDevice = d->rt;
        e.pPrivateDriverData = esc;
        e.PrivateDriverDataSize = sizeof esc;
        printf("k4umd11: an escape K4 takes 10 s over\n");
        hr = d->cb->pfnEscapeCb(d->rt, &e);
        printf("k4umd11: the slow escape -> %#lx, %u s\n", hr, esc[1]);
    }
    return hr;
}

static HRESULT APIENTRY CreateDevice(D3D10DDI_HADAPTER a, D3D10DDIARG_CREATEDEVICE *c) {
    Device *d = (Device *)c->hDrvDevice.pDrvPrivate;
    D3DDDICB_CREATEPAGINGQUEUE q = {0};
    D3DDDICB_CREATECONTEXTVIRTUAL cv = {0};
    D3DDDICB_ESCAPE e = {0};
    UINT32 priv[4] = {0x4B34, 0, 0, 0};
    UINT32 esc[2] = {0x4B34, 0};
    HRESULT hr;

    if (c->Interface != K4_INTERFACE) return E_INVALIDARG;
    d->cb = c->pKTCallbacks;
    d->rt = c->hRTDevice.handle;
    c->pWDDM2_0DeviceFuncs->pfnDestroyDevice = DestroyDevice;

    hr = d->cb->pfnCreatePagingQueueCb(d->rt, &q);
    printf("k4umd11: CreatePagingQueue -> %#lx, queue %s, fence %s\n", hr, q.hPagingQueue ? "made" : "none", q.hSyncObject ? "made" : "none");
    if (FAILED(hr)) return hr;
    d->queue = q.hPagingQueue;
    if (q.FenceValueCPUVirtualAddress) {
        // Readable, and not writable: a write would fault.
        UINT64 v = *(volatile UINT64 *)q.FenceValueCPUVirtualAddress;
        MEMORY_BASIC_INFORMATION m = {0};
        VirtualQuery(q.FenceValueCPUVirtualAddress, &m, sizeof m);
        printf("k4umd11: paging fence value %llu, page protection %#lx\n", v, m.Protect);
    }

    {
        // A monitored fence from 5, read back through its mapping, and a
        // semaphore.
        D3DDDICB_CREATESYNCHRONIZATIONOBJECT2 f = {0};
        D3DDDICB_CREATESYNCHRONIZATIONOBJECT sm = {0};
        f.Info.Type = D3DDDI_MONITORED_FENCE;
        f.Info.MonitoredFence.InitialFenceValue = 5;
        hr = d->cb->pfnCreateSynchronizationObject2Cb(d->rt, &f);
        printf("k4umd11: CreateSynchronizationObject2 (monitored fence) -> %#lx, value %llu\n", hr,
               SUCCEEDED(hr) && f.Info.MonitoredFence.FenceValueCPUVirtualAddress ? *(volatile UINT64 *)f.Info.MonitoredFence.FenceValueCPUVirtualAddress : 0);
        if (FAILED(hr)) return hr;
        d->fence = f.hSyncObject;
        sm.Info.Type = D3DDDI_SEMAPHORE;
        sm.Info.Semaphore.MaxCount = 4;
        sm.Info.Semaphore.InitialCount = 1;
        hr = d->cb->pfnCreateSynchronizationObjectCb(d->rt, &sm);
        printf("k4umd11: CreateSynchronizationObject (semaphore) -> %#lx\n", hr);
        if (FAILED(hr)) return hr;
        d->semaphore = sm.hSyncObject;
    }

    cv.NodeOrdinal = 0;
    cv.EngineAffinity = 1;
    cv.pPrivateDriverData = priv;
    cv.PrivateDriverDataSize = sizeof priv;
    hr = d->cb->pfnCreateContextVirtualCb(d->rt, &cv);
    printf("k4umd11: CreateContextVirtual -> %#lx, context %s\n", hr, cv.hContext ? "made" : "none");
    if (FAILED(hr)) return hr;
    d->context = cv.hContext;

    e.hDevice = d->rt;
    e.pPrivateDriverData = esc;
    e.PrivateDriverDataSize = sizeof esc;
    e.hContext = d->context;
    hr = d->cb->pfnEscapeCb(d->rt, &e);
    printf("k4umd11: Escape on the device and context -> %#lx, answer %#x\n", hr, esc[1]);
    if (FAILED(hr)) return hr;
    return allocations(d);
}

static HRESULT APIENTRY CloseAdapter(D3D10DDI_HADAPTER a) {
    return S_OK;
}

__declspec(dllexport) HRESULT APIENTRY OpenAdapter10_2(D3D10DDIARG_OPENADAPTER *o) {
    static int adapter;
    o->hAdapter.pDrvPrivate = &adapter;
    o->pAdapterFuncs_2->pfnCalcPrivateDeviceSize = CalcPrivateDeviceSize;
    o->pAdapterFuncs_2->pfnCreateDevice = CreateDevice;
    o->pAdapterFuncs_2->pfnCloseAdapter = CloseAdapter;
    o->pAdapterFuncs_2->pfnGetSupportedVersions = GetSupportedVersions;
    return S_OK;
}
