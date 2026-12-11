// K4: a full WDDM driver (not display-only) for VEILOS's dxgkrnl, stage W4
// (WDDM_DESIGN.md), for QEMU's bochs VGA. Its "GPU" is software: the work
// a real one does with DMA buffers, done by a DPC, so the paging and
// submission path VEILOS needs for NVIDIA's driver (the test PC) can be
// built and tested in QEMU:
//
// - two segments: an aperture (1, system memory the GPU reaches through a
//   GART: here a table of mapped MDL ranges) and the framebuffer (2);
// - standard allocations: the shared primary (in the framebuffer) and
//   staging surfaces (in the aperture, the CPU writes them);
// - a device and contexts; BuildPagingBuffer (TRANSFER, FILL, MAP and
//   UNMAP_APERTURE_SEGMENT) and Present (a Blt) write commands, Patch puts
//   the allocations' addresses in them, SubmitCommand queues them with a
//   fence;
// - the "engine" (a DPC) runs them, then reports the fence the way an
//   interrupt routine does (DxgkCbNotifyInterrupt, DMA completed, under
//   DxgkCbSynchronizeExecution) and queues the DPC (DxgkCbNotifyDpc);
// - SetVidPnSourceAddress scans the primary out (bochs's Y offset).
//
// The commands live in the DMA buffer's private data: submission gives the
// DMA buffer's physical address only, the private data's virtual one.
//
// Built with MSVC against the WDK (build.sh). Matches the bochs VGA only
// (k4wddm.inf: PCI\VEN_1234&DEV_1111): K3 takes any VGA adapter.
#include <ntddk.h>
#include <dispmprt.h>

#define LOG(fmt, ...) DbgPrint("k4wddm: " fmt "\n", __VA_ARGS__)
#define TAG '4kdV'

#define SEG_APERTURE 1
#define SEG_VRAM 2
#define APERTURE_SIZE (64ull << 20)
#define MAX_MAPPINGS 64
#define QUEUE 32

// -----| commands (in a DMA buffer's private data) |-----

enum { CMD_TRANSFER = 1, CMD_FILL, CMD_MAP, CMD_UNMAP, CMD_BLT, CMD_NOP };

// An address the engine reads or writes: a segment and its offset, or (in
// system memory, segment 0) an MDL and the offset in it.
typedef struct {
    ULONG Segment;
    ULONG64 Offset;
    PMDL Mdl;
} K4ADDR;

typedef struct {
    ULONG Op, Size;  // Size: of this command
    union {
        struct { K4ADDR Src, Dst; ULONG64 Bytes; } Transfer;
        struct { K4ADDR Dst; ULONG64 Bytes; ULONG Pattern; } Fill;
        struct { ULONG64 Page, Pages; PMDL Mdl; ULONG MdlPage; } Map;
        // Blt: the source and destination (allocation list indices, made
        // addresses by Patch), their pitches, and one rectangle.
        struct { ULONG SrcIndex, DstIndex; K4ADDR Src, Dst; ULONG SrcPitch, DstPitch; RECT SrcRect, DstRect; } Blt;
    };
} K4CMD;

// -----| state |-----

typedef struct { ULONG Type, Width, Height, Pitch; } K4ALLOCDATA;  // private data
// Programs' buffers (k4umd11): Pitch bytes, in the aperture or video memory.
#define K4_BUFFER 0x100
#define K4_VRAM 0x101
typedef struct { ULONG Tag; } K4RESOURCE;  // a program's resource

typedef struct {
    K4ALLOCDATA D;
    SIZE_T Size;
} K4ALLOC;

typedef struct {
    ULONG64 Page, Pages;  // aperture pages
    PMDL Mdl;
    ULONG MdlPage;
} K4MAP;

typedef struct { struct K4 *k; } K4DEV;
// A program's context (W5b) has a context allocation: 64 KiB of VRAM,
// mapped in its GPU address space if it addresses virtually.
typedef struct { struct K4 *k; ULONG Node; HANDLE Mine; D3DGPU_VIRTUAL_ADDRESS Va; } K4CTX;

typedef struct {
    ULONG Fence;
    ULONG Count;
    K4CMD *Cmds;
} K4JOB;

typedef struct K4 {
    PDEVICE_OBJECT Pdo;
    DXGKRNL_INTERFACE Dxgk;
    DXGK_DEVICE_INFO DeviceInfo;
    DXGK_DISPLAY_INFORMATION Post;
    PUCHAR Fb;
    SIZE_T FbSize;
    UCHAR Edid[128];
    BOOLEAN Visible, Committed;
    ULONG ScanOut;  // the scanned-out offset in the framebuffer
    // The GART: mapped aperture ranges.
    K4MAP Maps[MAX_MAPPINGS];
    // The engine: jobs waiting, run by a DPC, under a spinlock.
    KSPIN_LOCK Lock;
    KDPC Engine;
    K4JOB Jobs[QUEUE];
    ULONG Head, Tail;
    volatile ULONG Completed;  // the last fence done
    ULONG Submits, Blts, Transfers, Maps_, Fills;
    ULONG64 BltPixels;
} K4;

static ULONG Bpp(D3DDDIFORMAT f) {
    return (f == D3DDDIFMT_A8R8G8B8 || f == D3DDDIFMT_X8R8G8B8) ? 4 : 0;
}

// -----| EDID (as K3's: 128 bytes, the POST mode at 60 Hz) |-----

static void MakeEdid(K4 *k) {
    UCHAR *e = k->Edid;
    ULONG w = k->Post.Width, h = k->Post.Height, hb = w / 4, vb = h / 20 + 3;
    ULONG clock = (w + hb) * (h + vb) * 60 / 10000;
    ULONG i, sum = 0;
    static const UCHAR header[8] = { 0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0 };
    static const char name[] = "VEILOS K4\n   ";
    RtlZeroMemory(e, 128);
    RtlCopyMemory(e, header, 8);
    e[8] = 0x58; e[9] = 0xA9;
    e[10] = 0x04; e[11] = 0x00;
    e[16] = 1; e[17] = 36;
    e[18] = 1; e[19] = 4;
    e[20] = 0xA5;
    e[24] = 0x06;
    e[54] = (UCHAR)clock; e[55] = (UCHAR)(clock >> 8);
    e[56] = (UCHAR)w; e[57] = (UCHAR)hb; e[58] = (UCHAR)(((w >> 8) & 0xF) << 4 | ((hb >> 8) & 0xF));
    e[59] = (UCHAR)h; e[60] = (UCHAR)vb; e[61] = (UCHAR)(((h >> 8) & 0xF) << 4 | ((vb >> 8) & 0xF));
    e[62] = 16; e[63] = 32; e[64] = 0x31; e[65] = 0;
    e[71] = 0x1E;
    e[75] = 0xFC;
    RtlCopyMemory(e + 77, name, 13);
    for (i = 0; i < 127; i++) sum += e[i];
    e[127] = (UCHAR)(256 - (sum & 0xFF));
}

// -----| the engine |-----

// Where a byte at `a` is, for the CPU: NULL past its end (`bytes` must fit).
static PUCHAR Resolve(K4 *k, const K4ADDR *a, ULONG64 bytes) {
    ULONG i;
    if (a->Segment == SEG_VRAM) {
        return a->Offset + bytes <= k->FbSize ? k->Fb + a->Offset : NULL;
    }
    if (a->Segment == 0 && a->Mdl) {
        PUCHAR va = (PUCHAR)MmGetSystemAddressForMdlSafe(a->Mdl, NormalPagePriority);
        return va && a->Offset + bytes <= MmGetMdlByteCount(a->Mdl) ? va + a->Offset : NULL;
    }
    if (a->Segment == SEG_APERTURE) {
        // The mapping holding it: its MDL's pages are the aperture's.
        ULONG64 page = a->Offset >> PAGE_SHIFT;
        for (i = 0; i < MAX_MAPPINGS; i++) {
            K4MAP *m = &k->Maps[i];
            if (m->Mdl && page >= m->Page && page < m->Page + m->Pages) {
                ULONG64 in = ((page - m->Page + m->MdlPage) << PAGE_SHIFT) + (a->Offset & (PAGE_SIZE - 1));
                PUCHAR va = (PUCHAR)MmGetSystemAddressForMdlSafe(m->Mdl, NormalPagePriority);
                return va && in + bytes <= MmGetMdlByteCount(m->Mdl) ? va + in : NULL;
            }
        }
    }
    return NULL;
}

