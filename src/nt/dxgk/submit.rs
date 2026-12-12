// VEILOS: programs' command buffers to the GPU (W5b, GpuMmu)
//
// D3DKMTSubmitCommand: the user-mode driver built a command buffer in an
// allocation it mapped in its GPU address space (procmmu.rs writes the
// tables), and VidSch hands it to the kernel driver for each of the
// program's contexts named: DxgkDdiSubmitCommandVirtual, with the next
// submission fence of the context's node. The driver reports the fence
// done from its interrupt routine (DXGK_INTERRUPT_DMA_COMPLETED, counted
// per node in cb.rs).
//
// There's no scheduler yet: a buffer goes to the driver at once, in the
// program's call, one submission at a time on the adapter (shared with the
// present engine's, gpu::SUBMIT). While submission is new, each one waits
// up to WAIT_MS for its fence and logs whether it came back, and which
// interrupts the driver reported meanwhile (a page fault shows there).
//
// D3DKMT_SUBMITCOMMAND (0x180, MSVC against the WDK): Commands 0,
// CommandLength 8, Flags 0xC, PresentHistoryToken 0x10,
// BroadcastContextCount 0x18, BroadcastContext[64] 0x1C,
// pPrivateDriverData 0x120, PrivateDriverDataSize 0x128, NumPrimaries
// 0x12C, WrittenPrimaries[16] 0x130, NumHistoryBuffers 0x170,
// HistoryBufferArray 0x178.
// DXGKARG_SUBMITCOMMANDVIRTUAL (0x40): hContext 0, DmaBufferVirtualAddress
// 8, DmaBufferSize 0x10, pDmaBufferPrivateData 0x18,
// DmaBufferPrivateDataSize 0x20, DmaBufferUmdPrivateDataSize 0x24,
// SubmissionFenceId 0x28, VidPnSourceId 0x2C, FlipInterval 0x30, Flags
// 0x34, EngineOrdinal 0x38, NodeOrdinal 0x3C.

use alloc::{format, string::String, vec, vec::Vec};
use spin::Mutex;

use super::kmt::{read_args, u32_at, u64_at, MAX_PRIVATE};
use super::{note, wr, Ddi};
use crate::nt::ntos;
use nt_abi::{status, NtStatus};

const DDI_SUBMIT_COMMAND_VIRTUAL: Ddi = Ddi(0, 0x2D0);
const MAX_BROADCAST: usize = 64;
/// How long a submission waits for its fence while submission is new.
const WAIT_MS: u64 = 1000;

/// The last fence given out per (adapter, node).
static NEXT: Mutex<Vec<(usize, u32, u32)>> = Mutex::new(Vec::new());

/// The next fence on `node`: programs' and the present engine's alike.
pub(super) fn next_fence(id: usize, node: u32) -> u32 {
    let mut list = NEXT.lock();
    let done = super::gpu::node_fence_done(id, node);
    let slot = match list.iter().position(|e| e.0 == id && e.1 == node) {
        Some(i) => i,
        None => {
            list.push((id, node, done));
            list.len() - 1
        }
    };
    let f = list[slot].2.wrapping_add(1).max(1);
    list[slot].2 = f;
    f
}

/// What the driver's interrupts reported, by DXGK_INTERRUPT_TYPE.
fn notify_counts(id: usize) -> [u64; 16] {
    let mut out = [0u64; 16];
    if let Some(f) = super::with_adapter(id, |a| a.fast).and_then(|f| super::fast_of(f as u64)) {
        for (i, c) in f.notify_types.iter().enumerate() {
            out[i] = c.load(core::sync::atomic::Ordering::Relaxed);
        }
    }
    out
}

