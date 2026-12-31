# VEILOS HAL: design proposal (step 7)

**Status:** done for this phase. 7A, 7B, 7D (with several displays), 7F (PCIe hot-plug) and 7G (power states) done; 7C done apart from Win32 surfaces (with the Win32 work) and a real-hardware re-measure; 7E logical NIC done, mesh GPU backend deferred (see the table). Next phase, planned: [several GPUs of different makes](#several-gpus-of-different-makes-planned) (MG1–MG4), on top of WDDM.

## Goal

1. **Device-count independence.** The OS works the same whatever number of discrete devices the
   machine has: one disk or five, one GPU or three, zero or several NICs.
2. **One-device software uses many devices.** Software written for a single device (most Windows
   software, which assumes one GPU) transparently gets the work of several.

## What existed at the start (after steps 1–6, 2026-10-28)

| Area | State |
|---|---|
| Discovery | `pci.rs` is a registry scanned once, with BARs, capabilities, MSI info. No driver binding: each subsystem calls `pci::find_class` itself. |
| Storage | Already device-count independent: every partition on every disk is mounted (`block.rs`, `/mnt/d<port>p<n>`, read-only unless it is the VEILOS volume). |
| Network | One virtio-net NIC; the first one found is used. |
| Display | One framebuffer (BAR0 of the first display device). `1024×768` is hard-coded at 103 sites in 10 files (`ui::SCREEN_W/H`). |
| GPU | `gpu_driver.rs` is a software model: every `GpuCommand` is executed on the CPU into the framebuffer, and 3D commands are no-ops. All submission goes to `primary()`. No hardware GPU driver exists. |
| Remote | `distributed.rs` can already ship a `GpuCommand` batch to a mesh node and get pixels back. |
| CPUs | Kernel threads exist, but only on the BSP. Each AP runs one Windows process to completion and is otherwise idle. |

So in QEMU (and on real hardware until a GPU driver exists), the devices a "logical GPU" can spread
work over are **CPU cores acting as software rasterisers** and **remote mesh nodes**.

## Proposed architecture

```
  software (Win32 / gfx_api / desktop)         sees exactly ONE device per class
  ─────────────────────────────────────────────────────────────────────────────
  logical devices      LogicalGpu    LogicalDisplay    VFS (exists)    LogicalNet
                           │  split policy                                │ policy
  ─────────────────────────┼───────────────────────────────────────────────┼─────
  backends             cpu-worker × N   fb device   mesh node × M     nic × K
  ─────────────────────────────────────────────────────────────────────────────
  device model         hal::Device registry  ← drivers bind to pci::PciDevice once
```

1. **Device model (`hal`).** A `Device` record per physical device (id, class, bus location, bound
   driver, state), plus driver binding: each driver declares what it matches, and the registry
   binds each PCI device once at boot. This replaces the ad-hoc `find_class` calls, and is where
   hot-plug and power state would hang later.
2. **Class interfaces.** One trait per class that backends implement. `BlockDevice` already
   exists; this adds `GpuBackend` (execute a command batch for a region of a target),
   `DisplayDevice` (mode, stride, scanout) and `NetDevice`.
3. **Logical devices.** What software sees: one per class, made of N backends plus a policy. This
   gives you goal 1 (software never counts devices). The policy that splits one stream of work
   across backends gives you goal 2.
4. **Logical GPU first**, since that's where the Windows single-device bottleneck lives:
   - Software keeps submitting one `GpuCommand` stream to "the GPU".
   - The logical GPU splits each frame across backends and composes the result:
     - **Tile split** (split-frame): the target is cut into tiles and each backend renders its
       tiles from the same command list. Good for fill and blit-heavy 2D, which is what VEILOS
       draws today.
     - **Alternate frame:** each backend renders whole frames in turn. Higher throughput, one
       frame of extra latency.
     - **Per surface:** independent windows or surfaces go to different backends.
   - First backends: one **CPU rasteriser worker per AP** (kernel threads on APs) and the local
     framebuffer. Mesh nodes come next, by wrapping `distributed::remote_gpu_submit`.
5. **Logical display.** Replace the compile-time `1024×768` with the display device's real mode and
   stride. Later the desktop can span several displays.

## Proposed order

| Part | Content | Visible result |
|---|---|---|
| 7A ✅ | `hal` device registry and driver binding; AHCI, virtio-net and Bochs display drivers bind through it | No behaviour change; the terminal's `DEVICES` lists every device with its driver, or why it isn't driven |
| 7B ✅ | APs run kernel threads. `workers::for_each(n, f)` spreads work over every CPU, with the caller taking part. A user process on an AP is preempted every 10 ms so pool work isn't stuck behind it. | `WORKERS` benchmark: 3.7× on 4 CPUs (183 → 50 ms), unchanged with gui_test.exe busy on an AP; 1 CPU runs everything on the caller |
| 7C (part 1 ✅) | `lgpu.rs`: `Op` lists (fill, copy with transparent key) against a `Surface`, cut into horizontal bands and rendered on every CPU through the worker pool by the `CpuRaster` backend. The frame clear, the wallpaper blit and the back-buffer flush go through it. | Full desktop frame 19–20 → 15–16 Mcycles on 4 CPUs (clear 4.1 → 2.0, flush 2.8 → 1.4); 1 CPU unchanged |
| 7C (part 2) | **Frame display list** (`lgpu::dl_*`): while a frame is painted, fills, text (8×8 glyphs) and the wallpaper blit are recorded, then rendered banded on every CPU in one go. Code that needs the raw buffer (image decoders, `render2d`) gets `ui::painter_ptr_flushed()`, which renders everything recorded first; recording is suspended inside `render2d_kernel::with_backbuffer`. Large opaque ops drop earlier ops they fully cover (overdraw elimination, e.g. the clear under the wallpaper). Typical frame: 2 flushes, ~276 ops. **Measured (QEMU TCG):** rendering the list takes ~7 Mcycles on 4 CPUs vs ~10.5 on 1, but whole frames are about the same as before the list on 4 CPUs (14–16) and ~1–2 Mcycles slower on 1 CPU (18–20 vs 17–18). Pixel work under TCG is bound by emulated memory speed, and ~6 Mcycles of each frame is CPU logic (layout, `render2d` shapes) on the main CPU. The list is kept as the structure other backends need: ops are data that a GPU or mesh node can take. **Still to do:** Win32 surfaces through the logical GPU (with the Win32 work); re-measure on real hardware. | Correct rendering verified (text-heavy terminal, file manager, taskbar) |
| 7C (part 3 ✅) | **`render2d` shapes and `gpu_driver` batches on the logical GPU.** A `render2d::Canvas` can hand shape fills and strokes to an `Offload`; over the frame's back buffer, shapes of 64K pixels or more (solid, linear or radial paint) become `Op::Shape` records in the display list and render banded, each band through a canvas over its own rows with a per-CPU mask cache. The canvas renders what's recorded before any pixel it draws or reads itself, so order holds (this replaces suspending the list around `render2d` code). `gpu_driver::flush` now runs the ring as one batch: FillRect and Present become ops rendered together; an overlapping BitBlt (memmove order) or an upload ends the run. Commands now have one target and real VRAM: the display driver maps the whole aperture, the scanout at its start is reserved, UploadSurface writes the VRAM surface at its offset (it used to copy onto the top-left of the screen), Present copies a VRAM surface to the screen (it was a no-op), and FillRect draws on the scanout like the others (it went to the back buffer). Security Mode queues now run once per GUI loop (`gpu_driver::tick`; nothing called the scheduler before, so they never ran), and uploads run at submit time, in the submitter's address space. `GPUTEST` checks a batch's pixels and times it. | Test card (`GFXTEST`) pixel-identical to the previous build; full-screen gradient 73–76 → 23–32 Mcycles, uncached card frame 153 → 101 on 4 CPUs. Desktop: the shell's full-screen root panel (3.7 Mcycles a frame, one CPU) is now banded, frames 13–14 → 12–13 on 4 CPUs, 1 CPU unchanged (18–20). `GPUTEST`: all pixel checks pass; 6.4–6.6 Mcycles on 1 CPU, 4.6–5.0 on 4 |
| 7D ✅ | Display mode at run time. `ui::screen_w()/screen_h()` replace the `SCREEN_W/H` constants (~100 uses in 10 files). The Bochs driver sets the mode from `/etc/display.cfg` (`WIDTHxHEIGHT`, checked against VRAM), reads back the real size and stride, and publishes them before the back buffer is allocated. Mouse clamps follow the mode. | 1024×768 (default), 1280×720 and 800×600 render correctly; an invalid request falls back to the default with a log line. **Several displays (part 2 ✅):** every Bochs adapter binds and becomes a head of one logical display, side by side left to right in bind order, all in the first head's mode; the back buffer, layout, wallpaper and mouse cover the whole width, and `ui::commit_dirty_rect` and the hardware cursor split their work per head (`graphics::HEADS`). DISPI registers go through the MMIO block in BAR2 (+0x500) when the adapter has one (the only way into `bochs-display`; the I/O ports only reach the legacy VGA). `DISPLAYS` lists the heads. Displays can't be added after boot (the back buffer is sized once). **Display settings (item 47):** each head has its own mode (the logical display is as tall as the tallest; the pointer stays on the heads), the order left to right and a main display come from `/etc/display.cfg` (`VDS1`; the old `WIDTHxHEIGHT` still reads), and Settings or `DISPLAYS` change them at run time: `graphics::apply_pending` sets the modes, places the heads, remakes the back buffer, puts windows back on the displays and sends WM_DISPLAYCHANGE; the change is undone after 15 s unless kept. A larger framebuffer grows into VRAM only where it's free (`VramAllocator::resize_scanout`; surfaces are now allocated from the top of the aperture). | Default VGA + `bochs-display`: both bound through MMIO, one 2048×768 desktop with wallpaper and taskbar continuing across the two screens (per-device screendumps). Frames 17–20 Mcycles on 4 CPUs for twice the pixels |
| 7E (logical NIC ✅) | `network::LogicalNic`: every bound virtio-net NIC joins one interface, bonded active-backup (Linux mode 1). Frames go out on the active member and come in from all; when the active member's link drops (`VIRTIO_NET_F_STATUS`) the next member that's up takes over, keeping the first member's MAC. Since 2026-12-23 each member has its own address (`net/lease.rs`) and they all work at once: a frame leaves through the member whose address it's from, the one with a gateway is the main one (cables before Wi-Fi), and one on the same network as another stands by. `virtio_net` is per-instance now (own queues and DMA buffers). `NET STATUS` lists each member. | Two NICs: DHCP on the logical interface; after `set_link net0 off`, NIC 0 shows DOWN and NIC 1 carries traffic (rx and tx), with a failover log line |
| 7F ✅ | **PCIe native hot-plug** (`hotplug.rs`). Ports with a hot-plug capable slot are found at boot and their Slot Status polled from the GUI loop (no interrupts). Card inserted: slot powered on, link waited for, BARs given addresses from the port's bridge windows, functions registered (`pci::register`) and bound (`hal::add`). Removal requested (attention button, QEMU `device_del`): `hal::remove_bus` asks each driver to release its device (`Driver::remove`); if all can, the slot is powered off, which completes the removal; otherwise it is refused. Card pulled out: `hal::gone_bus`. Empty slots are powered off; at boot a slot counts as empty only if Presence Detect is clear, enumeration found nothing behind the port and its link is down. virtio-net can be released (it leaves the logical NIC; the NIC now owns its DMA memory and resets the device before freeing it); AHCI and displays can't yet. `SLOTS` lists the slots, `DEVICES` shows removed devices. On real machines whose firmware keeps hot-plug control through ACPI (granted to an OS via `_OSC`, which needs an ACPI interpreter), the slot registers stay quiet. | q35 with native hot-plug (`-global ICH9-LPC.acpi-pci-hotplug-with-bridge-support=off`; QEMU 6.1+ otherwise uses ACPI hot-plug and leaves the slot registers alone): a NIC added to an empty slot gets I/O and memory BARs from the slot's windows and joins the logical NIC; removing the NIC that carried traffic moves traffic to the added one and QEMU completes the removal; removing a hot-added AHCI controller is refused and QEMU keeps it |
| 7G ✅ | **Device power states** (PCI power management capability). `PciDevice::power_state` / `set_power_state` (D0, D3hot, with the 10 ms transition delay). A device is woken to D0 before its driver probes; once every class is bound, endpoints nobody drives go to D3hot, except display adapters (firmware console), USB/serial-bus controllers (firmware legacy keyboard emulation) and bridges. `DEVICES` shows the state. Runtime power management of driven devices (idle timeouts, D3cold, ASPM) isn't done. | Unbound `e1000e`: D3hot at boot |
| 7E (mesh GPU backend) | Not built. Copy ops point at local memory, so a remote band would need its source pixels shipped (3 MiB for a wallpaper), and a TCP round trip per band breaks a 16 ms desktop frame. A mesh backend fits offscreen or batch rendering (latency-tolerant) better than the live desktop; the `Backend` trait is the seam. | — |

## ACPI devices: battery, charger, lid, backlight

Since 2026-12-22. `sys/aml.rs` runs the firmware's own code (AML) from the DSDT and SSDTs; it
uses nothing of the kernel's, so the same file builds into a test program on another OS and can
be tried there against a PC's saved tables. `sys/acpi.rs` is the kernel's side, one thread:

- It loads the tables, and if they describe a battery, lid or embedded controller (EC) runs the
  start-up methods (`_INI`, the EC's `_REG`). Since 2026-12-29 so on any PC with a thermal zone,
  `_PTS` or `_WAK` too, which is most: those count on `_INI` having run. Only laptops are polled
  every 100 ms; elsewhere the thread wakes for the zones alone, or ends. In safe mode none runs.
- The EC (two ports, from its `_CRS`): reads and writes for AML, and its events (`_Qxx`).
- General-purpose events with a method are polled, except those that only wake the PC. The ACPI
  interrupt isn't routed, so everything is looked at every 100 ms.
- AML can't touch RAM VEILOS uses, runs for at most 10 s, and stops before its stack runs out.
- `\_OSI` says yes to Windows versions up to 2019, as firmware expects.

`gfx/backlight.rs` sets the panel's light through the Intel graphics card's PWM registers (Cannon
Point chipsets, 8th to 10th generation Core), if the firmware left it on. Elsewhere the brightness
slider still dims the picture. The firmware lights the panel its own way at every start, so the
brightness is kept in `/etc/brightness.cfg` (one for the PC, a second after it last changed, and
before a power-off or sleep) and set as soon as the volume can be read, before the first picture;
not in safe mode. After sleep, `intel_wake.rs` sets the level before it turns the panel's light on.
`tools/power_test/brightness.py` tests what is kept, in QEMU with a made-up backlight.

The tray shows the charge (a click: time left, charger, brightness), `BATTERY` and `BRIGHTNESS`
work in the terminal, 10% left gives a warning, and `GetSystemPowerStatus` tells Windows programs.
What closing the lid does is a setting: *Screen off, and sleep by itself*, below.

Not done: `Load`/`LoadTable`, and the ACPI interrupt.

### The laptop's touchpad

Since 2026-12-29. Firmware makes a touchpad look like a PS/2 mouse, which has no scrolling, until
somebody talks to it over I2C (`src/drivers/touchpad/`). `firmware.rs` finds it in the ACPI tables
(`PNP0C50`: its address from `_CRS`, its HID descriptor's register from `_DSM`, the controller above
it), `i2c.rs` drives Intel's I2C controller (Synopsys DesignWare; the chipsets whose clock is known:
100 and 200 series mobile, Cannon Point, Comet Lake), `device.rs` speaks HID over I2C and switches the
touchpad to Windows' Precision Touchpad reports, and `gestures.rs` makes them a pointer, taps (two
fingers: the right button), dragging after a tap, and two-finger scrolling, in which the page goes
with the fingers. If any of it fails, the reason is in the log (`[TOUCHPAD]`) and the touchpad is the
PS/2 mouse it was; recovery can turn the driver off for good.