static void RunCmd(K4 *k, const K4CMD *c) {
    ULONG i;
    switch (c->Op) {
    case CMD_TRANSFER: {
        PUCHAR s = Resolve(k, &c->Transfer.Src, c->Transfer.Bytes), d = Resolve(k, &c->Transfer.Dst, c->Transfer.Bytes);
        if (s && d) RtlMoveMemory(d, s, (SIZE_T)c->Transfer.Bytes);
        else LOG("transfer of %llu bytes: an address isn't mapped (segments %u, %u)", c->Transfer.Bytes, c->Transfer.Src.Segment, c->Transfer.Dst.Segment);
        k->Transfers++;
        break;
    }
    case CMD_FILL: {
        PULONG d = (PULONG)Resolve(k, &c->Fill.Dst, c->Fill.Bytes);
        ULONG64 n;
        if (d) for (n = 0; n < c->Fill.Bytes / 4; n++) d[n] = c->Fill.Pattern;
        k->Fills++;
        break;
    }
    case CMD_MAP:
        for (i = 0; i < MAX_MAPPINGS; i++) {
            if (!k->Maps[i].Mdl) {
                k->Maps[i].Page = c->Map.Page;
                k->Maps[i].Pages = c->Map.Pages;
                k->Maps[i].Mdl = c->Map.Mdl;
                k->Maps[i].MdlPage = c->Map.MdlPage;
                break;
            }
        }
        if (i == MAX_MAPPINGS) LOG("aperture: no room for a mapping of %llu pages", c->Map.Pages);
        k->Maps_++;
        break;
    case CMD_UNMAP:
        for (i = 0; i < MAX_MAPPINGS; i++) {
            K4MAP *m = &k->Maps[i];
            if (m->Mdl && m->Page >= c->Map.Page && m->Page < c->Map.Page + c->Map.Pages) RtlZeroMemory(m, sizeof *m);
        }
        break;
    case CMD_BLT: {
        LONG w = c->Blt.SrcRect.right - c->Blt.SrcRect.left, h = c->Blt.SrcRect.bottom - c->Blt.SrcRect.top, y;
        K4ADDR s = c->Blt.Src, d = c->Blt.Dst;
        if (w <= 0 || h <= 0 || w != c->Blt.DstRect.right - c->Blt.DstRect.left || h != c->Blt.DstRect.bottom - c->Blt.DstRect.top) {
            LOG("blt: rectangles differ (no stretching)%s", "");
            break;
        }
        for (y = 0; y < h; y++) {
            PUCHAR sp, dp;
            s.Offset = c->Blt.Src.Offset + (ULONG64)(c->Blt.SrcRect.top + y) * c->Blt.SrcPitch + c->Blt.SrcRect.left * 4;
            d.Offset = c->Blt.Dst.Offset + (ULONG64)(c->Blt.DstRect.top + y) * c->Blt.DstPitch + c->Blt.DstRect.left * 4;
            sp = Resolve(k, &s, (ULONG64)w * 4);
            dp = Resolve(k, &d, (ULONG64)w * 4);
            if (!sp || !dp) {
                LOG("blt: row %d isn't mapped (source segment %u at %llx, destination %u at %llx)", y, s.Segment, s.Offset, d.Segment, d.Offset);
                break;
            }
            RtlCopyMemory(dp, sp, (SIZE_T)w * 4);
        }
        k->Blts++;
        k->BltPixels += (ULONG64)w * h;
        break;
    }
    default:
        break;
    }
}

static BOOLEAN NotifyDone(PVOID ctx) {
    K4 *k = ((K4 **)ctx)[0];
    ULONG fence = (ULONG)(ULONG_PTR)((PVOID *)ctx)[1];
    DXGKARGCB_NOTIFY_INTERRUPT_DATA n;
    RtlZeroMemory(&n, sizeof n);
    n.InterruptType = DXGK_INTERRUPT_DMA_COMPLETED;
    n.DmaCompleted.SubmissionFenceId = fence;
    k->Dxgk.DxgkCbNotifyInterrupt(k->Dxgk.DeviceHandle, &n);
    k->Dxgk.DxgkCbQueueDpc(k->Dxgk.DeviceHandle);
    return TRUE;
}

// The engine: each job's commands, then its fence reported as an
// interrupt routine would.
static void EngineDpc(PKDPC dpc, PVOID ctx, PVOID a1, PVOID a2) {
    K4 *k = (K4 *)ctx;
    UNREFERENCED_PARAMETER(dpc); UNREFERENCED_PARAMETER(a1); UNREFERENCED_PARAMETER(a2);
    for (;;) {
        K4JOB job;
        KIRQL old;
        ULONG i;
        PVOID args[2];
        BOOLEAN ret;
        KeAcquireSpinLock(&k->Lock, &old);
        if (k->Head == k->Tail) {
            KeReleaseSpinLock(&k->Lock, old);
            break;
        }
        job = k->Jobs[k->Head % QUEUE];
        k->Head++;
        KeReleaseSpinLock(&k->Lock, old);
        for (i = 0; i < job.Count; i++) RunCmd(k, &job.Cmds[i]);
        if (job.Cmds) ExFreePoolWithTag(job.Cmds, TAG);
        k->Completed = job.Fence;
        args[0] = k;
        args[1] = (PVOID)(ULONG_PTR)job.Fence;
        k->Dxgk.DxgkCbSynchronizeExecution(k->Dxgk.DeviceHandle, NotifyDone, args, 0, &ret);
    }
}

// -----| device |-----

static NTSTATUS AddDevice(PDEVICE_OBJECT pdo, PVOID *ctx) {
    K4 *k = (K4 *)ExAllocatePool2(POOL_FLAG_NON_PAGED, sizeof(K4), TAG);
    if (!k) return STATUS_NO_MEMORY;
    k->Pdo = pdo;
    KeInitializeSpinLock(&k->Lock);
    KeInitializeDpc(&k->Engine, EngineDpc, k);
    *ctx = k;
    LOG("added (PDO %p)", pdo);
    return STATUS_SUCCESS;
}

static NTSTATUS StartDevice(PVOID ctx, PDXGK_START_INFO start, PDXGKRNL_INTERFACE dxgk, PULONG sources, PULONG children) {
    K4 *k = (K4 *)ctx;
    NTSTATUS st;
    UNREFERENCED_PARAMETER(start);
    k->Dxgk = *dxgk;
    st = k->Dxgk.DxgkCbGetDeviceInformation(k->Dxgk.DeviceHandle, &k->DeviceInfo);
    if (!NT_SUCCESS(st)) return st;
    st = k->Dxgk.DxgkCbAcquirePostDisplayOwnership(k->Dxgk.DeviceHandle, &k->Post);
    if (!NT_SUCCESS(st) || k->Post.Width == 0 || !Bpp(k->Post.ColorFormat)) {
        LOG("no POST display to drive (%08x, %ux%u format %u)", st, k->Post.Width, k->Post.Height, k->Post.ColorFormat);
        return STATUS_UNSUCCESSFUL;
    }
    // The framebuffer segment: the POST display and what follows it, 16 MiB.
    k->FbSize = 16 << 20;
    st = k->Dxgk.DxgkCbMapMemory(k->Dxgk.DeviceHandle, k->Post.PhysicAddress, (ULONG)k->FbSize, FALSE, FALSE, MmWriteCombined, (PVOID *)&k->Fb);
    if (!NT_SUCCESS(st)) return st;
    LOG("starting: POST display %ux%u pitch %u format %u at %llx; segment 2 is %llu MiB there",
        k->Post.Width, k->Post.Height, k->Post.Pitch, k->Post.ColorFormat, k->Post.PhysicAddress.QuadPart, (ULONG64)k->FbSize >> 20);
    MakeEdid(k);
    *sources = 1;
    *children = 1;
    return STATUS_SUCCESS;
}

static NTSTATUS StopDevice(PVOID ctx) {
    K4 *k = (K4 *)ctx;
    if (k->Fb) k->Dxgk.DxgkCbUnmapMemory(k->Dxgk.DeviceHandle, k->Fb);
    k->Fb = NULL;
    return STATUS_SUCCESS;
}

static NTSTATUS StopAndRelease(PVOID ctx, D3DDDI_VIDEO_PRESENT_TARGET_ID target, PDXGK_DISPLAY_INFORMATION info) {
    K4 *k = (K4 *)ctx;
    UNREFERENCED_PARAMETER(target);
    // Back to the start of the framebuffer, where the POST display was.
    WRITE_PORT_USHORT((PUSHORT)0x1CE, 9);
    WRITE_PORT_USHORT((PUSHORT)0x1CF, 0);
    *info = k->Post;
    LOG("stopping: %u submission(s), last fence %u; %u blt(s) (%llu pixels), %u transfer(s), %u fill(s), %u aperture mapping(s); display handed back",
        k->Submits, k->Completed, k->Blts, k->BltPixels, k->Transfers, k->Fills, k->Maps_);
    return StopDevice(ctx);
}

