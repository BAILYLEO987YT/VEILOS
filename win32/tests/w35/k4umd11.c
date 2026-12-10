// K4's D3D11 user-mode driver (k4wddm.inf names it), for testing W5b's
// device calls in QEMU: just enough of a WDDM 2.0 user-mode driver to make
// a device the way a real one starts. CreateDevice makes a paging queue
// and reads its fence through the read-only mapping it gets, makes a
// monitored fence and a semaphore, makes a context with private data (K4
// gives it a context allocation), and passes an escape on the device;
// DestroyDevice undoes it. Every step is printed (kmt2 is the runtime).
#include <windows.h>
#include <stdio.h>
#include <d3dkmthk.h>
#include <d3d10umddi.h>

#define K4_INTERFACE ((D3D11_DDI_MAJOR_VERSION << 16) | 32)
#define K4_BUILD 1

typedef struct Device {
    const D3DDDI_DEVICECALLBACKS *cb;
    HANDLE rt;
    D3DKMT_HANDLE queue;
    D3DKMT_HANDLE fence, semaphore;
    HANDLE context;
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
    return hr;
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