Two things the hardware asks for. The Dell's firmware gives the controller's BAR0 no address, so
`pci::give_address` finds it a page beside bus 0's other registers. And the touchpad's interrupt goes
through the chipset's GPIO pins, for which there's no driver, so a thread asks it every 10 ms while
it's touched and every 40 ms otherwise.

That thread is started with `kthread::spawn_prompt`, so a CPU with nothing to do takes it over when its
own is busy. Before 2026-12-29 it stayed on the last CPU, where installing and `UPDATE <disk>` copy
files: measured in QEMU with a disk that writes 10 MB/s, it waited up to 1.4 s for a turn, and the
pointer didn't move until the copying was done. It waits 25 ms at most in the same copy now. Time spent
waiting for the CPU no longer counts as the controller failing either, and a touchpad that was given up
is tried again (after 2 s, then twice as long each time) unless it works as a PS/2 mouse.

Some pads, the Dell's among them ("1 fingers" in the log), say one finger in a report, so a frame of two
takes two, of which only the first has the pad's button (the others say 0, as Linux found too). Until
2026-12-31 it was read from the last, so a press with a second finger on the pad never arrived. Such a
press would also have been the right button wherever the fingers were, the pointer went as far as they
did on average (half as far, with one still), and only one report was read every 10 ms. Now each look
reads all there is, the button comes from a frame's first report, a press is the right button only with
two fingers side by side or in the right corner, and while a button is down the pointer goes with
whichever finger moves. The log has where the fingers were at the first presses (`DMESG TOUCHPAD`).