static NTSTATUS RemoveDevice(PVOID ctx) {
    ExFreePoolWithTag(ctx, TAG);
    return STATUS_SUCCESS;
}

static void Unload(void) { LOG("unloaded%s", ""); }

static NTSTATUS SetPowerState(PVOID ctx, ULONG uid, DEVICE_POWER_STATE state, POWER_ACTION action) {
    UNREFERENCED_PARAMETER(ctx); UNREFERENCED_PARAMETER(uid); UNREFERENCED_PARAMETER(state); UNREFERENCED_PARAMETER(action);
    return STATUS_SUCCESS;
}

static void ResetDevice(PVOID ctx) { UNREFERENCED_PARAMETER(ctx); }

static NTSTATUS DispatchIoRequest(PVOID ctx, ULONG src, PVIDEO_REQUEST_PACKET rp) {
    UNREFERENCED_PARAMETER(ctx); UNREFERENCED_PARAMETER(src); UNREFERENCED_PARAMETER(rp);
    return STATUS_NOT_SUPPORTED;
}

static NTSTATUS QueryInterface(PVOID ctx, PQUERY_INTERFACE qi) {
    UNREFERENCED_PARAMETER(ctx); UNREFERENCED_PARAMETER(qi);
    return STATUS_NOT_SUPPORTED;
}

// No interrupt: the engine reports through DxgkCbSynchronizeExecution.
static BOOLEAN InterruptRoutine(PVOID ctx, ULONG msg) {
    UNREFERENCED_PARAMETER(ctx); UNREFERENCED_PARAMETER(msg);
    return FALSE;
}

static void DpcRoutine(PVOID ctx) {
    K4 *k = (K4 *)ctx;
    k->Dxgk.DxgkCbNotifyDpc(k->Dxgk.DeviceHandle);
}

static NTSTATUS QueryAdapterInfo(HANDLE ctx, const DXGKARG_QUERYADAPTERINFO *qai) {
    K4 *k = (K4 *)ctx;
    if (qai->Type == DXGKQAITYPE_DRIVERCAPS && qai->OutputDataSize >= sizeof(DXGK_DRIVERCAPS)) {
        DXGK_DRIVERCAPS *caps = (DXGK_DRIVERCAPS *)qai->pOutputData;
        RtlZeroMemory(caps, sizeof *caps);
        caps->HighestAcceptableAddress.QuadPart = -1;
        caps->SupportNonVGA = TRUE;
        caps->SchedulingCaps.MultiEngineAware = 1;
        caps->GpuEngineTopology.NbAsymetricProcessingNodes = 1;
        caps->WDDMVersion = DXGKDDI_WDDMv1_3;
        return STATUS_SUCCESS;
    }
    if (qai->Type == DXGKQAITYPE_QUERYSEGMENT && qai->OutputDataSize >= sizeof(DXGK_QUERYSEGMENTOUT)) {
        DXGK_QUERYSEGMENTOUT *out = (DXGK_QUERYSEGMENTOUT *)qai->pOutputData;
        if (!out->pSegmentDescriptor) {
            out->NbSegment = 2;
            return STATUS_SUCCESS;
        }
        RtlZeroMemory(out->pSegmentDescriptor, 2 * sizeof(DXGK_SEGMENTDESCRIPTOR));
        // 1: the aperture (system memory through the "GART").
        out->pSegmentDescriptor[0].Size = APERTURE_SIZE;
        out->pSegmentDescriptor[0].CommitLimit = APERTURE_SIZE;
        out->pSegmentDescriptor[0].Flags.Aperture = 1;
        // 2: the framebuffer, CPU-visible.
        out->pSegmentDescriptor[1].BaseAddress.QuadPart = 0;
        out->pSegmentDescriptor[1].CpuTranslatedAddress = k->Post.PhysicAddress;
        out->pSegmentDescriptor[1].Size = k->FbSize;
        out->pSegmentDescriptor[1].Flags.CpuVisible = 1;
        out->NbSegment = 2;
        out->PagingBufferSegmentId = 0;  // system memory
        out->PagingBufferSize = 64 << 10;
        out->PagingBufferPrivateDataSize = 16 << 10;
        return STATUS_SUCCESS;
    }
    // For its user-mode half (W5a's D3DKMTQueryAdapterInfo test): a
    // signature and how much the caller sent.
    if (qai->Type == DXGKQAITYPE_UMDRIVERPRIVATE && qai->OutputDataSize >= 8) {
        ULONG *out = (ULONG *)qai->pOutputData;
        out[0] = 'K4UM';
        out[1] = qai->InputDataSize;
        return STATUS_SUCCESS;
    }
    return STATUS_NOT_SUPPORTED;
}

// -----| allocations |-----

static NTSTATUS GetStandardAllocationDriverData(HANDLE ctx, DXGKARG_GETSTANDARDALLOCATIONDRIVERDATA *a) {
    K4ALLOCDATA d;
    UNREFERENCED_PARAMETER(ctx);
    RtlZeroMemory(&d, sizeof d);
    d.Type = a->StandardAllocationType;
    switch (a->StandardAllocationType) {
    case D3DKMDT_STANDARDALLOCATION_SHAREDPRIMARYSURFACE:
        d.Width = a->pCreateSharedPrimarySurfaceData->Width;
        d.Height = a->pCreateSharedPrimarySurfaceData->Height;
        break;
    case D3DKMDT_STANDARDALLOCATION_STAGINGSURFACE:
        d.Width = a->pCreateStagingSurfaceData->Width;
        d.Height = a->pCreateStagingSurfaceData->Height;
        break;
    default:
        return STATUS_NOT_SUPPORTED;
    }
    d.Pitch = d.Width * 4;
    if (a->StandardAllocationType == D3DKMDT_STANDARDALLOCATION_STAGINGSURFACE) a->pCreateStagingSurfaceData->Pitch = d.Pitch;
    a->ResourcePrivateDriverDataSize = 0;
    if (!a->pAllocationPrivateDriverData) {
        a->AllocationPrivateDriverDataSize = sizeof d;
        return STATUS_SUCCESS;
    }
    if (a->AllocationPrivateDriverDataSize < sizeof d) return STATUS_BUFFER_TOO_SMALL;
    RtlCopyMemory(a->pAllocationPrivateDriverData, &d, sizeof d);
    return STATUS_SUCCESS;
}

static NTSTATUS CreateAllocation(HANDLE ctx, DXGKARG_CREATEALLOCATION *a) {
    K4 *k = (K4 *)ctx;
    ULONG i;
    if (a->Flags.Resource && !a->hResource) {
        K4RESOURCE *r = (K4RESOURCE *)ExAllocatePool2(POOL_FLAG_NON_PAGED, sizeof(K4RESOURCE), TAG);
        if (!r) return STATUS_NO_MEMORY;
        r->Tag = a->PrivateDriverDataSize >= 4 ? *(ULONG *)a->pPrivateDriverData : 0;
        a->hResource = r;
        LOG("resource %p made (tag %#x)", r, r->Tag);
    }
    for (i = 0; i < a->NumAllocations; i++) {
        DXGK_ALLOCATIONINFO *info = &a->pAllocationInfo[i];
        K4ALLOC *al;
        if (info->PrivateDriverDataSize < sizeof(K4ALLOCDATA)) return STATUS_INVALID_PARAMETER;
        if (((K4ALLOCDATA *)info->pPrivateDriverData)->Type >= K4_BUFFER) {
            K4ALLOCDATA *d = (K4ALLOCDATA *)info->pPrivateDriverData;
            ULONG seg = d->Type == K4_VRAM ? SEG_VRAM : SEG_APERTURE;
            al = (K4ALLOC *)ExAllocatePool2(POOL_FLAG_NON_PAGED, sizeof(K4ALLOC), TAG);
            if (!al) return STATUS_NO_MEMORY;
            al->D = *d;
            al->Size = d->Pitch;
            info->hAllocation = al;
            info->Alignment = PAGE_SIZE;
            info->Size = (al->Size + PAGE_SIZE - 1) & ~(SIZE_T)(PAGE_SIZE - 1);
            info->PreferredSegment.SegmentId0 = seg;
            info->SupportedReadSegmentSet = info->SupportedWriteSegmentSet = 1 << (seg - 1);
            info->Flags.CpuVisible = 1;
            LOG("allocation %p: program %s buffer, %llu bytes in segment %u", al, d->Type == K4_VRAM ? "video memory" : "aperture",
                (ULONG64)info->Size, seg);
            continue;
        }
        al = (K4ALLOC *)ExAllocatePool2(POOL_FLAG_NON_PAGED, sizeof(K4ALLOC), TAG);
        if (!al) return STATUS_NO_MEMORY;
        al->D = *(K4ALLOCDATA *)info->pPrivateDriverData;
        if (al->D.Type == D3DKMDT_STANDARDALLOCATION_SHAREDPRIMARYSURFACE) al->D.Pitch = k->Post.Pitch;
        al->Size = (SIZE_T)al->D.Pitch * al->D.Height;
        info->hAllocation = al;
        info->Alignment = PAGE_SIZE;
        info->Size = (al->Size + PAGE_SIZE - 1) & ~(SIZE_T)(PAGE_SIZE - 1);
        if (al->D.Type == D3DKMDT_STANDARDALLOCATION_SHAREDPRIMARYSURFACE) {
            info->PreferredSegment.SegmentId0 = SEG_VRAM;
            info->SupportedReadSegmentSet = info->SupportedWriteSegmentSet = 1 << (SEG_VRAM - 1);
            info->EvictionSegmentSet = 0;
        } else {
            info->PreferredSegment.SegmentId0 = SEG_APERTURE;
            info->SupportedReadSegmentSet = info->SupportedWriteSegmentSet = 1 << (SEG_APERTURE - 1);
            info->Flags.CpuVisible = 1;
        }
        LOG("allocation %p: %s %ux%u pitch %u, %llu bytes in segment %u", al,
            al->D.Type == D3DKMDT_STANDARDALLOCATION_SHAREDPRIMARYSURFACE ? "primary" : "staging",
            al->D.Width, al->D.Height, al->D.Pitch, (ULONG64)info->Size, info->PreferredSegment.SegmentId0);
    }
    return STATUS_SUCCESS;
}

