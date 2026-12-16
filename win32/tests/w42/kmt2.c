// The D3D11 user-mode driver of the first hardware adapter, opened as the
// D3D runtime opens it: LoadLibrary the DLL the adapter names
// (KMTQAITYPE_UMDRIVERNAME), OpenAdapter10_2 with the runtime's adapter
// callbacks (answered here through D3DKMT), then GetSupportedVersions, a
// device on the WDDM 2.0 interface (W5b: a kernel device, then the driver's
// CreateDevice and DestroyDevice), and CloseAdapter. Each callback the
// driver makes is printed.
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
#include <d3dkmthk.h>
#include <d3d10umddi.h>
#include "build/tri_shaders.h"

static D3DKMT_HANDLE g_adapter;
static int g_calls;
// "render" on the command line: the render test (R1) on the device;
// "triangle": a triangle drawn over the cleared target too (R2).
static int g_render, g_triangle;

static void dump(const void *p, UINT size) {
    const unsigned *u = (const unsigned *)p;
    UINT n = size / 4 < 8 ? size / 4 : 8;
    for (UINT i = 0; i < n; i++) printf(" %08x", u[i]);
}

static UINT used(const void *p, UINT size) {
    const unsigned char *b = (const unsigned char *)p;
    while (size && !b[size - 1]) size--;
    return size;
}

static HRESULT APIENTRY QueryAdapterInfoCb(HANDLE rt, const D3DDDICB_QUERYADAPTERINFO *q) {
    D3DKMT_QUERYADAPTERINFO k = {0};
    NTSTATUS st;
    printf("kmt2:   callback QueryAdapterInfo (%u bytes), driver sends:", q->PrivateDriverDataSize);
    dump(q->pPrivateDriverData, q->PrivateDriverDataSize);
    printf("\n");
    g_calls++;
    k.hAdapter = g_adapter;
    k.Type = KMTQAITYPE_UMDRIVERPRIVATE;
    k.pPrivateDriverData = q->pPrivateDriverData;
    k.PrivateDriverDataSize = q->PrivateDriverDataSize;
    st = D3DKMTQueryAdapterInfo(&k);
    printf("kmt2:     -> %#lx, %u bytes back:", st, used(q->pPrivateDriverData, q->PrivateDriverDataSize));
    dump(q->pPrivateDriverData, q->PrivateDriverDataSize);
    printf("\n");
    return st >= 0 ? S_OK : E_FAIL;
}

static HRESULT APIENTRY GetMultisampleMethodListCb(HANDLE rt, D3DDDICB_GETMULTISAMPLEMETHODLIST *l) {
    printf("kmt2:   callback GetMultisampleMethodList: not answered\n");
    g_calls++;
    return E_NOTIMPL;
}

// Type 0 (D3DDDI_QUERYADAPTERTYPE_DRIVERPRIVATE) is the same request as
// pfnQueryAdapterInfoCb; others aren't answered.
static HRESULT APIENTRY QueryAdapterInfoCb2(HANDLE rt, const D3DDDICB_QUERYADAPTERINFO2 *q) {
    D3DDDICB_QUERYADAPTERINFO one;
    if (q->QueryType == 2) {
        // An application-specific driver blob: the runtime keeps these
        // itself (nothing in the kernel); this program has none, so the
        // driver's buffer goes back as it came.
        printf("kmt2:   callback QueryAdapterInfo2 type 2 (%u bytes): no blob for this program; its buffer starts:", q->PrivateDriverDataSize);
        dump(q->pPrivateDriverData, q->PrivateDriverDataSize < 32 ? q->PrivateDriverDataSize : 32);
        printf("\n");
        g_calls++;
        return S_OK;
    }
    if (q->QueryType != 0) {
        printf("kmt2:   callback QueryAdapterInfo2 type %u (%u bytes): not answered; its buffer starts:", q->QueryType, q->PrivateDriverDataSize);
        dump(q->pPrivateDriverData, q->PrivateDriverDataSize < 32 ? q->PrivateDriverDataSize : 32);
        printf("\n");
        g_calls++;
        return E_NOTIMPL;
    }
    printf("kmt2:   (QueryAdapterInfo2, type 0)\n");
    one.pPrivateDriverData = q->pPrivateDriverData;
    one.PrivateDriverDataSize = q->PrivateDriverDataSize;
    return QueryAdapterInfoCb(rt, &one);
}

// ---- A device (W5b): the runtime's kernel device, then the driver's ----
//
// The runtime makes a kernel device (D3DKMTCreateDevice) and gives the
// driver callbacks that reach it. The ones answered here go through
// D3DKMT; every other slot of the three callback tables is a stub that
// prints its name, so what the driver needs next shows up.

#include "cbnames.h"

static D3DKMT_HANDLE g_device;

static HRESULT unanswered(const char *const *names, UINT n, const char *table, UINT i, void *x0, void *x1) {
    g_calls++;
    if (i < n) printf("kmt2:   callback %s (%p, %p): not answered\n", names[i], x0, x1);
    else printf("kmt2:   %s callback #%u (%p, %p): not answered\n", table, i, x0, x1);
    return E_NOTIMPL;
}