The host tests run all but the thread against a made-up controller and touchpad
(`tools/hosttests/tests/touchpad.rs`), and fuzz what a touchpad may say (`touchpad`). QEMU has no such
controller. Not yet tried on the laptop. Not done: gestures with three fingers, pinching, sideways
scrolling, and controllers that firmware hides from PCI.

### Heat, and fans the firmware leaves to the OS

Since 2026-12-29. `sys/cooling.rs` looks every 2 s, from CPU 0's executor; `sys/heat.rs` judges.

| What | Read from | Warning | PC turned off |
|---|---|---|---|
| Intel processor (`cpupower.rs`) | digital sensor | 10 C under TjMax, or it slows down | when it says it can't go on (critical temperature status) |
| AMD, Zen on (`amdtemp.rs`) | Tctl, less the offset some models add | 100 C | 110 C |
| AMD before Zen, families 10h to 16h | Tctl | where it slows itself down, else 90 C | never: that scale isn't real degrees |
| NVIDIA graphics, GeForce 8 to Turing | the card's own sensor, by one register read | 95 C | 105 C |
| Firmware's thermal zones (`zones.rs`) | `_TMP`, every 5 s with fans, else 10 s | `_HOT`, else 5 C under `_CRT` | `_CRT` |

- Off only after three readings in a row over the limit, and only by a sensor that has moved or been
  under it: some firmware has a zone stuck over its own limit. The user is told, 10 s later programs
  are asked to finish as in any shutdown, and 15 s after that the PC goes off whatever they say,
  unless it has cooled by then. The next start says why.