static NTSTATUS DestroyAllocation(HANDLE ctx, const DXGKARG_DESTROYALLOCATION *a) {
    ULONG i;
    UNREFERENCED_PARAMETER(ctx);
    for (i = 0; i < a->NumAllocations; i++) if (a->pAllocationList[i]) ExFreePoolWithTag(a->pAllocationList[i], TAG);
    if (a->Flags.DestroyResource && a->hResource) {
        LOG("resource %p destroyed with %u allocation(s)", a->hResource, a->NumAllocations);
        ExFreePoolWithTag(a->hResource, TAG);
    }
    return STATUS_SUCCESS;
}

static NTSTATUS DescribeAllocation(HANDLE ctx, DXGKARG_DESCRIBEALLOCATION *a) {
    K4ALLOC *al = (K4ALLOC *)a->hAllocation;
    UNREFERENCED_PARAMETER(ctx);
    a->Width = al->D.Width;
    a->Height = al->D.Height;
    a->Format = D3DDDIFMT_A8R8G8B8;
    return STATUS_SUCCESS;
}

static NTSTATUS OpenAllocation(HANDLE dev, const DXGKARG_OPENALLOCATION *a) {
    K4DEV *d = (K4DEV *)dev;
    ULONG i;
    // The device-specific handle is the allocation (dxgkrnl says which):
    // the first through AcquireHandleData and ReleaseHandleData, as
    // NVIDIA's does, the rest through GetHandleData.
    for (i = 0; i < a->NumAllocations; i++) {
        DXGKARGCB_GETHANDLEDATA g = {0};
        g.hObject = a->pOpenAllocation[i].hAllocation;
        g.Type = DXGK_HANDLE_ALLOCATION;
        if (i == 0) {
            DXGKARGCB_RELEASEHANDLEDATA r = {0};
            a->pOpenAllocation[i].hDeviceSpecificAllocation = d->k->Dxgk.DxgkCbAcquireHandleData(&g, &r.ReleaseHandle);
            r.Type = DXGK_HANDLE_ALLOCATION;
            d->k->Dxgk.DxgkCbReleaseHandleData(r);
        } else {
            a->pOpenAllocation[i].hDeviceSpecificAllocation = d->k->Dxgk.DxgkCbGetHandleData(&g);
        }
        if (!a->pOpenAllocation[i].hDeviceSpecificAllocation) return STATUS_INVALID_PARAMETER;
    }
    LOG("%u allocation(s) opened on device %p, the first is %p", a->NumAllocations, d, a->NumAllocations ? a->pOpenAllocation[0].hDeviceSpecificAllocation : NULL);
    return STATUS_SUCCESS;
}

static NTSTATUS CloseAllocation(HANDLE dev, const DXGKARG_CLOSEALLOCATION *a) {
    LOG("%u allocation(s) closed on device %p", a->NumAllocations, dev);
    return STATUS_SUCCESS;
}

// -----| devices and contexts |-----

static NTSTATUS CreateDevice(HANDLE ctx, DXGKARG_CREATEDEVICE *a) {
    K4DEV *d = (K4DEV *)ExAllocatePool2(POOL_FLAG_NON_PAGED, sizeof(K4DEV), TAG);
    if (!d) return STATUS_NO_MEMORY;
    d->k = (K4 *)ctx;
    a->hDevice = d;
    LOG("device %p (flags %x)", d, a->Flags.Value);
    return STATUS_SUCCESS;
}

static NTSTATUS DestroyDevice(HANDLE dev) {
    ExFreePoolWithTag(dev, TAG);
    return STATUS_SUCCESS;
}

static NTSTATUS CreateContext(HANDLE dev, DXGKARG_CREATECONTEXT *a) {
    K4CTX *c = (K4CTX *)ExAllocatePool2(POOL_FLAG_NON_PAGED, sizeof(K4CTX), TAG);
    if (!c) return STATUS_NO_MEMORY;
    c->k = ((K4DEV *)dev)->k;
    c->Node = a->NodeOrdinal;
    c->Mine = NULL;
    c->Va = 0;
    if (!a->Flags.SystemContext) {
        DXGKARGCB_CREATECONTEXTALLOCATION ca = {0};
        NTSTATUS st;
        ca.hAdapter = c->k->Dxgk.DeviceHandle;
        ca.hContext = a->hContext;  // dxgkrnl's, on the way in
        ca.hDriverAllocation = c;
        ca.Size = 64 << 10;
        ca.Alignment = 4096;
        ca.SupportedSegmentSet = 1 << (SEG_VRAM - 1);
        ca.EvictionSegmentSet = 0;
        ca.PreferredSegment.SegmentId0 = SEG_VRAM;
        st = c->k->Dxgk.DxgkCbCreateContextAllocation(&ca);
        LOG("context allocation -> %08x", st);
        if (!NT_SUCCESS(st)) { ExFreePoolWithTag(c, TAG); return st; }
        c->Mine = ca.hAllocation;
        if (a->Flags.VirtualAddressing) {
            DXGKARGCB_MAPCONTEXTALLOCATION m = {0};
            m.hAllocation = c->Mine;
            m.SizeInPages = 16;
            m.Protection.Value = 0;
            c->Va = c->k->Dxgk.DxgkCbMapContextAllocation(c->k->Dxgk.DeviceHandle, &m);
            LOG("context allocation mapped at %llx", c->Va);
        }
    }
    a->hContext = c;
    a->ContextInfo.DmaBufferSize = 64 << 10;
    a->ContextInfo.DmaBufferSegmentSet = 0;  // system memory
    a->ContextInfo.DmaBufferPrivateDataSize = 16 << 10;
    a->ContextInfo.AllocationListSize = 16;
    a->ContextInfo.PatchLocationListSize = 16;
    LOG("context %p on node %u (flags %x, %u bytes private data, first %08x)", c, a->NodeOrdinal, a->Flags.Value,
        a->PrivateDriverDataSize, a->pPrivateDriverData && a->PrivateDriverDataSize >= 4 ? *(ULONG *)a->pPrivateDriverData : 0);
    return STATUS_SUCCESS;
}

static NTSTATUS DestroyContext(HANDLE ctx) {
    K4CTX *c = (K4CTX *)ctx;
    if (c->Mine) LOG("context allocation destroyed -> %08x", c->k->Dxgk.DxgkCbDestroyContextAllocation(c->k->Dxgk.DeviceHandle, c->Mine));
    ExFreePoolWithTag(ctx, TAG);
    return STATUS_SUCCESS;
}

// -----| building and submitting |-----

// Append a command to the private data (and as many bytes to the DMA
// buffer, as a GPU's would grow): STATUS_GRAPHICS_INSUFFICIENT_DMA_BUFFER
// when either is full.
static NTSTATUS Emit(PVOID *dma, UINT *dmaSize, PVOID *priv, UINT *privSize, const K4CMD *c) {
    if (*privSize < sizeof *c || *dmaSize < sizeof *c) return STATUS_GRAPHICS_INSUFFICIENT_DMA_BUFFER;
    RtlCopyMemory(*priv, c, sizeof *c);
    RtlZeroMemory(*dma, sizeof *c);
    *priv = (PUCHAR)*priv + sizeof *c;
    *dma = (PUCHAR)*dma + sizeof *c;
    *privSize -= sizeof *c;
    *dmaSize -= sizeof *c;
    return STATUS_SUCCESS;
}