/// D3DKMTSubmitCommand.
pub(super) fn submit_command(pid: u32, p: u64) -> NtStatus {
    let Some(a) = read_args(p, 0x180) else { return status::ACCESS_VIOLATION };
    let (commands, length, flags, count) = (u64_at(&a, 0), u32_at(&a, 8), u32_at(&a, 0xC), u32_at(&a, 0x18) as usize);
    let (private, private_size) = (u64_at(&a, 0x120), u32_at(&a, 0x128) as usize);
    if count == 0 || count > MAX_BROADCAST || length == 0 || private_size > MAX_PRIVATE {
        return status::INVALID_PARAMETER;
    }
    let umd = if private_size == 0 {
        Vec::new()
    } else {
        match read_args(private, private_size) {
            Some(v) => v,
            None => return status::ACCESS_VIOLATION,
        }
    };
    // Every context first, so a bad one submits nothing.
    let mut targets = Vec::with_capacity(count);
    for i in 0..count {
        let h = u32_at(&a, 0x1C + i * 4);
        match super::kmt::context_info(pid, h) {
            Some(c) => targets.push((h, c)),
            None => return status::INVALID_HANDLE,
        }
    }
    for (handle, (id, context, node, kmd_private)) in targets {
        if !super::procmmu::enabled(id) {
            note(id, format!("context {:#x}: a submission, but programs' submissions need GpuMmu page tables (not this adapter)", handle));
            return STATUS_NOT_SUPPORTED;
        }
        // The driver's private data: its size from DxgkDdiCreateContext,
        // the user-mode driver's part at the start.
        let mut data = vec![0u8; (kmd_private as usize).max(umd.len())];
        data[..umd.len()].copy_from_slice(&umd);
        // The context's memory dxgkrnl maps, before it first runs.
        if let Some((dxgk_context, dxgk_device)) = super::kmt::context_handles(pid, handle) {
            super::ctxalloc::init_for_context(id, dxgk_device, dxgk_context);
        }
        let before = notify_counts(id);
        let traced = crate::nt::ntos::calltrace::seq();
        // One submission with the private data size given; `private_len`
        // is what DmaBufferPrivateDataSize says.
        let attempt = |private_len: u32, data: &mut Vec<u8>| -> Result<(NtStatus, u32), String> {
            let _one = super::gpu::SUBMIT.lock();
            let fence = next_fence(id, node);
            let mut v = [0u8; 0x40];
            unsafe {
                let q = v.as_mut_ptr();
                wr::<u64>(q, 0, context);
                wr::<u64>(q, 8, commands);
                wr::<u32>(q, 0x10, length);
                wr::<u64>(q, 0x18, data.as_mut_ptr() as u64);
                wr::<u32>(q, 0x20, private_len);
                wr::<u32>(q, 0x24, umd.len() as u32);
                wr::<u32>(q, 0x28, fence);
                wr::<u32>(q, 0x34, (flags & 1) << 3); // NullRendering
                wr::<u32>(q, 0x3C, node);
            }
            ntos::with_kernel_gs(|| super::gpu::call(id, DDI_SUBMIT_COMMAND_VIRTUAL, None, v.as_mut_ptr())).map(|st| (st, fence))
        };
        let (mut st, mut fence) = match attempt(data.len() as u32, &mut data) {
            Ok(v) => v,
            Err(why) => {
                note(id, format!("context {:#x}: {}", handle, why));
                return STATUS_NOT_SUPPORTED;
            }
        };
        // While submission is new: refused with the context's size (as the
        // docs read), the same again with the user-mode driver's own size.
        if st < 0 && umd.len() != data.len() {
            let first = (st, fence);
            if let Ok((st2, fence2)) = attempt(umd.len() as u32, &mut data) {
                note(id, format!(
                    "context {:#x}: refused ({:#010x}, fence {}) with {:#x} bytes of private data; with the user-mode driver's {:#x}: {:#010x} (fence {})",
                    handle, first.0 as u32, first.1, data.len(), umd.len(), st2 as u32, fence2
                ));
                if st2 >= 0 {
                    (st, fence) = (st2, fence2);
                }
            }
        }
        if st < 0 {
            note(id, format!(
                "context {:#x}: DxgkDdiSubmitCommandVirtual (GPU {:#x}, {:#x} bytes, fence {} on node {}, private {:#x} bytes with the user-mode driver's {:#x}) -> {:#010x}",
                handle, commands, length, fence, node, data.len(), umd.len(), st as u32
            ));
            // What the driver judged: the command buffer's start (as the CPU
            // sees it through the program's mapping) and the private data's.
            let process = super::kmt::context_process(pid, handle).unwrap_or(0);
            match super::procmmu::read(id, process, commands, 64.min(length as usize)) {
                Some(b) => note(id, format!("  its commands start: {}", words(&b))),
                None => note(id, format!("  its commands at GPU {:#x} aren't in a mapping VEILOS made", commands)),
            }
            note(id, format!("  its private data starts: {}", words(&umd[..umd.len().min(96)])));
            if crate::nt::ntos::tracing() {
                let n = crate::nt::ntos::calltrace::seq().saturating_sub(traced) as usize;
                crate::nt::ntos::calltrace::dump("during the refused submission", n.min(200));
            }
            return st;
        }
        let start = crate::arch::time::now_ms();
        // The node's own completions only: the adapter-wide count moves with
        // the present engine's work and would say done when this isn't.
        let done = {
            let end = start + WAIT_MS;
            loop {
                if super::gpu::node_fence_done(id, node).wrapping_sub(fence) as i32 >= 0 {
                    break true;
                }
                if crate::arch::time::now_ms() >= end {
                    break false;
                }
                core::hint::spin_loop();
            }
        };
        let after = notify_counts(id);
        let seen: Vec<String> = (0..16).filter(|&i| after[i] != before[i]).map(|i| format!("type {} x{}", i, after[i] - before[i])).collect();
        note(id, format!(
            "context {:#x}: commands at GPU {:#x} ({:#x} bytes, {} bytes private) submitted, fence {} on node {}: {} (done {}); interrupts meanwhile: {}",
            handle, commands, length, umd.len(), fence, node,
            if done { format!("done in {} ms", crate::arch::time::now_ms() - start) } else { format!("not done after {} ms", WAIT_MS) },
            super::gpu::node_fence_done(id, node),
            if seen.is_empty() { String::from("none") } else { seen.join(", ") }
        ));
        if !done {
            super::gpu::log_engines(id, &format!("after context {:#x}'s fence {} wasn't done", handle, fence));
        }
        if after[9] != before[9] {
            if let Some(f) = super::with_adapter(id, |a| a.fast).and_then(|f| super::fast_of(f as u64)) {
                let v: Vec<u64> = f.last_fault.iter().map(|x| x.load(core::sync::atomic::Ordering::Relaxed)).collect();
                let at = v[2];
                note(id, format!(
                    "  GPU page fault: GPU address {:#x}, fence {}, node {} engine {}, flags {:#x}, page table level {}, error code {:#x}; there VEILOS has {}",
                    at, v[0], v[3] & 0xFFFF_FFFF, v[3] >> 32, v[1], v[4], v[5],
                    super::procmmu::describe(id, at)
                ));
            }
        }
        let values: Vec<String> = super::kmt::fence_values(pid).iter().map(|(g, v)| format!("GPU {:#x} = {}", g, v)).collect();
        note(id, format!("  the program's monitored fences now: {}", values.join(", ")));
    }
    status::SUCCESS
}

/// Little-endian 32-bit words, in hex.
fn words(b: &[u8]) -> String {
    let w: Vec<String> = b.chunks(4).map(|c| {
        let mut d = [0u8; 4];
        d[..c.len()].copy_from_slice(c);
        format!("{:08x}", u32::from_le_bytes(d))
    }).collect();
    w.join(" ")
}

const STATUS_NOT_SUPPORTED: NtStatus = super::STATUS_NOT_SUPPORTED;