- The 100, 110, 95 and 105 are VEILOS's choice, not a maker's: AMD desktop processors run at 95 by
  design, and nothing in a register says where a card's limit is.
- Fans: a zone's `_ACx` says from which temperature the fans in `_ALx` must run, and firmware that
  has them leaves it to the OS. Those are turned on (`_PR0`'s power, `_PS0`) and let go 3 C lower,
  but only if they were off before: a fan the firmware runs itself is never stopped. No speed is
  set. Boards that run their fans themselves (the Inspiron 3583 among them) list none.
- `TEMPS` shows all of it; `TEMPS SAVE` also writes it and the firmware's tables to `/var/log`,
  without sleeping.

Not done: `_PSV` (slowing the processor before a fan is needed), fans with speeds (`_FSL`), AMD,
Intel Arc and later NVIDIA cards' temperatures, and fan speeds. `tools/hosttests` tests the rules, and
`tools/thermal_test/run.py` all of it in QEMU, on made-up firmware. On the test PC (2026-12-29)
the GTX 745 reads 24 C at start and 44 to 49 C after; its two zones are placeholders (no controller
behind them, so `_TMP` gives a constant 27.8 and 29.8 C, and `_ON` of their fans reaches nothing). No AMD
processor has been read yet.

### Power modes and the power meter

Processors with Intel's hardware P-states choose their own speed; the OS gives each CPU a hint
(`IA32_HWP_REQUEST`): a range of speeds, and a preference from 0 (speed) to 0xFF (saving). `arch/powermode.rs`
decides the hint and `arch/cpupower.rs` gives it, on the CPU itself, when it changes.

| Mode | Ordinary work | Background work |
|---|---|---|
| Efficient | 0xC0, up to the base speed | 0xFF, up to the base speed |
| Balanced (the start) | 0x80; 0xC0 on battery | 0xFF, up to the base speed |
| Performance | 0 | 0x80 |

- Background work is a thread at a low priority, or one whose Windows program asked to run
  efficiently (EcoQoS: `ThreadPowerThrottling`, `ProcessPowerThrottling`; `nt/priority.rs`). A minimised
  window alone doesn't count. The scheduler gives the hint when it switches threads.
- The mode is one for the PC, in `/etc/power.cfg`: Settings, System; the battery's flyout; `CPU MODE`.
  On a processor without these hints the flyout leaves it out, and Settings says it changes nothing.
- `arch/meter.rs` reads the processor's own energy counters and how long the whole of it, and
  built-in graphics of the ninth generation, slept, every 2 s; `CPU` shows them. A register
  a processor lacks faults, and that is caught, so there is no list of models.

`tools/power_test/run.py` tests this in QEMU on a `power-test` build, which makes up the processor and a battery:
no emulator can show whether a real one uses less.

On the test PC (i7-6700, 2026-12-31, Efficient, only a Terminal open) the processor used about 8 W, 1.6 W of it
the cores'. It was asleep as a whole 71% of the time, never deeper than C2, with the first CPU 29% busy and the
others 1%. `CPU WHY` (`arch/spent.rs`) measures what such a PC is doing: what the first CPU spends its time on
(`spent::on`), the same with the sound card's stream stopped, the firmware's limit on the whole processor's sleep
(MSR 0xE2), the PCI Express and SATA links that don't rest, and on some laptops how long the chipset's parts and
the screen can wait for memory (`arch/ltr.rs`, `gfx/intel_wake.rs`).
One cause was found in QEMU and is gone: a live property that called a function with variables of its own
made the shell work out all its properties at every pass (`Interp::bump` is for global variables only).
Without it (690e26d) the test PC used 5.4 W, the first CPU 2.8% busy, asleep as a whole 95% of the time, still
only in C2. The firmware allows C8 and the sound card makes no difference. The laptop: 1.9 W, asleep 96% of the
time, only in C2, with no limit from the firmware; its built-in graphics sleep (RC6) all the time by themselves.

VEILOS's own network drivers kept links from resting on both. Two things put right, measured by a trial in
`CPU WHY` on those PCs (b1996c9, 2026-12-31):

- A Realtek cable card can hang if its link rests while it's on, so with no cable in it's turned off, as Linux does
  (`drivers/net/r8169.rs`, `unused.rs`). Test PC 5.5 W to 4.2 W, laptop 1.9 W to 1.8 W. A cable plugged in is
  noticed within a second if the card says so, when the network panel is opened, or else within about a minute. If
  the PC at the other end does the same and neither card says so, it takes at most 13 minutes, or about a minute
  with the panel open on one of them. **Not tried on a real card yet**: only the decisions are tested, in host tests.
- The laptop's Wi-Fi card (`ath10k.rs`) keeps its link awake only while it's reset and started: 1.8 W to 1.3 W.

With both, and only a Terminal open (bbbfa23): test PC 4.2 W, laptop 1.4 W. Both are still never deeper than C2.

- Laptop: the firmware set only the shortest of the screen's 8 waits for memory (watermark level 0). In C3 and
  deeper, memory takes longer to answer. `CPU WHY` tries the longer ones for 10 s, worked out as Linux does
  (`gfx/watermarks.rs`), and says if the picture ran short of data. After that the chipset's PCI Express ports are
  next: one asks for memory within 72 us.
- Test PC: its picture comes from the graphics card, so that isn't it. Its SATA disk's link was awake although the
  controller is told to let it rest. `CPU WHY` looks how it's set and how long it rests, and lets it rest for 10 s.

Neither is proven. If a trial helps, it is to be made permanent.

Not done: AMD's equivalent (CPPC), and anything for graphics cards.

### Sleep, network cards and Wake-on-LAN

`sys/sleep.rs` puts the PC in S3. The firmware's `_PTS(3)` runs once the devices have stopped and
`_WAK(3)` before they start again (also if the PC didn't sleep after all); none of its other code runs
from before the first to after the second. Each driver's `suspend` stops its device first and `resume` sets
it up again after; the cable drivers (`r8169.rs`, `e1000.rs`, virtio-net) have both. A card doesn't
wait for its link on waking, and asks for its address again (one it made up itself is used at once).

A driver whose card was left listening for a magic packet calls `hal::wake::arm`. `hal/wake.rs`
then enables PME in the device and the bridges above it, puts the device in D3hot, and enables the
general-purpose events the firmware's `_PRW` names for them (read by `sys/acpi.rs` at start, on
every PC) and PCI Express's own wake bit in PM1. After waking, the log says what the chipset gives
as the reason (`[SLEEP] woken by`) and whether the card asked (`[WAKE]`). A card with no link when
the PC sleeps isn't armed.

A wake request stays on in the root port until it's cleared: in Root Status and, in Intel's
chipsets, in SMSCS (0xDC, bit 31) too. Left on, the next sleep can end at once, so both are
cleared before sleeping and after waking. Nothing else may wake the PC: every other device's PME,
the other ports' events and every general-purpose event the firmware left on are turned off first,
and the log says what was on (`[WAKE]`), before sleeping and after waking. Turning the PC off
stops the devices the same way, with none left able to wake it.

USB keyboards and mice wake it too, unless `SLEEP INPUT OFF` (`KEYBOARD`: only keyboards; kept
across restarts). `usb/xhci.rs` tells each one that can to signal (remote wakeup), suspends every
port and arms the controller. Nothing else plugged in may wake the PC, nor plugging something in
or out. Some Intel controllers (Sunrise Point and a few others) keep their wake signal on until a
register of their own is written, which is done before sleeping and after waking. A mouse decides
for itself whether moving it is enough or it takes a click. VEILOS reads mice in the boot report
format, and puts them back in their own (SET_PROTOCOL) just before sleeping: the test PC's didn't
wake it before that, and does with it (2026-12-26). PS/2 and Bluetooth ones don't wake it.

A laptop's own screen has no video BIOS to run again after a UEFI boot. For Intel's generation 9
graphics (6th to 10th generation Core) with an eDP panel on the first pipe, `gfx/intel_wake.rs`
notes the firmware's settings before sleeping and goes through Intel's documented start-up with
them after: power and clock, panel power, link training, picture, light. The firmware may start
the display clock's PLL on wake at a rate of its own, so its rate is checked, not only that it's
on. Where nothing can bring the screen back, `SLEEP` says so and doesn't; `SLEEP ANYWAY` does.

`SLEEP TEST` finds what wakes a PC that doesn't stay asleep: it sleeps four times by itself, each
time letting other devices wake it, and the clock ends it (`sys/sleeptest.rs`); `SLEEP TEST ALL`
tries each of the chipset's signals too, in nine. `SLEEP STATUS` and `/sleeptest.txt` have the
answers.

QEMU's cards can't wake it, so tests wake the VM from outside when a right packet goes by. The
chipset's own Intel LAN (e1000e, Pch) comes back but can't wake the PC.

Qualcomm Wi-Fi (`ath10k.rs`) leaves its network before sleeping and resets the card. After waking, a
background thread loads its firmware and joins the network again (up to five tries), with the key
kept in memory, never the password; one that had a password isn't joined by itself if it is open now.

A laptop's touchpad (`drivers/touchpad/`) hangs on an I2C controller that its firmware may leave
powered down and without an address, after a sleep as at the start. `Port::power_up` puts both right
each time the controller is set up, power first: leaving D3hot can clear an address written before.
On the Inspiron 3583 the touchpad stayed dead after every sleep without it (2026-12-31).

A sleep that comes before Wi-Fi has joined a kept network is made up for after waking (`wifi.rs`,
`CUT_SHORT`): the search starts again.

Not done: `_DSW`/`_PSW` (but for the lid) and power resources, and Intel Wi-Fi, which is off after sleep until `WIFI UP` or the network flyout is opened.
A PC can also sleep until the mesh has work for it: NATIVE_ABI_DESIGN.md, *Sleep*.

### Screen off, and sleep by itself

`sys/idle/`, from the desktop's loop. With nobody at the PC the screen goes off, later the PC
sleeps, and closing the lid sleeps at once, locks, or does nothing. Each is set for battery and for
mains, on Settings' Power page, and kept for the whole PC in `/etc/sleep.cfg` (only what was
changed: `battery.screen=300`, seconds, 0 for never). Until then (`rules.rs`):