static void SegAddr(K4ADDR *x, UINT seg, LARGE_INTEGER addr, PMDL mdl, ULONG64 offset) {
    x->Segment = seg;
    x->Mdl = seg == 0 ? mdl : NULL;
    x->Offset = (seg == 0 ? 0 : (ULONG64)addr.QuadPart) + offset;
}

static NTSTATUS BuildPagingBuffer(HANDLE ctx, DXGKARG_BUILDPAGINGBUFFER *a) {
    K4CMD c;
    UNREFERENCED_PARAMETER(ctx);
    RtlZeroMemory(&c, sizeof c);
    c.Size = sizeof c;
    switch (a->Operation) {
    case DXGK_OPERATION_TRANSFER:
        c.Op = CMD_TRANSFER;
        SegAddr(&c.Transfer.Src, a->Transfer.Source.SegmentId, a->Transfer.Source.SegmentAddress, a->Transfer.Source.pMdl,
                a->Transfer.Source.SegmentId == 0 ? (ULONG64)a->Transfer.MdlOffset * PAGE_SIZE + a->Transfer.TransferOffset : a->Transfer.TransferOffset);
        SegAddr(&c.Transfer.Dst, a->Transfer.Destination.SegmentId, a->Transfer.Destination.SegmentAddress, a->Transfer.Destination.pMdl,
                a->Transfer.Destination.SegmentId == 0 ? (ULONG64)a->Transfer.MdlOffset * PAGE_SIZE + a->Transfer.TransferOffset : a->Transfer.TransferOffset);
        c.Transfer.Bytes = a->Transfer.TransferSize;
        break;
    case DXGK_OPERATION_FILL:
        c.Op = CMD_FILL;
        c.Fill.Dst.Segment = a->Fill.Destination.SegmentId;
        c.Fill.Dst.Offset = a->Fill.Destination.SegmentAddress.QuadPart;
        c.Fill.Bytes = a->Fill.FillSize;
        c.Fill.Pattern = a->Fill.FillPattern;
        break;
    case DXGK_OPERATION_MAP_APERTURE_SEGMENT:
        c.Op = CMD_MAP;
        c.Map.Page = a->MapApertureSegment.OffsetInPages;
        c.Map.Pages = a->MapApertureSegment.NumberOfPages;
        c.Map.Mdl = a->MapApertureSegment.pMdl;
        c.Map.MdlPage = a->MapApertureSegment.MdlOffset;
        break;
    case DXGK_OPERATION_UNMAP_APERTURE_SEGMENT:
        c.Op = CMD_UNMAP;
        c.Map.Page = a->UnmapApertureSegment.OffsetInPages;
        c.Map.Pages = a->UnmapApertureSegment.NumberOfPages;
        break;
    default:
        c.Op = CMD_NOP;  // discard, and what this GPU has none of
        break;
    }
    return Emit(&a->pDmaBuffer, &a->DmaSize, &a->pDmaBufferPrivateData, &a->DmaBufferPrivateDataSize, &c);
}

// A Blt from the source allocation to the destination (the allocation
// list's DXGK_PRESENT_SOURCE_INDEX and _DESTINATION_INDEX), a command per
// sub-rectangle: Patch fills in their addresses.
static NTSTATUS Present(HANDLE ctx, DXGKARG_PRESENT *a) {
    K4ALLOC *src, *dst;
    ULONG i, n;
    NTSTATUS st = STATUS_SUCCESS;
    UNREFERENCED_PARAMETER(ctx);
    if (!a->Flags.Blt) return STATUS_NOT_SUPPORTED;
    src = (K4ALLOC *)a->pAllocationList[DXGK_PRESENT_SOURCE_INDEX].hDeviceSpecificAllocation;
    dst = (K4ALLOC *)a->pAllocationList[DXGK_PRESENT_DESTINATION_INDEX].hDeviceSpecificAllocation;
    if (!src || !dst) return STATUS_INVALID_PARAMETER;
    n = a->SubRectCnt ? a->SubRectCnt : 1;
    for (i = a->MultipassOffset; i < n; i++) {
        K4CMD c;
        RECT d = a->SubRectCnt ? a->pDstSubRects[i] : a->DstRect;
        RtlZeroMemory(&c, sizeof c);
        c.Size = sizeof c;
        c.Op = CMD_BLT;
        c.Blt.SrcIndex = DXGK_PRESENT_SOURCE_INDEX;
        c.Blt.DstIndex = DXGK_PRESENT_DESTINATION_INDEX;
        c.Blt.SrcPitch = src->D.Pitch;
        c.Blt.DstPitch = dst->D.Pitch;
        c.Blt.DstRect = d;
        // The source moves with the destination (no stretching).
        c.Blt.SrcRect.left = a->SrcRect.left + (d.left - a->DstRect.left);
        c.Blt.SrcRect.top = a->SrcRect.top + (d.top - a->DstRect.top);
        c.Blt.SrcRect.right = c.Blt.SrcRect.left + (d.right - d.left);
        c.Blt.SrcRect.bottom = c.Blt.SrcRect.top + (d.bottom - d.top);
        st = Emit(&a->pDmaBuffer, &a->DmaSize, &a->pDmaBufferPrivateData, &a->DmaBufferPrivateDataSize, &c);
        if (!NT_SUCCESS(st)) {
            a->MultipassOffset = i;  // the rest in another DMA buffer
            return st;
        }
    }
    return STATUS_SUCCESS;
}

// The blits' allocations: their segments and addresses now.
static NTSTATUS Patch(HANDLE ctx, const DXGKARG_PATCH *a) {
    PUCHAR p = (PUCHAR)a->pDmaBufferPrivateData + a->DmaBufferPrivateDataSubmissionStartOffset;
    PUCHAR end = (PUCHAR)a->pDmaBufferPrivateData + a->DmaBufferPrivateDataSubmissionEndOffset;
    UNREFERENCED_PARAMETER(ctx);
    for (; p + sizeof(K4CMD) <= end; p += sizeof(K4CMD)) {
        K4CMD *c = (K4CMD *)p;
        if (c->Op != CMD_BLT) continue;
        if (c->Blt.SrcIndex >= a->AllocationListSize || c->Blt.DstIndex >= a->AllocationListSize) return STATUS_INVALID_PARAMETER;
        c->Blt.Src.Segment = a->pAllocationList[c->Blt.SrcIndex].SegmentId;
        c->Blt.Src.Offset = a->pAllocationList[c->Blt.SrcIndex].PhysicalAddress.QuadPart;
        c->Blt.Dst.Segment = a->pAllocationList[c->Blt.DstIndex].SegmentId;
        c->Blt.Dst.Offset = a->pAllocationList[c->Blt.DstIndex].PhysicalAddress.QuadPart;
    }
    return STATUS_SUCCESS;
}

// The submission's commands (copied: the buffers go back to dxgkrnl) and
// its fence, for the engine.
static NTSTATUS SubmitCommand(HANDLE ctx, const DXGKARG_SUBMITCOMMAND *a) {
    K4 *k = (K4 *)ctx;
    ULONG bytes = a->DmaBufferPrivateDataSubmissionEndOffset - a->DmaBufferPrivateDataSubmissionStartOffset;
    ULONG count = bytes / sizeof(K4CMD);
    K4JOB job;
    KIRQL old;
    job.Fence = a->SubmissionFenceId;
    job.Count = count;
    job.Cmds = NULL;
    if (count) {
        job.Cmds = (K4CMD *)ExAllocatePool2(POOL_FLAG_NON_PAGED, count * sizeof(K4CMD), TAG);
        if (!job.Cmds) return STATUS_NO_MEMORY;
        RtlCopyMemory(job.Cmds, (PUCHAR)a->pDmaBufferPrivateData + a->DmaBufferPrivateDataSubmissionStartOffset, count * sizeof(K4CMD));
    }
    KeAcquireSpinLock(&k->Lock, &old);
    if (k->Tail - k->Head >= QUEUE) {
        KeReleaseSpinLock(&k->Lock, old);
        if (job.Cmds) ExFreePoolWithTag(job.Cmds, TAG);
        LOG("submission %u: the queue is full", a->SubmissionFenceId);
        return STATUS_UNSUCCESSFUL;
    }
    k->Jobs[k->Tail % QUEUE] = job;
    k->Tail++;
    k->Submits++;
    KeReleaseSpinLock(&k->Lock, old);
    if (k->Submits <= 3 || k->Submits % 200 == 0)
        LOG("submission %u: fence %u, %u command(s)", k->Submits, a->SubmissionFenceId, count);
    KeInsertQueueDpc(&k->Engine, NULL, NULL);
    return STATUS_SUCCESS;
}