#define STUB(t, d, k) static HRESULT APIENTRY t##_##d##_##k(void *x0, void *x1, void *x2, void *x3) { \
    return unanswered(g_##t##_names, sizeof g_##t##_names / sizeof *g_##t##_names, #t, (d) * 10 + (k), x0, x1); }
#define TEN(t, d) STUB(t, d, 0) STUB(t, d, 1) STUB(t, d, 2) STUB(t, d, 3) STUB(t, d, 4) \
    STUB(t, d, 5) STUB(t, d, 6) STUB(t, d, 7) STUB(t, d, 8) STUB(t, d, 9)
#define LIST(t, d) t##_##d##_0, t##_##d##_1, t##_##d##_2, t##_##d##_3, t##_##d##_4, \
    t##_##d##_5, t##_##d##_6, t##_##d##_7, t##_##d##_8, t##_##d##_9,
TEN(kt, 0) TEN(kt, 1) TEN(kt, 2) TEN(kt, 3) TEN(kt, 4) TEN(kt, 5) TEN(kt, 6) TEN(kt, 7)
TEN(core, 0) TEN(core, 1) TEN(core, 2) TEN(core, 3) TEN(core, 4) TEN(core, 5)
TEN(dxgi, 0)
typedef void *Slot;
static const Slot g_kt_stubs[] = { LIST(kt, 0) LIST(kt, 1) LIST(kt, 2) LIST(kt, 3) LIST(kt, 4) LIST(kt, 5) LIST(kt, 6) LIST(kt, 7) };
static const Slot g_core_stubs[] = { LIST(core, 0) LIST(core, 1) LIST(core, 2) LIST(core, 3) LIST(core, 4) LIST(core, 5) };
static const Slot g_dxgi_stubs[] = { LIST(dxgi, 0) };
_Static_assert(sizeof(D3DDDI_DEVICECALLBACKS) <= sizeof g_kt_stubs, "more device callbacks than stubs");
_Static_assert(sizeof(D3DWDDM2_6DDI_CORELAYER_DEVICECALLBACKS) <= sizeof g_core_stubs, "more core-layer callbacks than stubs");
_Static_assert(sizeof(DXGI_DDI_BASE_CALLBACKS) <= sizeof g_dxgi_stubs, "more DXGI callbacks than stubs");

static HRESULT APIENTRY CreateContextVirtualCb(HANDLE rt, D3DDDICB_CREATECONTEXTVIRTUAL *c) {
    D3DKMT_CREATECONTEXTVIRTUAL k = {0};
    NTSTATUS st;
    g_calls++;
    k.hDevice = g_device;
    k.NodeOrdinal = c->NodeOrdinal;
    k.EngineAffinity = c->EngineAffinity;
    k.Flags = c->Flags;
    k.pPrivateDriverData = c->pPrivateDriverData;
    k.PrivateDriverDataSize = c->PrivateDriverDataSize;
    k.ClientHint = D3DKMT_CLIENTHINT_DX11;
    st = D3DKMTCreateContextVirtual(&k);
    printf("kmt2:   callback CreateContextVirtual (node %u, engines %#x, flags %#x, %u bytes private) -> %#lx, context %s\n",
           c->NodeOrdinal, c->EngineAffinity, c->Flags.Value, c->PrivateDriverDataSize, st, k.hContext ? "made" : "none");
    if (st < 0) return E_FAIL;
    c->hContext = (HANDLE)(UINT_PTR)k.hContext;
    return S_OK;
}

static HRESULT APIENTRY DestroyContextCb(HANDLE rt, const D3DDDICB_DESTROYCONTEXT *c) {
    D3DKMT_DESTROYCONTEXT k = {(D3DKMT_HANDLE)(UINT_PTR)c->hContext};
    NTSTATUS st = D3DKMTDestroyContext(&k);
    g_calls++;
    printf("kmt2:   callback DestroyContext -> %#lx\n", st);
    return st >= 0 ? S_OK : E_FAIL;
}

static HRESULT APIENTRY CreatePagingQueueCb(HANDLE rt, D3DDDICB_CREATEPAGINGQUEUE *q) {
    D3DKMT_CREATEPAGINGQUEUE k = {0};
    NTSTATUS st;
    g_calls++;
    k.hDevice = g_device;
    k.Priority = q->Priority;
    k.PhysicalAdapterIndex = q->PhysicalAdapterIndex;
    st = D3DKMTCreatePagingQueue(&k);
    printf("kmt2:   callback CreatePagingQueue (priority %d, adapter %u) -> %#lx, queue %s, fence %s, fence value %s\n",
           q->Priority, q->PhysicalAdapterIndex, st, k.hPagingQueue ? "made" : "none", k.hSyncObject ? "made" : "none",
           k.FenceValueCPUVirtualAddress ? "mapped" : "none");
    if (st < 0) return E_FAIL;
    q->hPagingQueue = k.hPagingQueue;
    q->hSyncObject = k.hSyncObject;
    q->FenceValueCPUVirtualAddress = k.FenceValueCPUVirtualAddress;
    return S_OK;
}

static HRESULT APIENTRY DestroyPagingQueueCb(HANDLE rt, const D3DDDI_DESTROYPAGINGQUEUE *q) {
    D3DDDI_DESTROYPAGINGQUEUE k = {q->hPagingQueue};
    NTSTATUS st = D3DKMTDestroyPagingQueue(&k);
    g_calls++;
    printf("kmt2:   callback DestroyPagingQueue -> %#lx\n", st);
    return st >= 0 ? S_OK : E_FAIL;
}

static const char *sync_kind(UINT t) {
    static const char *const k[] = {"?", "mutex", "semaphore", "fence", "CPU notification", "monitored fence", "periodic monitored fence"};
    return t < 7 ? k[t] : "?";
}

static HRESULT APIENTRY CreateSynchronizationObjectCb(HANDLE rt, D3DDDICB_CREATESYNCHRONIZATIONOBJECT *c) {
    D3DKMT_CREATESYNCHRONIZATIONOBJECT k = {0};
    NTSTATUS st;
    g_calls++;
    k.hDevice = g_device;
    k.Info = c->Info;
    st = D3DKMTCreateSynchronizationObject(&k);
    printf("kmt2:   callback CreateSynchronizationObject (%s) -> %#lx\n", sync_kind(c->Info.Type), st);
    if (st < 0) return E_FAIL;
    c->hSyncObject = k.hSyncObject;
    return S_OK;
}

static HRESULT APIENTRY CreateSynchronizationObject2Cb(HANDLE rt, D3DDDICB_CREATESYNCHRONIZATIONOBJECT2 *c) {
    D3DKMT_CREATESYNCHRONIZATIONOBJECT2 k = {0};
    NTSTATUS st;
    g_calls++;
    k.hDevice = g_device;
    k.Info = c->Info;
    st = D3DKMTCreateSynchronizationObject2(&k);
    if (c->Info.Type == D3DDDI_MONITORED_FENCE)
        printf("kmt2:   callback CreateSynchronizationObject2 (monitored fence from %llu, flags %#x) -> %#lx, CPU address %s, GPU address %s, value %llu\n",
               c->Info.MonitoredFence.InitialFenceValue, c->Info.Flags.Value, st,
               k.Info.MonitoredFence.FenceValueCPUVirtualAddress ? "given" : "none",
               k.Info.MonitoredFence.FenceValueGPUVirtualAddress ? "given" : "none",
               k.Info.MonitoredFence.FenceValueCPUVirtualAddress ? *(volatile UINT64 *)k.Info.MonitoredFence.FenceValueCPUVirtualAddress : 0);
    else
        printf("kmt2:   callback CreateSynchronizationObject2 (%s, flags %#x) -> %#lx\n", sync_kind(c->Info.Type), c->Info.Flags.Value, st);
    if (st < 0) return E_FAIL;
    c->Info = k.Info;
    c->hSyncObject = k.hSyncObject;
    return S_OK;
}

static HRESULT APIENTRY DestroySynchronizationObjectCb(HANDLE rt, const D3DDDICB_DESTROYSYNCHRONIZATIONOBJECT *c) {
    D3DKMT_DESTROYSYNCHRONIZATIONOBJECT k = {c->hSyncObject};
    NTSTATUS st = D3DKMTDestroySynchronizationObject(&k);
    g_calls++;
    printf("kmt2:   callback DestroySynchronizationObject -> %#lx\n", st);
    return st >= 0 ? S_OK : E_FAIL;
}

// The runtime's resources (the driver names them by the runtime's handle)
// and the kernel's resource for each.
static struct { HANDLE rt; D3DKMT_HANDLE km; } g_resources[64];

static D3DKMT_HANDLE km_resource(HANDLE rt) {
    int i;
    for (i = 0; i < 64; i++) if (rt && g_resources[i].rt == rt) return g_resources[i].km;
    return 0;
}

static HRESULT APIENTRY AllocateCb(HANDLE rt, D3DDDICB_ALLOCATE *a) {
    D3DKMT_CREATEALLOCATION k = {0};
    NTSTATUS st;
    UINT i;
    g_calls++;
    k.hDevice = g_device;
    k.hResource = km_resource(a->hResource);
    k.pPrivateDriverData = a->pPrivateDriverData;
    k.PrivateDriverDataSize = a->PrivateDriverDataSize;
    k.NumAllocations = a->NumAllocations;
    k.pAllocationInfo2 = a->pAllocationInfo2;
    k.Flags.CreateResource = a->hResource && !k.hResource;
    st = D3DKMTCreateAllocation2(&k);
    printf("kmt2:   callback AllocateCb (%u allocation(s), %u bytes for the resource, resource %s) -> %#lx\n",
           a->NumAllocations, a->PrivateDriverDataSize, a->hResource ? (k.Flags.CreateResource ? "new" : "existing") : "none", st);
    if (st < 0) return st == (NTSTATUS)0xC0000017 ? E_OUTOFMEMORY : E_INVALIDARG;
    for (i = 0; i < a->NumAllocations; i++)
        printf("kmt2:     allocation %u: %u bytes private, flags %#x, handle %s\n", i, a->pAllocationInfo2[i].PrivateDriverDataSize,
               a->pAllocationInfo2[i].Flags.Value, a->pAllocationInfo2[i].hAllocation ? "given" : "none");
    if (k.Flags.CreateResource)
        for (i = 0; i < 64; i++) if (!g_resources[i].rt) { g_resources[i].rt = a->hResource; g_resources[i].km = k.hResource; break; }
    a->hKMResource = k.hResource;
    return S_OK;
}

static HRESULT deallocate(const char *which, HANDLE resource, UINT n, const D3DKMT_HANDLE *list) {
    D3DKMT_DESTROYALLOCATION2 k = {0};
    NTSTATUS st;
    int i;
    g_calls++;
    k.hDevice = g_device;
    k.hResource = km_resource(resource);
    k.phAllocationList = resource ? NULL : list;
    k.AllocationCount = resource ? 0 : n;
    st = D3DKMTDestroyAllocation2(&k);
    printf("kmt2:   callback %s (%s) -> %#lx\n", which, resource ? "a resource" : "allocations", st);
    if (resource && st >= 0)
        for (i = 0; i < 64; i++) if (g_resources[i].rt == resource) g_resources[i].rt = 0;
    return st >= 0 ? S_OK : E_INVALIDARG;
}

static HRESULT APIENTRY DeallocateCb(HANDLE rt, const D3DDDICB_DEALLOCATE *d) {
    return deallocate("DeallocateCb", d->hResource, d->NumAllocations, d->HandleList);
}

static HRESULT APIENTRY Deallocate2Cb(HANDLE rt, const D3DDDICB_DEALLOCATE2 *d) {
    return deallocate("Deallocate2Cb", d->hResource, d->NumAllocations, d->HandleList);
}

static HRESULT APIENTRY MapGpuVirtualAddressCb(HANDLE rt, D3DDDI_MAPGPUVIRTUALADDRESS *m) {
    NTSTATUS st = D3DKMTMapGpuVirtualAddress(m);
    g_calls++;
    printf("kmt2:   callback MapGpuVirtualAddressCb (pages %llu+%llu, base %s) -> %#lx, address %s\n",
           m->OffsetInPages, m->SizeInPages, m->BaseAddress ? "given" : "any", st, m->VirtualAddress ? "given" : "none");
    return st >= 0 ? S_OK : E_INVALIDARG;
}

static HRESULT APIENTRY ReserveGpuVirtualAddressCb(HANDLE rt, D3DDDI_RESERVEGPUVIRTUALADDRESS *r) {
    NTSTATUS st;
    g_calls++;
    if (!r->hPagingQueue) r->hAdapter = g_adapter;
    st = D3DKMTReserveGpuVirtualAddress(r);
    printf("kmt2:   callback ReserveGpuVirtualAddressCb (%#llx bytes, type %u) -> %#lx\n", r->Size, r->ReservationType, st);
    return st >= 0 ? S_OK : E_OUTOFMEMORY;
}

static HRESULT APIENTRY FreeGpuVirtualAddressCb(HANDLE rt, const D3DDDICB_FREEGPUVIRTUALADDRESS *f) {
    D3DKMT_FREEGPUVIRTUALADDRESS k = {0};
    NTSTATUS st;
    g_calls++;
    k.hAdapter = g_adapter;
    k.BaseAddress = f->BaseAddress;
    k.Size = f->Size;
    st = D3DKMTFreeGpuVirtualAddress(&k);
    printf("kmt2:   callback FreeGpuVirtualAddressCb -> %#lx\n", st);
    return st >= 0 ? S_OK : E_INVALIDARG;
}

static HRESULT APIENTRY MakeResidentCb(HANDLE rt, D3DDDI_MAKERESIDENT *m) {
    NTSTATUS st = D3DKMTMakeResident(m);
    g_calls++;
    printf("kmt2:   callback MakeResidentCb (%u allocation(s)) -> %#lx, paging fence %llu\n", m->NumAllocations, st, m->PagingFenceValue);
    return st >= 0 ? (st == STATUS_PENDING ? S_FALSE : S_OK) : E_OUTOFMEMORY;
}

static HRESULT APIENTRY EvictCb(HANDLE rt, D3DDDICB_EVICT *e) {
    D3DKMT_EVICT k = {0};
    NTSTATUS st;
    g_calls++;
    k.hDevice = g_device;
    k.NumAllocations = e->NumAllocations;
    k.AllocationList = e->AllocationList;
    k.Flags = e->Flags;
    st = D3DKMTEvict(&k);
    e->NumBytesToTrim = k.NumBytesToTrim;
    printf("kmt2:   callback EvictCb (%u allocation(s)) -> %#lx\n", e->NumAllocations, st);
    return st >= 0 ? S_OK : E_INVALIDARG;
}

// A command buffer the driver built, to each context it names (W5b).
static HRESULT APIENTRY SubmitCommandCb(HANDLE rt, const D3DDDICB_SUBMITCOMMAND *c) {
    D3DKMT_SUBMITCOMMAND k = {0};
    NTSTATUS st;
    UINT i;
    g_calls++;
    if (c->BroadcastContextCount > D3DDDI_MAX_BROADCAST_CONTEXT) return E_INVALIDARG;
    k.Commands = c->Commands;
    k.CommandLength = c->CommandLength;
    k.Flags.NullRendering = c->Flags.NullRendering;
    k.BroadcastContextCount = c->BroadcastContextCount;
    for (i = 0; i < c->BroadcastContextCount; i++) k.BroadcastContext[i] = (D3DKMT_HANDLE)(UINT_PTR)c->BroadcastContext[i];
    k.pPrivateDriverData = c->pPrivateDriverData;
    k.PrivateDriverDataSize = c->PrivateDriverDataSize;
    k.NumPrimaries = c->NumPrimaries;
    for (i = 0; i < c->NumPrimaries && i < D3DDDI_MAX_WRITTEN_PRIMARIES; i++) k.WrittenPrimaries[i] = c->WrittenPrimaries[i];
    st = D3DKMTSubmitCommand(&k);
    printf("kmt2:   callback SubmitCommandCb (GPU %#llx, %u bytes, %u context(s), %u bytes private, flags %#x) -> %#lx\n",
        (unsigned long long)c->Commands, c->CommandLength, c->BroadcastContextCount, c->PrivateDriverDataSize, c->Flags.Value, st);
    return st >= 0 ? S_OK : E_FAIL;
}

// The runtime's chance to do deferred work between calls: none here.
static void APIENTRY PerformAmortizedProcessingCb(D3D10DDI_HRTCORELAYER rt) {
    g_calls++;
    printf("kmt2:   callback PerformAmortizedProcessingCb\n");
}

static HRESULT APIENTRY Lock2Cb(HANDLE rt, D3DDDICB_LOCK2 *l) {
    D3DKMT_LOCK2 k = {0};
    NTSTATUS st;
    g_calls++;
    k.hDevice = g_device;
    k.hAllocation = l->hAllocation;
    k.Flags = l->Flags;
    st = D3DKMTLock2(&k);
    printf("kmt2:   callback Lock2Cb (flags %#x) -> %#lx, data %s\n", l->Flags.Value, st, k.pData ? "mapped" : "none");
    if (st < 0) return E_INVALIDARG;
    l->pData = k.pData;
    return S_OK;
}

static HRESULT APIENTRY Unlock2Cb(HANDLE rt, const D3DDDICB_UNLOCK2 *u) {
    D3DKMT_UNLOCK2 k = {0};
    NTSTATUS st;
    g_calls++;
    k.hDevice = g_device;
    k.hAllocation = u->hAllocation;
    st = D3DKMTUnlock2(&k);
    printf("kmt2:   callback Unlock2Cb -> %#lx\n", st);
    return st >= 0 ? S_OK : E_INVALIDARG;
}

// The device the driver names is the runtime's: the kernel device here.
static HRESULT APIENTRY EscapeCb(HANDLE rt, const D3DDDICB_ESCAPE *e) {
    D3DKMT_ESCAPE k = {0};
    NTSTATUS st;
    g_calls++;
    k.hAdapter = g_adapter;
    k.hDevice = e->hDevice ? g_device : 0;
    k.Type = D3DKMT_ESCAPE_DRIVERPRIVATE;
    k.Flags = e->Flags;
    k.pPrivateDriverData = e->pPrivateDriverData;
    k.PrivateDriverDataSize = e->PrivateDriverDataSize;
    k.hContext = (D3DKMT_HANDLE)(UINT_PTR)e->hContext;
    printf("kmt2:   callback Escape (%u bytes, device %s, context %#x), driver sends:", e->PrivateDriverDataSize, e->hDevice ? "yes" : "no", k.hContext);
    dump(e->pPrivateDriverData, e->PrivateDriverDataSize);
    st = D3DKMTEscape(&k);
    printf("\nkmt2:     -> %#lx\n", st);
    return st >= 0 ? S_OK : E_FAIL;
}

// Monitored fences: the driver signals them after its work and waits for
// them before it reads results back.
static HRESULT APIENTRY SignalFromGpu2Cb(HANDLE rt, const D3DDDICB_SIGNALSYNCHRONIZATIONOBJECTFROMGPU2 *c) {
    D3DKMT_SIGNALSYNCHRONIZATIONOBJECTFROMGPU2 k = {0};
    D3DKMT_HANDLE ctx[D3DDDI_MAX_BROADCAST_CONTEXT];
    NTSTATUS st;
    UINT i;
    g_calls++;
    if (c->BroadcastContextCount > D3DDDI_MAX_BROADCAST_CONTEXT) return E_INVALIDARG;
    for (i = 0; i < c->BroadcastContextCount; i++) ctx[i] = (D3DKMT_HANDLE)(UINT_PTR)c->BroadcastContextArray[i];
    k.ObjectCount = c->ObjectCount;
    k.ObjectHandleArray = c->ObjectHandleArray;
    k.Flags = c->Flags;
    k.BroadcastContextCount = c->BroadcastContextCount;
    k.BroadcastContextArray = ctx;
    k.MonitoredFenceValueArray = c->MonitoredFenceValueArray;
    st = D3DKMTSignalSynchronizationObjectFromGpu2(&k);
    // The union may hold a value, not an array (NVIDIA: 0): not read.
    printf("kmt2:   callback SignalSynchronizationObjectFromGpu2 (%u object(s), values %#llx, flags %#x) -> %#lx\n",
        c->ObjectCount, (unsigned long long)c->FenceValue, c->Flags.Value, st);
    return st >= 0 ? S_OK : E_FAIL;
}

static HRESULT APIENTRY WaitFromCpuCb(HANDLE rt, const D3DDDICB_WAITFORSYNCHRONIZATIONOBJECTFROMCPU *c) {
    D3DKMT_WAITFORSYNCHRONIZATIONOBJECTFROMCPU k = {0};
    NTSTATUS st;
    g_calls++;
    k.hDevice = g_device;
    k.ObjectCount = c->ObjectCount;
    k.ObjectHandleArray = c->ObjectHandleArray;
    k.FenceValueArray = c->FenceValueArray;
    k.hAsyncEvent = c->hAsyncEvent;
    k.Flags = c->Flags;
    st = D3DKMTWaitForSynchronizationObjectFromCpu(&k);
    printf("kmt2:   callback WaitForSynchronizationObjectFromCpu (%u object(s), first for %llu%s) -> %#lx\n",
        c->ObjectCount, c->ObjectCount ? (unsigned long long)c->FenceValueArray[0] : 0ULL, c->hAsyncEvent ? ", event" : "", st);
    return st == 0 ? S_OK : E_FAIL;
}

static HRESULT APIENTRY WaitFromGpuCb(HANDLE rt, const D3DDDICB_WAITFORSYNCHRONIZATIONOBJECTFROMGPU *c) {
    D3DKMT_WAITFORSYNCHRONIZATIONOBJECTFROMGPU k = {0};
    NTSTATUS st;
    g_calls++;
    k.hContext = (D3DKMT_HANDLE)(UINT_PTR)c->hContext;
    k.ObjectCount = c->ObjectCount;
    k.ObjectHandleArray = c->ObjectHandleArray;
    k.MonitoredFenceValueArray = c->MonitoredFenceValueArray;
    st = D3DKMTWaitForSynchronizationObjectFromGpu(&k);
    printf("kmt2:   callback WaitForSynchronizationObjectFromGpu (%u object(s)) -> %#lx\n", c->ObjectCount, st);
    return st == 0 ? S_OK : E_FAIL;
}

static HRESULT APIENTRY SignalFromCpuCb(HANDLE rt, const D3DDDICB_SIGNALSYNCHRONIZATIONOBJECTFROMCPU *c) {
    D3DKMT_SIGNALSYNCHRONIZATIONOBJECTFROMCPU k = {0};
    NTSTATUS st;
    g_calls++;
    k.hDevice = g_device;
    k.ObjectCount = c->ObjectCount;
    k.ObjectHandleArray = c->ObjectHandleArray;
    k.FenceValueArray = c->FenceValueArray;
    st = D3DKMTSignalSynchronizationObjectFromCpu(&k);
    printf("kmt2:   callback SignalSynchronizationObjectFromCpu (%u object(s)) -> %#lx\n", c->ObjectCount, st);
    return st >= 0 ? S_OK : E_FAIL;
}

// Allocation priorities: a hint for eviction, which nothing does here.
static HRESULT APIENTRY SetPriorityCb(HANDLE rt, const D3DDDICB_SETPRIORITY *p) {
    g_calls++;
    printf("kmt2:   callback SetPriorityCb (%u allocation(s)): taken as a hint\n", p->NumAllocations);
    return S_OK;
}

// Errors the driver reports on calls that return nothing.
static void APIENTRY SetErrorCb(D3D10DDI_HRTCORELAYER rt, HRESULT hr) {
    g_calls++;
    printf("kmt2:   callback SetErrorCb (%#lx)\n", hr);
}

// R2: a triangle over the cleared target, as a D3D11 program draws one:
// shaders (tri_vs.hlsl makes the vertices from SV_VertexID, so no vertex
// buffer or input layout), default states, the viewport, the target, Draw.
// What it made, for draw_done to free.
typedef struct { D3D10DDI_HSHADER vs, ps; D3D10DDI_HRASTERIZERSTATE rs; D3D10DDI_HBLENDSTATE bs; D3D10DDI_HDEPTHSTENCILSTATE ds; } Drawn;

static int draw_triangle(D3DWDDM2_0DDI_DEVICEFUNCS *f, D3D10DDI_HDEVICE dev, D3D10DDI_HRENDERTARGETVIEW view, UINT w, UINT h, Drawn *d) {
    D3D11_1DDIARG_SIGNATURE_ENTRY2 vs_in = {D3D10_SB_NAME_VERTEX_ID, 0, 1, 0, D3D10_SB_REGISTER_COMPONENT_UINT32, D3D11_SB_OPERAND_MIN_PRECISION_DEFAULT};
    D3D11_1DDIARG_SIGNATURE_ENTRY2 pos = {D3D10_SB_NAME_POSITION, 0, 0xf, 0, D3D10_SB_REGISTER_COMPONENT_FLOAT32, D3D11_SB_OPERAND_MIN_PRECISION_DEFAULT};
    D3D11_1DDIARG_SIGNATURE_ENTRY2 target = {D3D10_SB_NAME_UNDEFINED, 0, 0xf, 0, D3D10_SB_REGISTER_COMPONENT_FLOAT32, D3D11_SB_OPERAND_MIN_PRECISION_DEFAULT};
    D3D11_1DDIARG_STAGE_IO_SIGNATURES vsig = {0}, psig = {0};
    D3DWDDM2_0DDI_RASTERIZER_DESC rd = {0};
    D3D11_1_DDI_BLEND_DESC bd = {0};
    D3D10_DDI_DEPTH_STENCIL_DESC dd = {0};
    D3D10_DDI_VIEWPORT vp = {0, 0, (FLOAT)w, (FLOAT)h, 0, 1};
    FLOAT factor[4] = {1, 1, 1, 1};
    int before = g_calls;

    if (!f->pfnCalcPrivateShaderSize || !f->pfnCreateVertexShader || !f->pfnCreatePixelShader || !f->pfnVsSetShader || !f->pfnPsSetShader ||
        !f->pfnCreateRasterizerState || !f->pfnCreateBlendState || !f->pfnCreateDepthStencilState || !f->pfnSetRenderTargets ||
        !f->pfnSetViewports || !f->pfnIaSetTopology || !f->pfnDraw) { printf("kmt2: triangle: functions missing\n"); return 0; }
    vsig.pInputSignature = &vs_in;
    vsig.NumInputSignatureEntries = 1;
    vsig.pOutputSignature = &pos;
    vsig.NumOutputSignatureEntries = 1;
    psig.pInputSignature = &pos;
    psig.NumInputSignatureEntries = 1;
    psig.pOutputSignature = &target;
    psig.NumOutputSignatureEntries = 1;
    d->vs.pDrvPrivate = calloc(1, f->pfnCalcPrivateShaderSize(dev, g_tri_vs, &vsig));
    f->pfnCreateVertexShader(dev, g_tri_vs, d->vs, (D3D10DDI_HRTSHADER){(void *)0x2001}, &vsig);
    d->ps.pDrvPrivate = calloc(1, f->pfnCalcPrivateShaderSize(dev, g_tri_ps, &psig));
    f->pfnCreatePixelShader(dev, g_tri_ps, d->ps, (D3D10DDI_HRTSHADER){(void *)0x2002}, &psig);
    printf("kmt2: triangle: shaders made after %d callback(s)\n", g_calls - before);

    // D3D11's defaults: solid, no culling (the winding isn't the test),
    // depth clip; no blending, all channels written; no depth or stencil.
    rd.FillMode = D3D10_DDI_FILL_SOLID;
    rd.CullMode = D3D10_DDI_CULL_NONE;
    rd.DepthClipEnable = TRUE;
    bd.RenderTarget[0].SrcBlend = D3D10_DDI_BLEND_ONE;
    bd.RenderTarget[0].DestBlend = D3D10_DDI_BLEND_ZERO;
    bd.RenderTarget[0].BlendOp = D3D10_DDI_BLEND_OP_ADD;
    bd.RenderTarget[0].SrcBlendAlpha = D3D10_DDI_BLEND_ONE;
    bd.RenderTarget[0].DestBlendAlpha = D3D10_DDI_BLEND_ZERO;
    bd.RenderTarget[0].BlendOpAlpha = D3D10_DDI_BLEND_OP_ADD;
    bd.RenderTarget[0].LogicOp = D3D11_1_DDI_LOGIC_OP_NOOP;
    bd.RenderTarget[0].RenderTargetWriteMask = 0xf;
    dd.DepthWriteMask = D3D10_DDI_DEPTH_WRITE_MASK_ALL;
    dd.DepthFunc = D3D10_DDI_COMPARISON_LESS;
    dd.StencilReadMask = dd.StencilWriteMask = 0xff;
    dd.FrontFace.StencilFailOp = dd.FrontFace.StencilDepthFailOp = dd.FrontFace.StencilPassOp = D3D10_DDI_STENCIL_OP_KEEP;
    dd.FrontFace.StencilFunc = D3D10_DDI_COMPARISON_ALWAYS;
    dd.BackFace = dd.FrontFace;
    before = g_calls;
    d->rs.pDrvPrivate = calloc(1, f->pfnCalcPrivateRasterizerStateSize(dev, &rd));
    f->pfnCreateRasterizerState(dev, &rd, d->rs, (D3D10DDI_HRTRASTERIZERSTATE){(void *)0x2003});
    d->bs.pDrvPrivate = calloc(1, f->pfnCalcPrivateBlendStateSize(dev, &bd));
    f->pfnCreateBlendState(dev, &bd, d->bs, (D3D10DDI_HRTBLENDSTATE){(void *)0x2004});
    d->ds.pDrvPrivate = calloc(1, f->pfnCalcPrivateDepthStencilStateSize(dev, &dd));
    f->pfnCreateDepthStencilState(dev, &dd, d->ds, (D3D10DDI_HRTDEPTHSTENCILSTATE){(void *)0x2005});
    printf("kmt2: triangle: states made after %d callback(s)\n", g_calls - before);

    before = g_calls;
    f->pfnSetRasterizerState(dev, d->rs);
    f->pfnSetBlendState(dev, d->bs, factor, 0xffffffff);
    f->pfnSetDepthStencilState(dev, d->ds, 0);
    f->pfnSetViewports(dev, 1, 0, &vp);
    f->pfnSetRenderTargets(dev, &view, 1, 0, (D3D10DDI_HDEPTHSTENCILVIEW){0}, NULL, NULL, 1, 0, 0, 0);
    f->pfnIaSetTopology(dev, D3D10_DDI_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    if (f->pfnIaSetInputLayout) f->pfnIaSetInputLayout(dev, (D3D10DDI_HELEMENTLAYOUT){0});
    f->pfnVsSetShader(dev, d->vs);
    f->pfnPsSetShader(dev, d->ps);
    f->pfnDraw(dev, 3, 0);
    printf("kmt2: triangle: drawn after %d callback(s)\n", g_calls - before);
    return 1;
}

static void draw_done(D3DWDDM2_0DDI_DEVICEFUNCS *f, D3D10DDI_HDEVICE dev, Drawn *d) {
    D3D10DDI_HRENDERTARGETVIEW none = {0};
    if (f->pfnSetRenderTargets) f->pfnSetRenderTargets(dev, &none, 0, 1, (D3D10DDI_HDEPTHSTENCILVIEW){0}, NULL, NULL, 1, 0, 0, 0);
    if (f->pfnVsSetShader) f->pfnVsSetShader(dev, (D3D10DDI_HSHADER){0});
    if (f->pfnPsSetShader) f->pfnPsSetShader(dev, (D3D10DDI_HSHADER){0});
    if (f->pfnDestroyShader) { f->pfnDestroyShader(dev, d->vs); f->pfnDestroyShader(dev, d->ps); }
    if (f->pfnDestroyRasterizerState) f->pfnDestroyRasterizerState(dev, d->rs);
    if (f->pfnDestroyBlendState) f->pfnDestroyBlendState(dev, d->bs);
    if (f->pfnDestroyDepthStencilState) f->pfnDestroyDepthStencilState(dev, d->ds);
    free(d->vs.pDrvPrivate); free(d->ps.pDrvPrivate); free(d->rs.pDrvPrivate); free(d->bs.pDrvPrivate); free(d->ds.pDrvPrivate);
}

// R1: a picture from the GPU. A 64x64 render target is cleared to a known
// colour, copied to a staging texture, flushed, and the staging texture
// mapped and read: the GPU's work if the pixels are the colour.
#define RW 64
#define RH 64
static void render_test(D3DWDDM2_0DDI_DEVICEFUNCS *f, D3D10DDI_HDEVICE dev) {
    D3D10DDI_MIPINFO mip = {RW, RH, 1, RW, RH, 1};
    D3D11DDIARG_CREATERESOURCE rc = {0};
    D3DWDDM2_0DDIARG_CREATERENDERTARGETVIEW rv = {0};
    D3D10DDI_HRESOURCE target = {0}, staging = {0};
    D3D10DDI_HRENDERTARGETVIEW view = {0};
    D3D10DDI_HRTRESOURCE rt_target = {(void *)0x1001}, rt_staging = {(void *)0x1002};
    D3D10DDI_HRTRENDERTARGETVIEW rt_view = {(void *)0x1003};
    D3D10DDI_MAPPED_SUBRESOURCE m = {0};
    FLOAT colour[4] = {1.0f, 0.5f, 0.25f, 1.0f};
    // R8G8B8A8_UNORM, read as a little-endian word. 0.5 is 127.5: D3D
    // lets a GPU round it either way (the GTX 745 gives 0x7f), so each
    // channel may be one off.
    const UINT want = 0xff4080ff;
    int before = g_calls;
    // The triangle's colour (0.25, 0.75, 1, 1).
    const UINT tri = 0xffffbf40;
    UINT x, y, good = 0, first_bad = 0, inside = 0, tri_seen = 0;
    Drawn d = {0};
    int drawn = 0;
    int bad_at = -1;

    if (!f->pfnCreateResource || !f->pfnCreateRenderTargetView || !f->pfnClearRenderTargetView || !f->pfnResourceCopy ||
        !f->pfnStagingResourceMap || !f->pfnFlush) { printf("kmt2: render test: functions missing\n"); return; }
    rc.pMipInfoList = &mip;
    rc.ResourceDimension = D3D10DDIRESOURCE_TEXTURE2D;
    rc.Usage = D3D10_DDI_USAGE_DEFAULT;
    rc.BindFlags = D3D10_DDI_BIND_RENDER_TARGET;
    rc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    rc.SampleDesc.Count = 1;
    rc.MipLevels = 1;
    rc.ArraySize = 1;
    target.pDrvPrivate = calloc(1, f->pfnCalcPrivateResourceSize(dev, &rc));
    f->pfnCreateResource(dev, &rc, target, rt_target);
    printf("kmt2: render test: render target made after %d callback(s)\n", g_calls - before);

    rc.Usage = D3D10_DDI_USAGE_STAGING;
    rc.BindFlags = 0;
    rc.MapFlags = D3D10_DDI_CPU_ACCESS_READ;
    before = g_calls;
    staging.pDrvPrivate = calloc(1, f->pfnCalcPrivateResourceSize(dev, &rc));
    f->pfnCreateResource(dev, &rc, staging, rt_staging);
    printf("kmt2: render test: staging texture made after %d callback(s)\n", g_calls - before);

    rv.hDrvResource = target;
    rv.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    rv.ResourceDimension = D3D10DDIRESOURCE_TEXTURE2D;
    rv.Tex2D.ArraySize = 1;
    before = g_calls;
    view.pDrvPrivate = calloc(1, f->pfnCalcPrivateRenderTargetViewSize(dev, &rv));
    f->pfnCreateRenderTargetView(dev, &rv, view, rt_view);
    printf("kmt2: render test: view made after %d callback(s)\n", g_calls - before);

    before = g_calls;
    f->pfnClearRenderTargetView(dev, view, colour);
    printf("kmt2: render test: clear recorded after %d callback(s)\n", g_calls - before);
    if (g_triangle) drawn = draw_triangle(f, dev, view, RW, RH, &d);
    before = g_calls;
    f->pfnResourceCopy(dev, staging, target);
    printf("kmt2: render test: copy recorded after %d callback(s)\n", g_calls - before);
    before = g_calls;
    f->pfnFlush(dev, D3DWDDM2_0DDI_CONTEXTTYPE_ALL, 0);
    printf("kmt2: render test: flushed after %d callback(s)\n", g_calls - before);
    before = g_calls;
    f->pfnStagingResourceMap(dev, staging, 0, D3D10_DDI_MAP_READ, 0, &m);
    printf("kmt2: render test: mapped after %d callback(s): %s, row pitch %u\n", g_calls - before, m.pData ? "data" : "no data", m.RowPitch);
    if (m.pData) {
        for (y = 0; y < RH; y++)
            for (x = 0; x < RW; x++) {
                UINT v = ((const UINT *)((const char *)m.pData + y * m.RowPitch))[x];
                // With the triangle: its colour above the diagonal x + y =
                // 63, the clear colour below; pixels on it either.
                UINT expect = want;
                int close = 1, c;
                if (drawn && x + y >= 62 && x + y <= 64) { good++; continue; }
                if (drawn && x + y < 62) { expect = tri; inside++; if (v == tri) tri_seen++; }
                for (c = 0; c < 32; c += 8) {
                    int d = (int)((v >> c) & 0xff) - (int)((expect >> c) & 0xff);
                    if (d < -1 || d > 1) close = 0;
                }
                if (close) good++;
                else if (bad_at < 0) { bad_at = (int)(y * RW + x); first_bad = v; }
            }
        printf("kmt2: render test: pixel 0 %08x, pixel %d %08x; %u of %u as expected (each channel within 1)\n",
            ((const UINT *)m.pData)[0], RW * RH - 1, ((const UINT *)((const char *)m.pData + (RH - 1) * m.RowPitch))[RW - 1], good, RW * RH);
        if (drawn) printf("kmt2: render test: %u pixels inside the triangle, %u exactly %08x\n", inside, tri_seen, tri);
        if (bad_at >= 0) printf("kmt2: render test: first other pixel %d is %08x\n", bad_at, first_bad);
        printf("kmt2: render test: %s\n", good == RW * RH ? (drawn ? "pass (the GPU's triangle)" : "pass (the GPU's picture)") : "FAIL");
        if (f->pfnStagingResourceUnmap) f->pfnStagingResourceUnmap(dev, staging, 0);
    } else {
        printf("kmt2: render test: FAIL (no mapping)\n");
    }
    before = g_calls;
    if (drawn) draw_done(f, dev, &d);
    if (f->pfnDestroyRenderTargetView) f->pfnDestroyRenderTargetView(dev, view);
    if (f->pfnDestroyResource) { f->pfnDestroyResource(dev, staging); f->pfnDestroyResource(dev, target); }
    printf("kmt2: render test: destroyed after %d callback(s)\n", g_calls - before);
    free(view.pDrvPrivate);
    free(staging.pDrvPrivate);
    free(target.pDrvPrivate);
}

// The driver's D3D11 device on the WDDM 2.0 interface (11.32), as the D3D
// runtime of Windows 10 opens one, then destroyed. `version`: the driver's
// own entry for that interface (from GetSupportedVersions).
static void try_device(D3D10_2DDI_ADAPTERFUNCS *funcs, D3D10DDI_HADAPTER adapter, UINT64 version) {
    D3DKMT_CREATEDEVICE kd = {0};
    D3DKMT_DESTROYDEVICE dd = {0};
    D3D10DDIARG_CALCPRIVATEDEVICESIZE calc = {0};
    D3D10DDIARG_CREATEDEVICE cd = {0};
    static union { D3DDDI_DEVICECALLBACKS t; Slot s[80]; } kt;
    static union { D3DWDDM2_6DDI_CORELAYER_DEVICECALLBACKS t; Slot s[60]; } core;
    static union { DXGI_DDI_BASE_CALLBACKS t; Slot s[10]; } dxgi;
    static union { D3DWDDM2_0DDI_DEVICEFUNCS t; Slot s[1024]; } dev;
    static Slot dxgi_funcs[256];
    static PFND3D10DDI_RETRIEVESUBOBJECT retrieve;
    int rt_device = 0x5678, rt_core = 0x9abc;
    SIZE_T size;
    void *mem;
    NTSTATUS st;
    HRESULT hr;
    int before;

    if (!funcs->pfnCalcPrivateDeviceSize || !funcs->pfnCreateDevice) { printf("kmt2: no CreateDevice\n"); return; }
    kd.hAdapter = g_adapter;
    st = D3DKMTCreateDevice(&kd);
    printf("kmt2: D3DKMTCreateDevice -> %#lx, device %s\n", st, kd.hDevice ? "made" : "none");
    if (st < 0) return;
    g_device = kd.hDevice;

    memcpy(kt.s, g_kt_stubs, sizeof kt.s);
    memcpy(core.s, g_core_stubs, sizeof core.s);
    memcpy(dxgi.s, g_dxgi_stubs, sizeof dxgi.s);
    kt.t.pfnCreateContextVirtualCb = CreateContextVirtualCb;
    kt.t.pfnDestroyContextCb = DestroyContextCb;
    kt.t.pfnEscapeCb = EscapeCb;
    kt.t.pfnCreatePagingQueueCb = CreatePagingQueueCb;
    kt.t.pfnDestroyPagingQueueCb = DestroyPagingQueueCb;
    kt.t.pfnCreateSynchronizationObjectCb = CreateSynchronizationObjectCb;
    kt.t.pfnCreateSynchronizationObject2Cb = CreateSynchronizationObject2Cb;
    kt.t.pfnDestroySynchronizationObjectCb = DestroySynchronizationObjectCb;
    kt.t.pfnAllocateCb = AllocateCb;
    kt.t.pfnDeallocateCb = DeallocateCb;
    kt.t.pfnDeallocate2Cb = Deallocate2Cb;
    kt.t.pfnMapGpuVirtualAddressCb = MapGpuVirtualAddressCb;
    kt.t.pfnReserveGpuVirtualAddressCb = ReserveGpuVirtualAddressCb;
    kt.t.pfnFreeGpuVirtualAddressCb = FreeGpuVirtualAddressCb;
    kt.t.pfnMakeResidentCb = MakeResidentCb;
    kt.t.pfnEvictCb = EvictCb;
    kt.t.pfnLock2Cb = Lock2Cb;
    kt.t.pfnUnlock2Cb = Unlock2Cb;
    kt.t.pfnSubmitCommandCb = SubmitCommandCb;
    core.t.pfnPerformAmortizedProcessingCb = PerformAmortizedProcessingCb;
    core.t.pfnSetErrorCb = SetErrorCb;
    kt.t.pfnSetPriorityCb = SetPriorityCb;
    kt.t.pfnSignalSynchronizationObjectFromGpu2Cb = SignalFromGpu2Cb;
    kt.t.pfnWaitForSynchronizationObjectFromCpuCb = WaitFromCpuCb;
    kt.t.pfnWaitForSynchronizationObjectFromGpuCb = WaitFromGpuCb;
    kt.t.pfnSignalSynchronizationObjectFromCpuCb = SignalFromCpuCb;

    calc.Interface = (UINT)(version >> 32);
    calc.Version = (UINT)version;
    size = funcs->pfnCalcPrivateDeviceSize(adapter, &calc);
    printf("kmt2: CalcPrivateDeviceSize (interface %u.%u, build %u) -> %zu bytes\n", calc.Interface >> 16, calc.Interface & 0xFFFF, calc.Version >> 16, size);
    mem = size ? calloc(1, size) : NULL;
    if (!mem) { printf("kmt2: no device memory\n"); goto out; }
    cd.hRTDevice.handle = &rt_device;
    cd.Interface = calc.Interface;
    cd.Version = calc.Version;
    cd.pKTCallbacks = &kt.t;
    cd.pWDDM2_0DeviceFuncs = &dev.t;
    cd.hDrvDevice.pDrvPrivate = mem;
    cd.DXGIBaseDDI.pDXGIBaseCallbacks = &dxgi.t;
    cd.DXGIBaseDDI.pDXGIDDIBaseFunctions5 = (DXGI1_4_DDI_BASE_FUNCTIONS *)dxgi_funcs;
    cd.hRTCoreLayer.handle = &rt_core;
    cd.pWDDM2_6UMCallbacks = &core.t;
    cd.ppfnRetrieveSubObject = &retrieve;
    before = g_calls;
    hr = funcs->pfnCreateDevice(adapter, &cd);
    printf("kmt2: CreateDevice -> %#lx after %d callback(s); DestroyDevice %s\n", hr, g_calls - before, dev.t.pfnDestroyDevice ? "given" : "missing");
    if (SUCCEEDED(hr) && g_render) render_test(&dev.t, cd.hDrvDevice);
    if (SUCCEEDED(hr) && dev.t.pfnDestroyDevice) {
        before = g_calls;
        dev.t.pfnDestroyDevice(cd.hDrvDevice);
        printf("kmt2: DestroyDevice after %d callback(s)\n", g_calls - before);
    }
    free(mem);
out:
    dd.hDevice = g_device;
    st = D3DKMTDestroyDevice(&dd);
    printf("kmt2: D3DKMTDestroyDevice -> %#lx\n", st);
    g_device = 0;
}

// kmt2 [DLL] [trace] [render | triangle]: DLL is the user-mode driver to load instead of the
// one the adapter names; "trace" turns on VEILOS's log of this process's
// system calls (ntdll's VeilSysInfo, op 3) before it loads.
int wmain(int argc, wchar_t **argv) {
    const wchar_t *dll = NULL;
    int trace = 0;
    D3DKMT_ADAPTERINFO list[16];
    D3DKMT_ENUMADAPTERS2 e = {16, list};
    D3DKMT_UMDFILENAMEINFO name = {0};
    D3DKMT_QUERYADAPTERINFO q = {0};
    D3DDDI_ADAPTERCALLBACKS cb = {0};
    D3D10_2DDI_ADAPTERFUNCS funcs = {0};
    D3D10DDIARG_OPENADAPTER open = {0};
    PFND3D10DDI_OPENADAPTER openAdapter;
    HMODULE umd;
    NTSTATUS st;
    HRESULT hr;
    UINT i;
    int rt = 0x1234;

    setvbuf(stdout, NULL, _IONBF, 0);
    for (i = 1; i < (UINT)argc; i++) {
        if (!wcscmp(argv[i], L"trace")) trace = 1;
        else if (!wcscmp(argv[i], L"render")) g_render = 1;
        else if (!wcscmp(argv[i], L"triangle")) g_render = g_triangle = 1;
        else dll = argv[i];
    }

    st = D3DKMTEnumAdapters2(&e);
    printf("kmt2: EnumAdapters2 -> %#lx, %u adapter(s)\n", st, e.NumAdapters);
    if (st < 0) return 1;
    // The first adapter that renders and has a D3D11 user-mode driver.
    for (i = 0; i < e.NumAdapters && !g_adapter; i++) {
        D3DKMT_ADAPTERTYPE t = {0};
        q.hAdapter = list[i].hAdapter;
        q.Type = KMTQAITYPE_ADAPTERTYPE;
        q.pPrivateDriverData = &t;
        q.PrivateDriverDataSize = sizeof t;
        if (D3DKMTQueryAdapterInfo(&q) < 0 || !t.RenderSupported || t.SoftwareDevice) continue;
        name.Version = KMTUMDVERSION_DX11;
        q.Type = KMTQAITYPE_UMDRIVERNAME;
        q.pPrivateDriverData = &name;
        q.PrivateDriverDataSize = sizeof name;
        if (D3DKMTQueryAdapterInfo(&q) >= 0) g_adapter = list[i].hAdapter;
    }
    if (!g_adapter) { printf("kmt2: no hardware adapter with a D3D11 driver\n"); return 1; }
    {
        const wchar_t *file = wcsrchr(name.UmdFileName, L'\\');
        printf("kmt2: user-mode driver %ls\n", file ? file + 1 : name.UmdFileName);
    }
    if (dll) {
        wcsncpy(name.UmdFileName, dll, MAX_PATH - 1);
        printf("kmt2: loading %ls instead\n", dll);
    }
    if (trace) {
        typedef LONG (WINAPI *SysInfo)(ULONG64, ULONG64, ULONG64);
        SysInfo f = (SysInfo)GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "VeilSysInfo");
        printf("kmt2: system call trace %s\n", f &&f(3, 0, 0) >= 0 ? "on" : "not available (not VEILOS)");
    }
    umd = LoadLibraryW(name.UmdFileName);
    printf("kmt2: LoadLibrary -> %s (error %lu)\n", umd ? "loaded" : "failed", umd ? 0 : GetLastError());
    if (!umd) return 1;
    openAdapter = (PFND3D10DDI_OPENADAPTER)GetProcAddress(umd, "OpenAdapter10_2");
    printf("kmt2: OpenAdapter10_2 %s\n", openAdapter ? "found" : "missing");
    if (!openAdapter) return 1;

    cb.pfnQueryAdapterInfoCb = QueryAdapterInfoCb;
    cb.pfnGetMultisampleMethodListCb = GetMultisampleMethodListCb;
    cb.pfnQueryAdapterInfoCb2 = QueryAdapterInfoCb2;
    open.hRTAdapter.handle = &rt;
    open.Interface = D3D11_0_DDI_INTERFACE_VERSION;
    open.Version = (UINT)(D3D11_0_DDI_SUPPORTED & 0xFFFFFFFF);
    open.pAdapterCallbacks = &cb;
    open.pAdapterFuncs_2 = &funcs;
    hr = openAdapter(&open);
    printf("kmt2: OpenAdapter10_2 -> %#lx after %d callback(s), adapter %s\n", hr, g_calls, open.hAdapter.pDrvPrivate ? "made" : "none");
    if (FAILED(hr)) return 1;
    if (funcs.pfnGetSupportedVersions) {
        // Each version: the DDI interface version (major << 16 | minor) in
        // the top 32 bits, its build version in bits 16-31.
        UINT32 n = 0;
        UINT64 *v = NULL;
        hr = funcs.pfnGetSupportedVersions(open.hAdapter, &n, NULL);
        if (SUCCEEDED(hr) && n) {
            v = (UINT64 *)calloc(n, sizeof *v);
            hr = v ? funcs.pfnGetSupportedVersions(open.hAdapter, &n, v) : E_OUTOFMEMORY;
        }
        printf("kmt2: GetSupportedVersions -> %#lx, %u version(s):", hr, n);
        for (i = 0; SUCCEEDED(hr) && v && i < n; i++) printf(" %u.%u/%u", (UINT)(v[i] >> 48), (UINT)(v[i] >> 32) & 0xFFFF, (UINT)(v[i] >> 16) & 0xFFFF);
        printf("\n");
        // A device on the WDDM 2.0 interface, if the driver has it.
        for (i = 0; SUCCEEDED(hr) && v && i < n; i++) {
            if ((UINT)(v[i] >> 32) == ((D3D11_DDI_MAJOR_VERSION << 16) | 32)) {
                try_device(&funcs, open.hAdapter, v[i]);
                break;
            }
        }
        if (SUCCEEDED(hr) && v && i == n) printf("kmt2: no WDDM 2.0 interface (11.32): no device\n");
        free(v);
    }
    if (funcs.pfnCloseAdapter) {
        hr = funcs.pfnCloseAdapter(open.hAdapter);
        printf("kmt2: CloseAdapter -> %#lx\n", hr);
    }
    printf("kmt2: done\n");
    return 0;
}