| | Screen | Sleep | Lid |
|---|---|---|---|
| Laptop, on battery | 5 minutes | 15 minutes | sleeps |
| Laptop, on mains | 10 minutes | 30 minutes | sleeps |
| Other PCs | 10 minutes | never | |

- **What holds it off.** Both timers start at the last key or mouse move, or at the end of what a
  program asked to keep up (`sys/awake.rs`). Sleep also waits for sound, copying, a busy processor
  and the mesh's work (`mesh_sleep::look`). The lid waits for none of these. `SLEEP STATUS` says
  what is set and what is in the way.
- **Screen off** is a black picture with nothing drawn, and the backlight off where VEILOS drives it.
  A monitor on a cable isn't told to turn off. The key or click that brings it back does nothing else.
  A crash turns the light on again.
- **Sleep locks first**, from Start's Sleep too, so whoever wakes the PC finds the lock screen.
- **The lid wakes it** if its device has a `_PRW` that reaches S3: `_DSW` or `_PSW` is run and its event
  armed (`hal/wake.rs`). Woken with the lid still closed and nobody there, it sleeps again after
  30 s, this time with the lid not armed. Used with the lid closed, it stays on.
- **When it can't**: refused, it tries again after 10 minutes; awake again within 20 s twice in a
  row, it stays up until someone unlocks it.