static NTSTATUS PreemptCommand(HANDLE ctx, const DXGKARG_PREEMPTCOMMAND *a) {
    UNREFERENCED_PARAMETER(ctx); UNREFERENCED_PARAMETER(a);
    return STATUS_SUCCESS;
}

static NTSTATUS QueryCurrentFence(HANDLE ctx, DXGKARG_QUERYCURRENTFENCE *a) {
    a->CurrentFence = ((K4 *)ctx)->Completed;
    return STATUS_SUCCESS;
}

static NTSTATUS ResetFromTimeout(HANDLE ctx) { UNREFERENCED_PARAMETER(ctx); return STATUS_SUCCESS; }
static NTSTATUS RestartFromTimeout(HANDLE ctx) { UNREFERENCED_PARAMETER(ctx); return STATUS_SUCCESS; }

static NTSTATUS ControlInterrupt(HANDLE ctx, const DXGK_INTERRUPT_TYPE type, BOOLEAN enable) {
    UNREFERENCED_PARAMETER(ctx); UNREFERENCED_PARAMETER(type); UNREFERENCED_PARAMETER(enable);
    return STATUS_SUCCESS;
}

// A private escape (W5a's D3DKMTEscape test): { in, out } -> out = in
// with its bytes reversed, from a driver that saw no device.
static NTSTATUS Escape(HANDLE ctx, const DXGKARG_ESCAPE *a) {
    ULONG *d = (ULONG *)a->pPrivateDriverData;
    if (!d || a->PrivateDriverDataSize < 8) return STATUS_INVALID_PARAMETER;
    // A program's device and context (W5b) are K4's own.
    if (a->hDevice && ((K4DEV *)a->hDevice)->k != (K4 *)ctx) return STATUS_INVALID_PARAMETER;
    if (a->hContext && ((K4CTX *)a->hContext)->k != (K4 *)ctx) return STATUS_INVALID_PARAMETER;
    if (d[0] == 0x4B35) {
        // Stuck on purpose for 10 s at PASSIVE_LEVEL, as a driver waiting
        // for its hardware: VEILOS samples where a stuck call is (W5b).
        ULONG i;
        LOG("escape 4b35: busy for 10 s");
        for (i = 0; i < 10000; i++) KeStallExecutionProcessor(1000);
        d[1] = 10;
        return STATUS_SUCCESS;
    }
    d[1] = RtlUlongByteSwap(d[0]);
    LOG("escape %08x -> %08x (device %p, context %p)", d[0], d[1], a->hDevice, a->hContext);
    return STATUS_SUCCESS;
}

static NTSTATUS CollectDbgInfo(HANDLE ctx, const DXGKARG_COLLECTDBGINFO *a) {
    UNREFERENCED_PARAMETER(ctx); UNREFERENCED_PARAMETER(a);
    return STATUS_SUCCESS;
}

// -----| scan-out |-----

// The primary: bochs shows the framebuffer from a row (its Y offset).
static NTSTATUS SetVidPnSourceAddress(HANDLE ctx, const DXGKARG_SETVIDPNSOURCEADDRESS *a) {
    K4 *k = (K4 *)ctx;
    ULONG64 address = (ULONG64)a->PrimaryAddress.QuadPart;
    if (a->PrimarySegment != SEG_VRAM || address % k->Post.Pitch || address + (ULONG64)k->Post.Pitch * k->Post.Height > k->FbSize) {
        LOG("scan-out: segment %u address %llx isn't a row of the framebuffer", a->PrimarySegment, address);
        return STATUS_INVALID_PARAMETER;
    }
    k->ScanOut = (ULONG)address;
    WRITE_PORT_USHORT((PUSHORT)0x1CE, 9);  // VBE_DISPI_INDEX_Y_OFFSET
    WRITE_PORT_USHORT((PUSHORT)0x1CF, (USHORT)(address / k->Post.Pitch));
    LOG("scan-out: allocation %p at framebuffer offset %llx (row %llu), context count %u%s", a->hAllocation, address,
        address / k->Post.Pitch, a->ContextCount, a->Flags.ModeChange ? ", mode change" : "");
    return STATUS_SUCCESS;
}

static NTSTATUS SetPointerPosition(HANDLE ctx, const DXGKARG_SETPOINTERPOSITION *a) {
    UNREFERENCED_PARAMETER(ctx); UNREFERENCED_PARAMETER(a);
    return STATUS_NOT_SUPPORTED;
}

static NTSTATUS SetPointerShape(HANDLE ctx, const DXGKARG_SETPOINTERSHAPE *a) {
    UNREFERENCED_PARAMETER(ctx); UNREFERENCED_PARAMETER(a);
    return STATUS_NOT_SUPPORTED;
}

static NTSTATUS GetScanLine(HANDLE ctx, DXGKARG_GETSCANLINE *a) {
    UNREFERENCED_PARAMETER(ctx); UNREFERENCED_PARAMETER(a);
    return STATUS_NOT_SUPPORTED;
}

// -----| children, the monitor and the VidPN (as K3's) |-----

// -----| children and the monitor |-----

static NTSTATUS QueryChildRelations(PVOID ctx, PDXGK_CHILD_DESCRIPTOR rel, ULONG size) {
    UNREFERENCED_PARAMETER(ctx);
    if (size < 2 * sizeof(DXGK_CHILD_DESCRIPTOR)) return STATUS_BUFFER_TOO_SMALL;
    rel[0].ChildDeviceType = TypeVideoOutput;
    rel[0].ChildCapabilities.HpdAwareness = HpdAwarenessAlwaysConnected;
    rel[0].ChildCapabilities.Type.VideoOutput.InterfaceTechnology = D3DKMDT_VOT_INTERNAL;
    rel[0].ChildCapabilities.Type.VideoOutput.MonitorOrientationAwareness = D3DKMDT_MOA_NONE;
    rel[0].ChildCapabilities.Type.VideoOutput.SupportsSdtvModes = FALSE;
    rel[0].AcpiUid = 0;
    rel[0].ChildUid = 0;
    return STATUS_SUCCESS;
}

static NTSTATUS QueryChildStatus(PVOID ctx, PDXGK_CHILD_STATUS cs, BOOLEAN nondestructive) {
    UNREFERENCED_PARAMETER(ctx); UNREFERENCED_PARAMETER(nondestructive);
    if (cs->ChildUid != 0) return STATUS_INVALID_PARAMETER;
    if (cs->Type == StatusConnection) cs->HotPlug.Connected = TRUE;
    return STATUS_SUCCESS;
}

static NTSTATUS QueryDeviceDescriptor(PVOID ctx, ULONG uid, PDXGK_DEVICE_DESCRIPTOR d) {
    K4 *k = (K4 *)ctx;
    if (uid != 0) return STATUS_INVALID_PARAMETER;
    if (d->DescriptorOffset >= 128) return STATUS_MONITOR_NO_MORE_DESCRIPTOR_DATA;
    RtlCopyMemory(d->DescriptorBuffer, k->Edid + d->DescriptorOffset, min(d->DescriptorLength, 128 - d->DescriptorOffset));
    return STATUS_SUCCESS;
}

static NTSTATUS RecommendMonitorModes(HANDLE ctx, const DXGKARG_RECOMMENDMONITORMODES *a) {
    K4 *k = (K4 *)ctx;
    D3DKMDT_MONITOR_SOURCE_MODE *m = NULL;
    NTSTATUS st = a->pMonitorSourceModeSetInterface->pfnCreateNewModeInfo(a->hMonitorSourceModeSet, &m);
    if (!NT_SUCCESS(st)) return st;
    m->VideoSignalInfo.VideoStandard = D3DKMDT_VSS_OTHER;
    m->VideoSignalInfo.TotalSize.cx = m->VideoSignalInfo.ActiveSize.cx = k->Post.Width;
    m->VideoSignalInfo.TotalSize.cy = m->VideoSignalInfo.ActiveSize.cy = k->Post.Height;
    m->VideoSignalInfo.VSyncFreq.Numerator = 60;
    m->VideoSignalInfo.VSyncFreq.Denominator = 1;
    m->VideoSignalInfo.HSyncFreq.Numerator = 60 * k->Post.Height;
    m->VideoSignalInfo.HSyncFreq.Denominator = 1;
    m->VideoSignalInfo.PixelRate = 60 * k->Post.Width * k->Post.Height;
    m->VideoSignalInfo.ScanLineOrdering = D3DDDI_VSSLO_PROGRESSIVE;
    m->ColorBasis = D3DKMDT_CB_SRGB;
    m->ColorCoeffDynamicRanges.FirstChannel = m->ColorCoeffDynamicRanges.SecondChannel = m->ColorCoeffDynamicRanges.ThirdChannel = 8;
    m->Origin = D3DKMDT_MCO_DRIVER;
    m->Preference = D3DKMDT_MP_NOTPREFERRED;
    st = a->pMonitorSourceModeSetInterface->pfnAddMode(a->hMonitorSourceModeSet, m);
    if (!NT_SUCCESS(st)) a->pMonitorSourceModeSetInterface->pfnReleaseModeInfo(a->hMonitorSourceModeSet, m);
    LOG("recommended monitor mode %ux%u: %08x", k->Post.Width, k->Post.Height, st);
    return STATUS_SUCCESS;
}