- **Several graphics cards**: such a PC, unless it's a laptop, never sleeps by itself, as only the
  first card is started again on waking.

`tools/idle_test/run.py` tests this in QEMU with a made-up laptop. QEMU is woken from outside there,
so that opening a real lid wakes the PC is untried, as is all of this on a real PC.

## Decisions (agreed 2026-10-28)

- **First class:** GPU / compute.
- **Default split:** tile split.
- **APs:** become a shared worker pool, running user processes and HAL jobs.
- **Remote devices:** local first. The backend trait is shaped so mesh nodes fit in later (7E).

## Several GPUs of different makes (planned)

**Agreed 2026-11-24; nothing built yet.** Builds on WDDM, where one NVIDIA GPU
now runs Direct3D 11 programs ([WDDM_DESIGN.md](WDDM_DESIGN.md), W6).

The aim: a PC with GPUs of different makes uses each for what it's good at, for example an
Intel Arc for rendering, an NVIDIA card for CUDA and simulation, and a low-power card for light
work, with the CPU taking a share where that helps. This is the HAL's goal 2 ("one-device
software uses many devices") with real GPUs as backends, not only CPU cores. The driver-level
rules (everything per adapter, handing over the firmware display, copies between adapters) are in
[WDDM_DESIGN.md, Several GPUs](WDDM_DESIGN.md#several-gpus).

### Where work can be split

A vendor's user-mode driver turns a program's D3D, OpenGL or Vulkan calls into command buffers
for that one GPU's hardware. After that the work can't be split or moved to another make. So any
splitting happens **above** the vendor drivers: in VEILOS's own `d3d11`/`d3d12`/`dxgi`/`opengl32`
(WDDM W6, W7), or in VEILOS's own work formats (`lgpu`'s `Op` lists, compute jobs). VEILOS owns
those runtimes, which Windows only allows Microsoft to do.

### The kinds of sharing, most useful first

| Part | What | How realistic | Needs |
|---|---|---|---|
| **MG1** | **Routing whole jobs to a GPU.** A program, or one of its devices, runs on the GPU best suited: rendering on one, CUDA, ML and simulation on another, video encode on the card with the better encoder, the desktop on the low-power card | Very. WDDM supports several adapters; each device lives on one GPU | WDDM W3–W7 per adapter; a placement policy (per program, set by the user, later learned, as `VEILOS_DESIGN.md` describes the kernel learning a program's GPU needs); copies between adapters for windows shown on another GPU's monitor |
| **MG2** | **Splitting work that has no frame deadline** across GPUs and CPUs: still images and path tracing, image processing, video encoding in chunks, compute jobs. Pieces are independent and share little | Very. Blender's Cycles renders on CPU and GPU together this way | Changes to `lgpu` (below); GPU backends through the vendor's compute path |
| **MG3** | **A game's simulation on another GPU.** Only work the game puts on a GPU can move: GPU compute (D3D compute, CUDA). Most game physics runs on the CPU (PhysX's CPU path, Havok, Jolt) and no OS can move it | Partly. NVIDIA's "dedicated PhysX card" did this for CUDA physics | MG1's placement applied to a program's second device; results are small, so copying them back each frame is cheap |
| **MG4** | **Splitting a game's live frames** across GPUs of different makes (bands, or alternate frames) | An experiment. NVIDIA and AMD dropped SLI and CrossFire; DirectX 12's multi-adapter mode let games mix makes, and almost none shipped it | VEILOS's D3D runtime recording a frame and replaying it to each GPU's driver. Must beat one card in measurements before it's used |