// -----| VidPN |-----

static const DXGK_VIDPN_INTERFACE *VidPn(K4 *k, D3DKMDT_HVIDPN h) {
    const DXGK_VIDPN_INTERFACE *v = NULL;
    if (!NT_SUCCESS(k->Dxgk.DxgkCbQueryVidPnInterface(h, DXGK_VIDPN_INTERFACE_VERSION_V1, &v))) return NULL;
    return v;
}

// Whether the pinned source mode (if any) of `src` is the POST mode.
static BOOLEAN SourceOk(K4 *k, const DXGK_VIDPN_INTERFACE *v, D3DKMDT_HVIDPN h, D3DDDI_VIDEO_PRESENT_SOURCE_ID src) {
    D3DKMDT_HVIDPNSOURCEMODESET set;
    const DXGK_VIDPNSOURCEMODESET_INTERFACE *si;
    const D3DKMDT_VIDPN_SOURCE_MODE *pinned = NULL;
    BOOLEAN ok = TRUE;
    if (!NT_SUCCESS(v->pfnAcquireSourceModeSet(h, src, &set, &si))) return FALSE;
    if (NT_SUCCESS(si->pfnAcquirePinnedModeInfo(set, &pinned)) && pinned) {
        ok = pinned->Type == D3DKMDT_RMT_GRAPHICS && pinned->Format.Graphics.PrimSurfSize.cx == k->Post.Width &&
             pinned->Format.Graphics.PrimSurfSize.cy == k->Post.Height;
        si->pfnReleaseModeInfo(set, pinned);
    }
    v->pfnReleaseSourceModeSet(h, set);
    return ok;
}

static NTSTATUS IsSupportedVidPn(HANDLE ctx, DXGKARG_ISSUPPORTEDVIDPN *a) {
    K4 *k = (K4 *)ctx;
    const DXGK_VIDPN_INTERFACE *v = VidPn(k, a->hDesiredVidPn);
    D3DKMDT_HVIDPNTOPOLOGY topo;
    const DXGK_VIDPNTOPOLOGY_INTERFACE *ti;
    SIZE_T n = 0;
    a->IsVidPnSupported = FALSE;
    if (!v || !NT_SUCCESS(v->pfnGetTopology(a->hDesiredVidPn, &topo, &ti))) return STATUS_SUCCESS;
    if (!NT_SUCCESS(ti->pfnGetNumPaths(topo, &n))) return STATUS_SUCCESS;
    // One output at most, from source 0, showing the POST mode.
    if (n == 0) {
        a->IsVidPnSupported = TRUE;
    } else if (n == 1) {
        D3DDDI_VIDEO_PRESENT_TARGET_ID t = 0;
        a->IsVidPnSupported = NT_SUCCESS(ti->pfnEnumPathTargetsFromSource(topo, 0, 0, &t)) && t == 0 && SourceOk(k, v, a->hDesiredVidPn, 0);
    }
    return STATUS_SUCCESS;
}

static NTSTATUS AddSourceMode(K4 *k, const DXGK_VIDPN_INTERFACE *v, D3DKMDT_HVIDPN h) {
    D3DKMDT_HVIDPNSOURCEMODESET set;
    const DXGK_VIDPNSOURCEMODESET_INTERFACE *si;
    D3DKMDT_VIDPN_SOURCE_MODE *m = NULL;
    NTSTATUS st = v->pfnCreateNewSourceModeSet(h, 0, &set, &si);
    if (!NT_SUCCESS(st)) return st;
    st = si->pfnCreateNewModeInfo(set, &m);
    if (NT_SUCCESS(st)) {
        m->Type = D3DKMDT_RMT_GRAPHICS;
        m->Format.Graphics.PrimSurfSize.cx = m->Format.Graphics.VisibleRegionSize.cx = k->Post.Width;
        m->Format.Graphics.PrimSurfSize.cy = m->Format.Graphics.VisibleRegionSize.cy = k->Post.Height;
        m->Format.Graphics.Stride = k->Post.Pitch;
        m->Format.Graphics.PixelFormat = D3DDDIFMT_A8R8G8B8;
        m->Format.Graphics.ColorBasis = D3DKMDT_CB_SCRGB;
        m->Format.Graphics.PixelValueAccessMode = D3DKMDT_PVAM_DIRECT;
        st = si->pfnAddMode(set, m);
        if (!NT_SUCCESS(st)) si->pfnReleaseModeInfo(set, m);
    }
    if (NT_SUCCESS(st)) st = v->pfnAssignSourceModeSet(h, 0, set);
    if (!NT_SUCCESS(st)) v->pfnReleaseSourceModeSet(h, set);
    return st;
}

static NTSTATUS AddTargetMode(K4 *k, const DXGK_VIDPN_INTERFACE *v, D3DKMDT_HVIDPN h) {
    D3DKMDT_HVIDPNTARGETMODESET set;
    const DXGK_VIDPNTARGETMODESET_INTERFACE *ti;
    D3DKMDT_VIDPN_TARGET_MODE *m = NULL;
    NTSTATUS st = v->pfnCreateNewTargetModeSet(h, 0, &set, &ti);
    if (!NT_SUCCESS(st)) return st;
    st = ti->pfnCreateNewModeInfo(set, &m);
    if (NT_SUCCESS(st)) {
        m->VideoSignalInfo.VideoStandard = D3DKMDT_VSS_OTHER;
        m->VideoSignalInfo.TotalSize.cx = m->VideoSignalInfo.ActiveSize.cx = k->Post.Width;
        m->VideoSignalInfo.TotalSize.cy = m->VideoSignalInfo.ActiveSize.cy = k->Post.Height;
        m->VideoSignalInfo.VSyncFreq.Numerator = D3DKMDT_FREQUENCY_NOTSPECIFIED;
        m->VideoSignalInfo.VSyncFreq.Denominator = D3DKMDT_FREQUENCY_NOTSPECIFIED;
        m->VideoSignalInfo.HSyncFreq.Numerator = D3DKMDT_FREQUENCY_NOTSPECIFIED;
        m->VideoSignalInfo.HSyncFreq.Denominator = D3DKMDT_FREQUENCY_NOTSPECIFIED;
        m->VideoSignalInfo.PixelRate = D3DKMDT_FREQUENCY_NOTSPECIFIED;
        m->VideoSignalInfo.ScanLineOrdering = D3DDDI_VSSLO_PROGRESSIVE;
        m->Preference = D3DKMDT_MP_PREFERRED;
        st = ti->pfnAddMode(set, m);
        if (!NT_SUCCESS(st)) ti->pfnReleaseModeInfo(set, m);
    }
    if (NT_SUCCESS(st)) st = v->pfnAssignTargetModeSet(h, 0, set);
    if (!NT_SUCCESS(st)) v->pfnReleaseTargetModeSet(h, set);
    return st;
}