Why MG4 is likely slower than one card, so it's measured before it's relied on:
- Every GPU needs every texture and buffer, so usable memory is the smallest card's, and each
  upload crosses PCIe once per card.
- Shadow maps and geometry are needed by every band, so each GPU repeats them.
- Screen-space effects (ambient occlusion, bloom, reflections) read across band edges, and
  temporal effects (TAA, motion blur) read the whole previous frame.
- Makes differ in texture filtering, precision and shader compilers, which shows as seams where
  bands meet. (CPU bands don't have this: `raster3d` gives bit-identical results in any band.)
- A frame finishes when the slowest GPU does, plus the copy to the display GPU and the
  synchronisation.

### What `lgpu` needs for GPU backends (MG2, and MG4 if tried)

- **Shares by measured speed.** `lgpu::execute` cuts the area into equal bands
  (`rows.div_ceil(bands)`), which suits CPU cores of equal speed. A GPU can be 50–100 times
  faster than a CPU at this work, so with equal shares everyone waits for the CPU. Each backend's
  share has to come from how long its recent pieces took, adjusted as it runs. Mesh nodes (7E)
  need the same.
- **Pieces that finish later.** `Backend::render` returns when its band is drawn, into a
  `Surface` the CPU can address. A GPU backend submits, finishes later (a fence), and its pixels
  are copied back to the CPU or to the display GPU. The trait becomes submit plus wait, with the
  copy as part of a piece's cost.
- **Data on each device.** Sources (textures, images) must be on every backend that reads them.
  The cost of putting them there counts when choosing shares.

### Hardware limits to plan around

- **Idle power.** Sending light work to the efficient card only saves power if the other cards
  sleep when idle. That needs runtime power management of bound devices (7G covers unbound ones)
  and WDDM's GPU power calls. Efficiency depends more on a card's generation than its make.
- **PCIe lanes.** Consumer boards give one x16 slot plus chipset lanes; three cards usually run
  at x8/x8/x4 or less, which slows copies between them (MG1's windows on another monitor, MG4).

### Order

MG1 follows WDDM W7. MG2's `lgpu` changes (shares by speed, submit plus wait) can come earlier,
since they help mesh nodes (7E) too, and only need a GPU backend once WDDM W5–W6 give VEILOS a way
to submit work. MG3 comes with MG1. MG4 is last, and only kept if it measures faster than the
fastest single card.