static NTSTATUS EnumVidPnCofuncModality(HANDLE ctx, const DXGKARG_ENUMVIDPNCOFUNCMODALITY *a) {
    K4 *k = (K4 *)ctx;
    const DXGK_VIDPN_INTERFACE *v = VidPn(k, a->hConstrainingVidPn);
    D3DKMDT_HVIDPNTOPOLOGY topo;
    const DXGK_VIDPNTOPOLOGY_INTERFACE *ti;
    const D3DKMDT_VIDPN_PRESENT_PATH *path = NULL;
    NTSTATUS st;
    if (!v) return STATUS_INVALID_PARAMETER;
    st = v->pfnGetTopology(a->hConstrainingVidPn, &topo, &ti);
    if (!NT_SUCCESS(st)) return st;
    st = ti->pfnAcquireFirstPathInfo(topo, &path);
    if (st == STATUS_GRAPHICS_DATASET_IS_EMPTY) return STATUS_SUCCESS;
    if (!NT_SUCCESS(st)) return st;
    // Sources and targets: the POST mode, unless one is pinned already.
    {
        D3DKMDT_HVIDPNSOURCEMODESET ss;
        const DXGK_VIDPNSOURCEMODESET_INTERFACE *si;
        const D3DKMDT_VIDPN_SOURCE_MODE *pinned = NULL;
        if (NT_SUCCESS(v->pfnAcquireSourceModeSet(a->hConstrainingVidPn, path->VidPnSourceId, &ss, &si))) {
            si->pfnAcquirePinnedModeInfo(ss, &pinned);
            if (pinned) si->pfnReleaseModeInfo(ss, pinned);
            v->pfnReleaseSourceModeSet(a->hConstrainingVidPn, ss);
            if (!pinned) st = AddSourceMode(k, v, a->hConstrainingVidPn);
        }
    }
    if (NT_SUCCESS(st)) {
        D3DKMDT_HVIDPNTARGETMODESET ts;
        const DXGK_VIDPNTARGETMODESET_INTERFACE *tsi;
        const D3DKMDT_VIDPN_TARGET_MODE *pinned = NULL;
        if (NT_SUCCESS(v->pfnAcquireTargetModeSet(a->hConstrainingVidPn, path->VidPnTargetId, &ts, &tsi))) {
            tsi->pfnAcquirePinnedModeInfo(ts, &pinned);
            if (pinned) tsi->pfnReleaseModeInfo(ts, pinned);
            v->pfnReleaseTargetModeSet(a->hConstrainingVidPn, ts);
            if (!pinned) st = AddTargetMode(k, v, a->hConstrainingVidPn);
        }
    }
    // Only identity scaling and rotation.
    if (NT_SUCCESS(st)) {
        D3DKMDT_VIDPN_PRESENT_PATH p = *path;
        RtlZeroMemory(&p.ContentTransformation.ScalingSupport, sizeof p.ContentTransformation.ScalingSupport);
        RtlZeroMemory(&p.ContentTransformation.RotationSupport, sizeof p.ContentTransformation.RotationSupport);
        p.ContentTransformation.ScalingSupport.Identity = 1;
        p.ContentTransformation.RotationSupport.Identity = 1;
        st = ti->pfnUpdatePathSupportInfo(topo, &p);
    }
    ti->pfnReleasePathInfo(topo, path);
    LOG("cofunctional modes (pivot %u): %08x", a->EnumPivotType, st);
    return st;
}

static NTSTATUS CommitVidPn(HANDLE ctx, const DXGKARG_COMMITVIDPN *a) {
    K4 *k = (K4 *)ctx;
    const DXGK_VIDPN_INTERFACE *v = VidPn(k, a->hFunctionalVidPn);
    D3DKMDT_HVIDPNSOURCEMODESET set;
    const DXGK_VIDPNSOURCEMODESET_INTERFACE *si;
    const D3DKMDT_VIDPN_SOURCE_MODE *pinned = NULL;
    NTSTATUS st;
    if (!v) return STATUS_INVALID_PARAMETER;
    st = v->pfnAcquireSourceModeSet(a->hFunctionalVidPn, 0, &set, &si);
    if (!NT_SUCCESS(st)) return st;
    si->pfnAcquirePinnedModeInfo(set, &pinned);
    if (pinned) {
        k->Committed = pinned->Format.Graphics.PrimSurfSize.cx == k->Post.Width && pinned->Format.Graphics.PrimSurfSize.cy == k->Post.Height;
        LOG("committed %ux%u (%s)", pinned->Format.Graphics.PrimSurfSize.cx, pinned->Format.Graphics.PrimSurfSize.cy,
            k->Committed ? "the POST mode" : "NOT the POST mode");
        si->pfnReleaseModeInfo(set, pinned);
    } else {
        k->Committed = FALSE;
        LOG("committed: no mode (display off)%s", "");
    }
    v->pfnReleaseSourceModeSet(a->hFunctionalVidPn, set);
    return k->Committed || !pinned ? STATUS_SUCCESS : STATUS_GRAPHICS_INVALID_VIDPN;
}

static NTSTATUS SetVidPnSourceVisibility(HANDLE ctx, const DXGKARG_SETVIDPNSOURCEVISIBILITY *a) {
    K4 *k = (K4 *)ctx;
    k->Visible = a->Visible;
    if (!a->Visible && k->Fb) RtlZeroMemory(k->Fb, k->Post.Pitch * k->Post.Height);
    LOG("source %u %s", a->VidPnSourceId, a->Visible ? "visible" : "hidden");
    return STATUS_SUCCESS;
}

static NTSTATUS UpdateActiveVidPnPresentPath(HANDLE ctx, const DXGKARG_UPDATEACTIVEVIDPNPRESENTPATH *a) {
    UNREFERENCED_PARAMETER(ctx); UNREFERENCED_PARAMETER(a);
    return STATUS_SUCCESS;
}

static NTSTATUS QueryVidPnHWCapability(HANDLE ctx, DXGKARG_QUERYVIDPNHWCAPABILITY *a) {
    UNREFERENCED_PARAMETER(ctx);
    RtlZeroMemory(&a->VidPnHWCaps, sizeof a->VidPnHWCaps);
    return STATUS_SUCCESS;
}

NTSTATUS DriverEntry(PDRIVER_OBJECT drv, PUNICODE_STRING reg) {
    DRIVER_INITIALIZATION_DATA init;
    NTSTATUS st;
    RtlZeroMemory(&init, sizeof init);
    init.Version = DXGKDDI_INTERFACE_VERSION_WDDM1_3;
    init.DxgkDdiAddDevice = AddDevice;
    init.DxgkDdiStartDevice = StartDevice;
    init.DxgkDdiStopDevice = StopDevice;
    init.DxgkDdiRemoveDevice = RemoveDevice;
    init.DxgkDdiDispatchIoRequest = DispatchIoRequest;
    init.DxgkDdiInterruptRoutine = InterruptRoutine;
    init.DxgkDdiDpcRoutine = DpcRoutine;
    init.DxgkDdiQueryChildRelations = QueryChildRelations;
    init.DxgkDdiQueryChildStatus = QueryChildStatus;
    init.DxgkDdiQueryDeviceDescriptor = QueryDeviceDescriptor;
    init.DxgkDdiSetPowerState = SetPowerState;
    init.DxgkDdiResetDevice = ResetDevice;
    init.DxgkDdiUnload = Unload;
    init.DxgkDdiQueryInterface = QueryInterface;
    init.DxgkDdiQueryAdapterInfo = QueryAdapterInfo;
    init.DxgkDdiCreateDevice = CreateDevice;
    init.DxgkDdiCreateAllocation = CreateAllocation;
    init.DxgkDdiDestroyAllocation = DestroyAllocation;
    init.DxgkDdiDescribeAllocation = DescribeAllocation;
    init.DxgkDdiGetStandardAllocationDriverData = GetStandardAllocationDriverData;
    init.DxgkDdiPatch = Patch;
    init.DxgkDdiSubmitCommand = SubmitCommand;
    init.DxgkDdiPreemptCommand = PreemptCommand;
    init.DxgkDdiBuildPagingBuffer = BuildPagingBuffer;
    init.DxgkDdiSetPointerPosition = SetPointerPosition;
    init.DxgkDdiSetPointerShape = SetPointerShape;
    init.DxgkDdiResetFromTimeout = ResetFromTimeout;
    init.DxgkDdiRestartFromTimeout = RestartFromTimeout;
    init.DxgkDdiEscape = Escape;
    init.DxgkDdiCollectDbgInfo = CollectDbgInfo;
    init.DxgkDdiQueryCurrentFence = QueryCurrentFence;
    init.DxgkDdiIsSupportedVidPn = IsSupportedVidPn;
    init.DxgkDdiEnumVidPnCofuncModality = EnumVidPnCofuncModality;
    init.DxgkDdiSetVidPnSourceAddress = SetVidPnSourceAddress;
    init.DxgkDdiSetVidPnSourceVisibility = SetVidPnSourceVisibility;
    init.DxgkDdiCommitVidPn = CommitVidPn;
    init.DxgkDdiUpdateActiveVidPnPresentPath = UpdateActiveVidPnPresentPath;
    init.DxgkDdiRecommendMonitorModes = RecommendMonitorModes;
    init.DxgkDdiGetScanLine = GetScanLine;
    init.DxgkDdiControlInterrupt = ControlInterrupt;
    init.DxgkDdiDestroyDevice = DestroyDevice;
    init.DxgkDdiOpenAllocation = OpenAllocation;
    init.DxgkDdiCloseAllocation = CloseAllocation;
    init.DxgkDdiPresent = Present;
    init.DxgkDdiCreateContext = CreateContext;
    init.DxgkDdiDestroyContext = DestroyContext;
    init.DxgkDdiQueryVidPnHWCapability = QueryVidPnHWCapability;
    init.DxgkDdiStopDeviceAndReleasePostDisplayOwnership = StopAndRelease;
    st = DxgkInitialize(drv, reg, &init);
    LOG("DxgkInitialize: %08x (DDI version %x)", st, init.Version);
    return st;
}
