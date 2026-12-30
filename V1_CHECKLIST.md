# VEILOS 1.0 checklist

**What 1.0 means here:** someone could install VEILOS on an ordinary PC and use it every day (browse, write, manage files, listen to music, install software, shut down) without going back to Windows for routine things. It doesn't need polish, just the basics.

Updated 2026-12-24 from the merged pull requests, and 2026-12-21 from the code, the commit history and the design docs. Dates in the notes say when each thing was done and checked; nothing was run again for this update.
"The test PC" is an i7-6700 with a GTX 745, an Intel 7265 Wi-Fi/Bluetooth card and a Realtek NIC.
✅ done · ⚠️ partly done / only in a VM · ❌ missing.
**1.0** marks items that block a 1.0. The others are nice to have.

---

## 1. Boot and install on a real PC

| | Requirement | Status | Notes |
|---|---|---|---|
| **1.0** | UEFI boot | ✅ | Since 2026-11-18 VEILOS boots through `bootloader` 0.11 (`tools/build.sh` makes `veilos-bios.img` and `veilos-uefi.img` from one build). Both reach the desktop in QEMU (UEFI with OVMF, BIOS with SeaBIOS), and the test PC boots through UEFI. `tools/build.sh --disk SIZE` makes one bootable disk (bootloader partition, then the VEILOS volume as a GPT partition of VEILOS's own type, or MBR slot 3). `--ramdisk SIZE` makes an image whose volume the firmware loads into memory with the kernel (changes are lost at restart). |
| **1.0** | Boots and runs on at least one real machine | ✅ | The test PC, since 2026-11-19: desktop, USB input, Wi-Fi, sound, Bluetooth audio, sleep, and the GPU through NVIDIA's own driver. It is the only PC the project's notes record; others are untried. |
| **1.0** | Installer: partition a disk, copy the system, set up boot | ✅ | Install VEILOS (Search, Settings > Storage; administrators) or `INSTALL <disk> ERASE` erases a disk and puts the running system on it, with its users and settings; UEFI and BIOS (MBR) disks, the kind the PC was started by. Never the disk VEILOS runs from. Checked in QEMU, both kinds starting alone, and with full, failing and unplugged disks; not on real hardware yet. Installing beside another system isn't possible yet: it needs a UEFI boot entry, which the bootloader gives no way to make (`sys/install.rs` says why). |
| **1.0** | Graphics from the firmware framebuffer (GOP/VBE) on any GPU | ⚠️ | Since 2026-11-18: boot messages draw on the firmware's framebuffer (no VGA text mode needed), and with no driver for the adapter the desktop runs on it at the firmware's mode (`graphics::bind_firmware_framebuffer`). Only 32-bit BGRX modes carry the desktop; a 24-bit VBE mode keeps the text console. The mode can't be changed. |
| | Recovery / safe boot when something breaks | ❌ | |

## 2. Hardware drivers

| | Requirement | Status | Notes |
|---|---|---|---|
| **1.0** | USB (xHCI) with HID keyboard and mouse | ⚠️ | Since 2026-11-18 (`src/drivers/usb/`): an xHCI driver (firmware handoff, reset, rings, every root port), and boot-protocol keyboards and mice, whose reports become the same scancodes and mouse state as PS/2. Checked in QEMU (`qemu-xhci`, `usb-kbd`, `usb-mouse`) with the PS/2 controller removed (`i8042=off`): signing in, the mouse and the terminal all work through USB. Since 2026-11-20/21 also devices behind hubs (up to 5 tiers), hot-plug, recovery of a failed endpoint, and MSI/MSI-X interrupts instead of polling every tick. Used on the test PC. Since 2026-12-29 a key held on a USB keyboard repeats (USB keyboards don't by themselves, as PS/2 ones do), and mice are read in the report format they describe (`hid_report.rs`), not the boot protocol, in which many send no wheel; checked in QEMU with a mouse that doesn't, in Chromium too (the rig's `hold1`, `chrome-hold`), not yet with real ones. Not yet: EHCI-only machines. |
| **1.0** | USB mass storage (flash drives) | ⚠️ | Since 2026-11-18: bulk-only transport with SCSI commands (`usb/msc.rs`), a block transport like AHCI, so a stick's VEILOS volume can be `/` and other sticks mount read-only. Checked in QEMU (`usb-storage` on xHCI) as the root volume, running Win32 programs from it. Sticks can be plugged in and pulled out while running (2026-11-20), and the test PC has run with `/` on a real one. Not yet: 4 KiB-sector drives, UAS. |
| **1.0** | NVMe | ⚠️ | Since 2026-11-19 (`nvme.rs`): admin queue, Identify, one I/O queue pair, polled reads, writes and cache flushes (at power-off and FlushFileBuffers), as a block transport. Checked in QEMU (UEFI, booting from an emulated NVMe drive with the one-disk image): `/` on its VEILOS partition, all 20 Win32 regression programs match Windows. Not yet: namespaces other than 1, 4 KiB-sector formats, a real drive. |
| ✅ | SATA (AHCI), several disks, GPT/MBR | ✅ | Since 2026-11-18 also what real controllers need: AHCI mode enabled, BIOS/OS handoff, staggered spin-up and COMRESET for a link that isn't up, waking a sleeping link, waiting for a busy device, and skipping optical drives and port multipliers. The first writes on a real Intel controller failed (the write bit was set in the wrong place, which QEMU ignores): fixed 2026-11-21. |
| **1.0** | A common real Ethernet NIC (Intel e1000e/I219 and/or Realtek r8169) | ⚠️ | Since 2026-11-19 (`e1000.rs`): Intel e1000 (8254x), e1000e (82571-82574, 82583) and the chipset LAN of Intel PCs since 2010 (82577-82579, I217, I218, I219 through Meteor Lake), polled, joining the logical NIC beside virtio-net. Checked in QEMU with `e1000` and `e1000e` alone and beside virtio-net: DHCP, and git, sockets and TLS (to example.com too) match Windows. The chipset-LAN steps (PHY semaphore, LANPHYPC power-cycle) have no QEMU model and are untried. Realtek RTL8111/8168 (`r8169.rs`) since 2026-11-19, written for the test PC's NIC because QEMU can't emulate one. Two real PCs, an RTL8106E laptop and an RTL8168G desktop, paired and synced files over a cable at 100 Mb/s (2026-12-23); gigabit is untried. |
| | Wi-Fi | ⚠️ | Since 2026-11-19 (`iwlwifi.rs`, `wpa.rs`): Intel 7265 and 3165 cards, scanning and joining open and WPA2-Personal networks, online over DHCP on the test PC. From the desktop since 2026-12-29 (`wifi.rs`, `gui/wifi_panel.rs`): the tray's network flyout lists the networks, takes the password, and keeps the network to join it when VEILOS starts; checked in QEMU with a made-up card (`tools/wifi_test`), not yet on a real one. The terminal has `WIFI SCAN` and `WIFI CONNECT <ssid>`, which keep nothing. Qualcomm QCA9377 (`ath10k.rs`): the same, on a Dell Inspiron 3583 (2026-12-22). Both cards join in 802.11n and ac where the network has them, up to 80 MHz wide (2026-12-30, `ht.rs`, `ampdu.rs`, `rates.rs`; 212 Mb/s down on the laptop's 5 GHz, 44 to 74 on the test PC's 2.4 GHz), and go back to 802.11a/g if that fails; `NET STATUS` says which is used. Of a network's access points the likely fastest is joined, or one on the band chosen in the flyout (that choice checked in QEMU only). Not yet: other cards, WPA3. |
| | Bluetooth | ⚠️ | Since 2026-12-03 (`usb/bt.rs`, `a2dp.rs`, `sbc.rs`): USB adapters, scanning, pairing with code confirmation, saved link keys, and sound to headphones (`BT SCAN`, `BT PAIR`, `BT PLAY`). Checked on the test PC with headphones. Terminal only; no keyboards, mice, microphones or file transfer. |
| **1.0** | Audio output (Intel HD Audio) | ⚠️ | Done 2026-11-11 in QEMU (`intel-hda` + `hda-output`): `audio.rs` drives the controller and its codec and mixes any number of streams at 48 kHz. The volume slider and the `SOUND` command set the master volume. The test PC's own codec plays (2026-12-02). Since 2026-12-07 outputs are named and chosen, headphones take over from the speakers when plugged in (not checked on a real jack), there's a test tone, and the volume is kept. Since 2026-12-29 browsers are heard with their sandbox on (BROWSER_DESIGN.md, #63; checked in QEMU, not yet on the laptop where it was found). There's no input. |
| | Laptop: battery, brightness, lid, touchpad | ⚠️ | Since 2026-12-22 (`sys/aml.rs`, `sys/acpi.rs`, `gfx/backlight.rs`, HAL_DESIGN.md) VEILOS runs the firmware's AML: battery, charger and lid through the embedded controller, the tray's battery and brightness pop-up, a low battery warning, the lid locking the desktop, `GetSystemPowerStatus`, and a real backlight on 8th to 10th generation Intel laptops. Works on a Dell Inspiron 3583 (2026-12-22), and in QEMU with a made-up battery and lid. Its touchpad works as a PS/2 mouse; since 2026-12-29 there is a driver that talks to it over I2C instead (`drivers/touchpad/`), for two-finger scrolling and taps, checked against a made-up touchpad but not yet on the laptop. Before that: since 2026-11-11 the brightness slider dims the picture on its way to the screen (`ui.rs`, never below 10%, on every CPU). That is still what happens where there's no backlight VEILOS can set. |
| ✅ | Several displays, runtime resolution | ✅ | In a VM. Settings (Display) and `DISPLAYS`: each display's mode, their order and the main display (taskbar, Start, sign-in), changed at run time and undone in 15 s unless kept, kept in `/etc/display.cfg`. Windows programs see each monitor. A second monitor through a Windows display driver works in QEMU with a test driver (2026-12-22), not yet tried on the test PC; monitors must be connected before the driver loads. Scaling is the DPI item in section 6. |
| | GPU acceleration through the vendor's own Windows driver | ⚠️ | [WDDM_DESIGN.md](WDDM_DESIGN.md). On the test PC NVIDIA's driver sets the mode and shows the desktop (2026-12-02), and Direct3D 11 programs that opt in (`VEIL_D3D11=gpu`) draw on the GTX 745 (2026-12-19). Every shader stage and stream output run on it since 2026-12-21, and unordered access views in draws since 2026-12-22. Not yet: D3D12, vendor OpenGL and Vulkan, recovery from a GPU hang, AMD and Intel cards. Without it everything is drawn on the CPU. |
| | Interrupt-driven drivers (MSI) rather than polling | ⚠️ | USB (xHCI) and Windows drivers' devices use MSI/MSI-X since 2026-11-21/24. Storage, network and sound still poll, which wastes power and CPU but is fine for 1.0. Why (looked at 2026-11-12): kernel code switches threads only cooperatively, and the storage path holds spinlocks across a command, so AHCI can't block or yield while it waits (another thread on that CPU would spin on the same lock forever). It could only halt until the interrupt, which must then be sent to the waiting CPU, or each command waits up to a timer tick (1 ms). The network is polled from the main loop every millisecond, and sound from the timer. Doing it right needs sleeping locks in the storage stack first. |

## 3. Kernel and system core

| | Requirement | Status | Notes |
|---|---|---|---|
| ✅ | Preemptive multitasking, SMP, threads | ✅ | |
| **1.0** | Starts on a modern PC's CPU and timers: x2APIC, no 8254, AMD, many cores | ✅ | Done 2026-11-18 (`smp.rs`, `time.rs`). x2APIC mode when the firmware hands over in it or an APIC ID needs it (MADT type-9 entries, 32-bit IDs); up to 64 CPUs (was 8). With no 8254 the TSC rate comes from CPUID 0x15/0x16 or the HPET and the BSP ticks from its LAPIC timer. Checked in QEMU under TCG with 4 CPUs: `pit=off`, an AMD EPYC model, and x2APIC (forced with `VEILOS_X2APIC=1`, as no QEMU firmware hands over in it). |
| ✅ | Per-process address spaces, memory protection | ✅ | |
| | The kernel's own memory is what it uses | ✅ | Since 2026-12-29 (`mm/allocator.rs`): its heap took an eighth of the PC's memory at start, up to 512 MB, for good. Now a page has memory only from when it's needed until nobody has wanted it for a few seconds. In use at the desktop of an emulated 4 GB PC: 514 MB before, 32 MB now. When programs have taken the rest, 64 to 128 MB stay for the kernel. |
| ✅ | A crashing program doesn't take the OS down | ✅ | Win32 exceptions end the process. |
| **1.0** | ACPI: real power-off, reboot, power button | ✅ | In QEMU. Since 2026-11-19 (`power.rs`): power-off is ACPI S5, its sleep type read from the DSDT's `\_S5` package and written with SLP_EN to the FADT's PM1a/PM1b control registers (the firmware put in ACPI mode first if needed); the emulator ports stay as a fallback. The power button's status bit is polled and shuts down after saving, as Windows does. Restart since 2026-11-18: the FADT's reset register, then port 0xCF9, the 8042's reset line, and a triple fault; `REBOOT` in the terminal (`REBOOT ACPI|CF9|KBD|TRIPLE` tries one), Restart in the Start menu, and any key on the crash screen or the no-system-volume screen. All checked in QEMU, BIOS and UEFI (restarts under TCG: WHPX stops QEMU on any guest reset). Not recorded as checked on a real PC. |
| | Rest when idle | ⚠️ | Since 2026-12-29 (`arch/rest.rs`) a CPU with nothing to do stops its 1 ms timer tick and sleeps until something is due, where its timer runs on in deep sleep (ARAT). In QEMU, two idle CPUs wake about 75 times a second rather than 2,700 (`COUNTERS IDLE`). The desktop's loop comes round about 13 times a second rather than 60 while nothing goes on (`gui/pace.rs`); input or something to draw wakes it at once. It keeps to 60 while a program runs or the mesh has peers. What is left is mostly the first CPU looking for the power button and missed USB events every 20 ms. After `DRIVER LOAD` the first two CPUs keep their ticks. The resting CPUs passed on the laptop and the test PC (2026-12-29); the slower loop hasn't been tried on a real PC, and the effect on battery and heat hasn't been measured. |
| | Power modes | ⚠️ | Since 2026-12-30 (`arch/powermode.rs`): Efficient, Balanced and Performance, in Settings, the battery's flyout and `CPU MODE`; Balanced leans to saving on battery. Work at a low priority, and Windows programs that ask to run efficiently (EcoQoS), get a saving hint. `CPU` shows the watts used and how long the processor slept. Only on Intel processors with hardware P-states. Tested in QEMU with a made-up processor; what it saves on a real PC isn't measured yet. |
| | Sleep / resume (S3) | ✅ | Since 2026-12-05 (`sys/sleep.rs`, `wakevga.rs`): Sleep in the menu or `SLEEP`, and the power button wakes it. Since 2026-12-29 the firmware's `_PTS` and `_WAK` run around it (two sleeps in a row on the test PC that day; and the laptop sleeps and wakes with them too, by its owner's account). The screen comes back by running the card's video BIOS again, after a UEFI boot too. Checked on the test PC (UEFI, GTX 745) and in QEMU (OVMF and SeaBIOS). Cable network cards come back after it and can wake the PC (Wake-on-LAN, `hal/wake.rs`): written 2026-12-24; on the test PC a laptop's magic packet woke it over a cable on 2026-12-25 (RTL8168G). A second sleep in one start left the screen dark there (the GTX 745 doesn't show its ROM again): its image is now kept from the first sleep, and three sleeps in a row then came back with the screen on that PC. It also sleeps by itself when idle and stays asleep until the laptop has work for it, three times in a row there (2026-12-25; `SLEEP TEST` finds what wakes a PC that doesn't). A USB keyboard or mouse wakes it there too (`SLEEP INPUT`). NVMe disks sleep and wake (`nvme.rs`), and a laptop's own screen comes back (`gfx/intel_wake.rs`: Intel graphics of the 6th to 10th generation Core, eDP panel), so a laptop (Dell Inspiron 3583) sleeps and wakes with its disk, screen, keyboard and Wi-Fi, back on its network by itself (2026-12-26; Intel Wi-Fi needs `WIFI UP`). Other built-in graphics have no video BIOS to run after a UEFI boot: `SLEEP` refuses there and says why (`SLEEP ANYWAY`). Wi-Fi stays off until `WIFI UP`. |
| | Swap / pagefile, demand-zero memory | ⚠️ | Images page in from disk. Nothing pages out. |
| **1.0** | Runs for days without leaking or hanging (soak test) | ⚠️ | Never measured. |
| **1.0** | Fast enough to use on one CPU / a normal PC | ⚠️ | The S6 notes say building in the VM is too slow, and a small `hello.rs` takes about 36 s. Measure this on real hardware. |
| | Kernel panic screen + saved crash log | ✅ | Since 2026-11-17 (`crash.rs`): a panic stops the other CPUs (NMI), paints a crash screen with the report straight onto the display, and writes the report to `/var/log/crash.log` through sectors set aside at start-up (past the filesystem and the cache, as Windows writes its dump). The next start keeps it as `/var/log/crash-N.log` and says so in a notification. `CRASH TEST` in the terminal (administrators) checks it; checked in QEMU, report kept across the restart. No memory dump. Since 2026-11-18 any key restarts (PS/2, or USB with the firmware's PS/2 emulation). |
| | Parsers of untrusted data tested off the machine | ✅ | Since 2026-12-23: `tools/hosttests` compiles the kernel's own parser files on Linux, with unit tests, kept regressions and coverage-guided fuzzing under AddressSanitizer, in CI on every push. Fixed with it: loader, NTFS, registry, VSH, clipboard compression, GIF and PCI bugs. |

## 4. Files and data safety

| | Requirement | Status | Notes |
|---|---|---|---|
| ✅ | Read/write FAT32 with long names, rename, handles, seek | ✅ | |
| ✅ | Files read lately stay in memory nobody else wants, at most a sixteenth of it, and are given back when a program needs it (2026-12-29, `fs/file_cache.rs`): a program opened again reads nothing from the disk | ✅ | |
| **1.0** | Never writes to a volume that isn't VEILOS's (an ESP, Windows, a USB stick) | ✅ | Done 2026-11-18 (`block.rs`). Only a volume with `VEILOS.VOL` at its root becomes `/` and is writable; every other filesystem mounts read-only at `/mnt/d<port>p<n>`, and each disk refuses writes outside the root volume's partition. With no VEILOS volume, boot stops on a screen listing what it found and writes nothing. `tools/mkdisk.py` and `storage/` carry the marker. Checked in QEMU with `tools/mkwindisk.py` (a GPT disk with an ESP, MSR and NTFS, attached before the VEILOS disk): signed in as admin, `MKDIR`/`RM` on both Windows volumes fail in Security and Performance Mode, reads work, and the image's SHA-256 is unchanged. Older disk images need `VEILOS.VOL` copied to their root. Since 2026-12-23 an administrator can turn writing on for one exFAT volume at a time (next rows). |
| **1.0** | Survives a power cut without corrupting the disk | ✅ | Done 2026-12-23 (`CRASH_SAFETY_DESIGN.md`). A metadata journal in a hidden file on the FAT volume, whole-file writes to new clusters, real drive flushes on AHCI, NVMe and USB, and a check that repairs the volume at start if it wasn't closed cleanly. Tested in both modes by cutting after every write (`tools/fscrash`, about 200,000 cuts, judged by `fsck.fat`) and by killing QEMU mid-write. Not yet tried on real drives. |
| | Write NTFS / exFAT (read Windows disks *and* USB sticks) | ⚠️ | exFAT since 2026-12-23 (`exfat.rs`, `volume_writes.rs`): read-only until an administrator types `VOLUME <path> WRITE ON` for that volume, until it is turned off, unplugged, or the PC sleeps or restarts; never an ESP. Checked in QEMU with `tools/exfat_test/qemu.py` (`fsck.exfat` and contents), not on a real stick. A volume marked dirty stays read-only until checked elsewhere. NTFS is read-only. |
| **1.0** | File ownership and permissions between users | ✅ | Done 2026-11-28 (`security/access.rs`, [ACCOUNTS_DESIGN.md](ACCOUNTS_DESIGN.md) A3). FAT stores no owners, so they are kept in `/etc/owners.vdb`. One check covers the terminal, the desktop, scripts and Windows programs, in both modes; `OWNER`, `CHOWN` and `GRANT` in the terminal. Another OS writing to the disk doesn't see or update them. Since 2026-12-23 every file has one path for the check and the filesystem alike (`vfs::clean_path`; `win32/tests/path1`). |
| **1.0** | One damaged file can't take the accounts with it | ✅ | Done 2026-12-24 (`security/kept.rs`). The accounts and the owners' table are kept twice, with checksums; one bad byte used to erase every account at the next start. With both copies damaged nobody signs in and nothing is written over. Tested in QEMU with 21 kinds of damage (`tools/accounts_test/run.py`) |
| | Backups / versioning (your 3-phase ledger) | ❌ | See wishlist. |

## 5. Users and security

| | Requirement | Status | Notes |
|---|---|---|---|
| ✅ | Login with hashed passwords, lock screen, sign out | ✅ | PBKDF-SHA256 with 100k rounds. Since 2026-11-28 ([ACCOUNTS_DESIGN.md](ACCOUNTS_DESIGN.md)): a first-boot wizard instead of built-in accounts, account tiles, PINs, several sign-in steps, growing delays instead of a lockout, and a security log. Since 2026-11-29 admins can add sign-in methods as drivers. |
| **1.0** | Security Mode actually enforced on Win32 programs | ✅ | Done 2026-11-12 (`src/security/mode.rs`; WIN32_DESIGN.md A3). Each Windows program gets the signed-in user's role capabilities, and its children get its own. The NT services check them: writing, creating and deleting files, starting programs, ending another program or touching its memory outside its own family, the network beyond loopback, windows and 3D. Denials answer ERROR_ACCESS_DENIED / WSAEACCES and show a notification. Checked in QEMU with `win32/tests/w26/sec1.c`: as admin the output is identical to Windows (only an unrelated program's memory is refused), and as guest writes, deletes, new processes and the network are refused while reading and loopback work. git (add, commit, rm, log, status through cmd) runs as admin with no denials. Git Bash's fork wasn't run (no Git Bash on the test disk). Files have had owners since 2026-11-28 (section 4), checked beside the role. Since 2026-12-12 programs' data pages can't be executed (DEP), in both modes. |
| **1.0** | Credential storage (`CredWriteW` etc.) | ✅ | Done 2026-11-17: the Credential Manager functions and DPAPI, sealed by the signed-in user's master key from the key ledger (WIN32_DESIGN.md A5). Checked against Windows 11 and across a reboot. claude.exe still keeps its login in a plain file, as it does on Windows; Git Credential Manager and programs using DPAPI now have somewhere safe. |
| | Encrypted keys persist across reboots | ✅ | Done 2026-11-12. Rechecked first: `cen_persist_key` did write, but `cen_init` was never called (so there was no master key and every save failed). The master key was also re-derived from a timer at each boot, `cen_load_keys` parsed nothing, keys and nonces came from counters (predictable keys, and nonces that repeat after a reboot) and nothing ever saved a key. Now each user has a random master key in `/etc/keys/<user>/master.vmk`, encrypted with a key derived from their sign-in password. It's unlocked at sign-in, when their saved keys load, and forgotten at sign-out. A password change re-wraps it; an admin reset removes that user's saved keys, which can't be opened any more. Keys, salts and nonces come from a new kernel random pool (`entropy.rs`). Checked in QEMU with the `KEYS TEST` / `KEYS CHECK` terminal commands: a key saved in one boot decrypts its file after a reboot, and again after a password change. No feature saves keys yet: the clipboard's keys are per entry and stay in memory. |
| | Firewall / per-app network permission | ⚠️ | Since the native ABI's N9 ([NATIVE_ABI_DESIGN.md](NATIVE_ABI_DESIGN.md)): in Security Mode the firewall checks Windows programs' sockets (outbound allowed, inbound denied unless a rule allows it), with rules per program by file name in `/etc/firewall.txt` (`FIREWALL` in the terminal, administrators). Native apps reach only the hosts their manifest declares (`sec.endpoints`). Nothing asks the user when a program first connects, and a program in Performance Mode isn't checked. |
| | TLS certificate revocation | ❌ | |

## 6. Desktop and everyday UX

| | Requirement | Status | Notes |
|---|---|---|---|
| ✅ | Window manager, taskbar, launcher, snapping/tiling | ✅ | Also Alt+Tab, Windows-key shortcuts, a Start menu with pins, Search, tray flyouts, and windows that reopen where they were (2026-12-07). Since 2026-12-30: icons (drawn from the paths in `/ICONS.VSH`), one font, tips on the tray and window buttons, a grid of apps in Start, a question before Shut down, Restart and Sign out, and the whole PC's CPU use in the tray, all laid out in `SHELL.VSH`. In a VM. |
| ✅ | Notifications (toasts) | ✅ | Since 2026-12-07 with a notification centre: history, a calendar and Do not disturb. |
| ✅ | Terminal, cmd.exe, Git Bash | ✅ | The terminal has line editing, history and Tab completion since 2026-12-07. Since 2026-12-29 its window is a VSH script the user can restyle (`/system/apps/terminal/ui.vsh`), with tabs, terminals side by side, scrolling back, Ctrl+scroll zoom and optional wrapping; the plain window opens if the script can't be used. Checked in QEMU only. Since 2026-12-30 it also has a current folder, variables, pipes, Windows' commands and batch files, and VEILOS's own `cmd.exe` (`win32/cmd`) gives programs the same: batch files, `system()`, Node's `exec` and VS Code's terminal. One the user copies to `/cmd.exe` is used by programs in its place. |
| ✅ | Text editor, image viewer | ✅ | The editor has undo, find and replace, line numbers, word wrap, and UTF-8, UTF-16 and ANSI files (2026-12-07). |
| **1.0** | File manager that can copy, move, rename, delete, make folders, and drag-and-drop | ✅ | Done 2026-12-05/06: all of it, with sorting, an icon view and thumbnails, typed paths, a Recycle Bin, a sidebar with pinned folders, Open with, and copying in the background with progress and Cancel. The desktop's icons do the same. Since 2026-12-29 it opens at Home, Ctrl+Z (or Undo in the menu) puts back a move, a rename or a delete, and what VEILOS needs to start and look right can't be moved, renamed or deleted (`access.rs`, `NEEDED`). Its window is a VSH script the user can restyle since then too (`/system/apps/files/ui.vsh`), with a Unix or Windows style, and icons that can be changed for one file, all with an extension or a whole kind ("Change icon..."); the plain window opens if the script can't be used. Checked in QEMU only. |
| | Shortcuts to apps, files and folders | ✅ | Since 2026-12-29 (`gui/shortcuts.rs`, `gui/lnk.rs`): Windows' own `.lnk` files, read and made. "Add app shortcuts..." on the desktop's menu lists VEILOS's apps, installed apps and what Windows installers put in the Start Menu; "Add shortcut to desktop" is on files, folders and Start's apps, and dropping with Ctrl+Shift makes one. They show what they lead to with an arrow over it, and programs show their own icons. A shortcut to one of VEILOS's own apps can't be opened by a Windows program. Checked in QEMU only. |
| **1.0** | Settings app with working controls (display, network, sound, users, date/time) | ✅ | Done 2026-12-08; since 2026-12-29 a window of its own (`userland/settings_app.rs`, `/system/apps/settings/ui.vsh`) that moves, resizes, scrolls and has a taskbar button: Network, Display, Sound, Personalise, Accessibility, My account, Time and keys, Apps, Storage, Accounts (administrators) and System pages. Its look can be changed in VSH. The old panel (`SETTINGS.VSH`) opens in safe mode or if the window's script is broken. Window tiling and the clipboard are still set in `config.vsh`. Wi-Fi is joined in the tray's network flyout, which the Network page opens. |
| **1.0** | Keyboard layouts other than US | ✅ | US, UK, German, French AZERTY, Japanese, Dvorak, Programmer Dvorak, Colemak (`sys/keyboard_layout.rs`): a list per user and one for the sign-in screen, Win+Space and the tray switch, dead keys, AltGr, and Windows programs get each layout's virtual keys, HKL and KLID. |
| **1.0** | Time zone / local time | ✅ | Done 2026-12-07: 35 zones with daylight saving, whether the clock chip keeps UTC or local time, and setting the clock; Windows programs get the same answers. There's no automatic clock setting from the internet. |
| **1.0** | Unicode text: box drawing, symbols, accents, emoji fallback | ✅ | Since 2026-12-10. Fallback fonts in `/FONTS/FALLBACK` (Droid Sans Fallback for Chinese and Japanese, NanumGothic for Korean, Noto Color Emoji, Symbola; licences in `/FONTS/LICENSES.txt`), loaded on the first character the main fonts lack, by the kernel and by gdi32 (`C:\FONTS\FALLBACK`), character by character (`gfx/font.rs` `face_for`). Colour emoji from CBDT/CBLC bitmaps (PNG). East Asian wide characters take two cells in the terminal, the Text Editor and the console (`COMMON_LVB_LEADING_BYTE`/`TRAILING_BYTE`). Not done: VS16 colour emoji in the console, ligatures and complex scripts (Arabic, Indic shaping). |
| | Task manager: CPU and memory per program, end a hung program | ✅ | Since 2026-12-10 (`userland/task_manager.rs`; Ctrl+Shift+Esc, Start, `taskmgr`). CPU from per-process TSC accounting at each switch (`sched/kthread.rs`), memory from resident user pages, sortable columns, End task (your own programs, others need admin; logged). A window whose thread hasn't fetched waiting messages for 5 s shows "(Not responding)", and closing it asks End now / Wait. `KILL` uses the same path. Checked in QEMU with `win32/tests/w39` (hang1.exe). |
| | Screenshots | ✅ | Since 2026-12-07: Print Screen saves the screen and Alt+Print Screen the window, as a PNG in Pictures/Screenshots; since 2026-12-10 the picture also goes on the clipboard. |
| | DPI scaling | ✅ | Since 2026-12-10. 100%, 200% or 300% (Settings, Display; `DISPLAYS SCALE`; `scale=` in `/etc/display.cfg`), automatic by default: 200% from 1600 pixels high, 300% from 3200, never under 480 logical pixels. The desktop is drawn at the logical size and each display shows it enlarged (`gui/magnifier.rs` `Show`, with the magnifier on top); the pointer is drawn as big, and its speed on the display stays the same. Windows programs see the logical size (DPI-unaware, as Windows scales them). Not done: fractional scales (125%, 150%), scaling per display, drawing at the display's full resolution (the desktop is enlarged pixel for pixel, so text and pictures have the detail of 100%, only bigger). |
| | Basic accessibility (zoom, high contrast, keyboard-only navigation) | ⚠️ | Since 2026-12-10. Keyboard: Start, Settings and the taskbar with Tab, the arrows, Home/End, Enter, Space and Esc, with a focus ring (`gui/ui_runtime.rs`), once the Windows key opens Start or a shell element is clicked. High contrast: `/THEMES/HIGH_CONTRAST.VSH` (`high_contrast: true` outlines everything clickable, and Windows programs get its colours from `GetSysColor`, with `SPI_GETHIGHCONTRAST` on and `WM_SYSCOLORCHANGE` sent). Magnifier (`gui/magnifier.rs`): full-screen 2x to 8x around the pointer (Win+Plus, Win+Minus, Win+Esc, Settings), also on the sign-in screen. Text size (Settings, Accessibility): 100% to 200%, offered only up to what the main display holds at the shell's 1024x768 design. It applies to the shell and to the fonts Windows programs get (`SPI_GETNONCLIENTMETRICS`). The kernel's own apps (File Manager, Task Manager, ...) keep their size: that comes with DPI scaling. No screen reader, sticky keys or caret-following magnifier.

## 7. Apps and getting things done

| | Requirement | Status | Notes |
|---|---|---|---|
| **1.0** | **A web browser** | ⚠️ | VEILOS gets one for whoever asks (2026-12-29): Start → "Get a browser" downloads Brave from its maker, checks its signature, installs it and says when there's a newer one (BROWSER_DESIGN.md, "Get a browser"); checked in QEMU from GitHub to a page over HTTPS with its sandbox on, and after a reset. Not on a real PC yet. How it got there, and the plan: [BROWSER_DESIGN.md](BROWSER_DESIGN.md) (2026-12-21): Chromium first (Chrome, Edge, Brave), drawn in software, then its sandbox, then the GPU. Measured that day: Chromium loads and starts, and stops early in its start-up. Since then, memory is committed per page, completion ports and pipes behave as Windows' do (stage B2, 2026-12-22), and all of the test rig's Node checks pass. Stage B3 (2026-12-22): unmodified Chromium runs headless with all its processes, and loads, prints and draws a page over HTTPS; there's a `dwrite.dll`. Stage B4 (2026-12-22): Chromium runs in its own window, with mouse, keyboard, scrolling, menus, tabs and pointer lock. Stage B5, in part (2026-12-23): sound, file dialogs, downloads, and a profile kept from one start to the next; Chrome worked with ten busy tabs for an hour (2026-12-24). A tab that crashed in some runs did so by a fault of QEMU's (8.1 to 8.2.5, 9.0.0 and 9.0.1), not of VEILOS's. Stage B6, in part (2026-12-25): it runs in its window with its sandbox on, and a renderer's token opens nothing of the user's. Its network process has an AppContainer where Chrome's folder lets containers read it, as `C:\Program Files` does (the same day). Edge and Brave do all that Chrome does in the test rig, and had their hour with ten tabs (2026-12-25). That ends B5. Still open: the rest of B6, and drawing with the GPU. |
| **1.0** | Play music/video | ⚠️ | Music since 2026-12-23 (`userland/music_player.rs`, `userland/audio/`): a built-in player for WAV, MP3, FLAC and Ogg Vorbis, with seek, volume, a playlist from the file's folder, tags and cover art; double-clicking a sound file opens it. Its decoders match ffmpeg and libvorbis on the host (`tools/audiotest`), and QEMU's captured sound matches them bit for bit. Not tried on real hardware. No video. For Windows programs, `winmm` (waveOut, PlaySound, Beep, MessageBeep) works since 2026-11-11, and HDMI sound through the GTX 745 since 2026-12-22 (with NVIDIA's driver loaded; stereo). A Windows player (e.g. VLC or mpv) would also want WASAPI, which is there since 2026-12-23 as far as Chrome uses it (`mmdevapi.dll`), or DirectSound, which isn't. |
| | PDF viewer | ✅ | Built in (`src/userland/pdf`, `pdf_viewer.rs`): opens from the File Manager; zoom, find, select and copy, passwords. Not JPEG 2000, JBIG2 or mesh gradients, and no form filling, links or printing. Compared with poppler and fuzzed by `tools/pdftest`. |
| | Zip/unzip in the GUI | ✅ | Extract here, Extract to folder and Compress to zip on the File Manager's and the desktop's menus, a window to browse a zip and extract some of it, ZIP and UNZIP in the terminal. Stored and deflate, ZIP64; checked against Info-ZIP, 7-Zip and Python. No encrypted zips. |
| ✅ | Classic Win32 GUI programs, console programs | ✅ | Notepad, regedit, cmd, git, cargo, curl, claude.exe. |
| **1.0** | Install software: run common Windows installers (NSIS/Inno setup.exe, MSI) or a package manager that works | ⚠️ | Portable copy-and-run works, and VEILOS installs a browser itself (above). NSIS and Inno Setup installers, 64-bit and 32-bit, and MSI packages install, run and uninstall (2026-12-29; WIN32_DESIGN.md, "Installers"), Node.js' own MSI among them; checked in QEMU, not on a real PC. 32-bit programs run through `wow64.exe`, tried with installers and small programs only. The old `pkgmgr.rs`/`app_repo.rs` (a list of packages that installed nothing, with a keyless "signature") were removed on 2026-12-22. The native package format (`.vpk`, NATIVE_ABI_DESIGN.md §11) now installs signed apps per user with `PKG` or by opening the file (and an installed app can check itself against its install record: `sec.self_check`). |
| **1.0** | Update VEILOS itself | ⚠️ | `UPDATE <disk>` or the Install VEILOS window upgrades an installed VEILOS (UEFI or BIOS) from a newer one started from a stick, keeping users, homes and settings, also when the kernel has grown (disks installed since 2026-12-24). Since 2026-12-24 an installed VEILOS (UEFI) also updates itself from the GitHub release, with `UPDATE CHECK`/`DOWNLOAD`/`APPLY` or in Settings, System: HTTPS with the certificate and its revocation checked, SHA-256, a download that resumes, installed at the next start, and back to the old system if the new one doesn't reach a desktop that stays up (UPDATE_DESIGN.md). Only when an administrator asks. Test builds, apart from releases, for who turns them on, with a way back to the build before (UPDATE_DESIGN.md, Test builds). Tested in QEMU against a local server; still to do: a first update from GitHub, one on a real PC, and the owner's signing key. BIOS disks can only check. |
| | Games (D3D/OpenGL) | ⚠️ | Direct3D 9, Direct3D 11 (feature level 11_0) and OpenGL 1.1 are done on the CPU's multi-core renderer (WIN32_DESIGN.md G5, 2026-11-17), and OpenTTD 15.3 runs unchanged. Demanding games need the GPU: see the GPU row in section 2. |

## 8. Networking

| | Requirement | Status | Notes |
|---|---|---|---|
| ✅ | DHCP, TCP/UDP, DNS, TLS (rustls + Schannel) | ✅ | |
| | IPv6 | ❌ | |
| | Overlapped sockets, `AcceptEx`/`ConnectEx` | ✅ | Done 2026-12-22 (`nt/sockio.rs`): they stay pending, and end at the event or completion port. Node listens and connects on 127.0.0.1 with them. Completion routines aren't supported yet. |
| | Network settings UI that's real | ✅ | Done 2026-12-07: DHCP or a static address, DNS servers and status, in Settings, the tray's flyout and `NET`. IPv4 only. Wi-Fi networks are joined in the flyout (2026-12-29). |

---

## Shortest path to 1.0, roughly in order

Done since the first version of this list: UEFI boot, USB, a real PC, power-off and sleep, sound, the settings, the file manager, keyboard layouts, time zones and a crash-safe filesystem. What's left:

1. **The browser on a real PC**, and drawing with the GPU. It runs, and VEILOS gets it, in QEMU.
2. **Installing software**: common Windows installers, or a package manager that works.
3. **Finish updating VEILOS**: updates from inside the OS.
4. **DirectSound**, and WASAPI beyond what Chrome uses, for Windows media players.
5. **More real hardware**: NVMe and the Ethernet drivers on real devices, and a second PC.
6. **Soak test and speed** on real hardware.

---

# Your wishlist (from `ideas.txt`, `goal.md`, `VEILOS_DESIGN.md`)

## Core design goals

| Goal | Status | Notes |
|---|---|---|
| Windows program compatibility | ✅ ⚠️ | Very far along for console and classic GUI programs (W1-S6). Games, 3D and modern UI frameworks aren't there yet. |
| Own native format alongside Windows' | ✅ | Native VEILOS apps ([NATIVE_ABI_DESIGN.md](NATIVE_ABI_DESIGN.md), steps N0 to N10): PE programs that import only `veil.dll`, with a manifest of what they may do, signed `.vpk` packages installed per user in the background (a developer key can hand an app over to a new key), and an SDK for C and Rust ([`sdk/README.md`](sdk/README.md)). The older `vnr.rs` / `game_sdk.rs` are still only initialised and never used. |
| Security Mode / Performance Mode live switch | ⚠️ | Since 2026-11-12 the two modes differ in speed and protection, not just in capability bits (WIN32_DESIGN.md A4; `MODE SECURITY|PERFORMANCE` in the terminal). Performance Mode: write-back disk cache flushed within a second (64 MiB), quiet logging, a longer time slice for the focused program, and Windows' own rules between a user's processes. Security Mode: write-through disk, the full audit trail in the serial log and `/var/log/audit.log`, every capability check, and `/system` and `/etc` changed only by root's programs. Both: SMEP, freed memory wiped. Measured in QEMU (`win32/tests/w28/bench1`): Performance Mode is 2.0x faster creating and writing files and 6x faster starting programs, and the same on everything else. Security Mode costs nothing measurable against how VEILOS ran before. Since 2026-11-14 also ASLR (per boot, both modes), W^X in Security Mode (code generators and MSYS2/Cygwin programs exempt) and SMAP (both modes); Git Bash, claude.exe and git still work in Security Mode. The ring-0 `policy::run_task` stays unused: running programs in ring 0 was ruled out. |
| Deep-root customisation (behaviour, not just colours) | ⚠️ | VScript (`config.vsh`, `SHELL.VSH`, themes) drives the shell, snapping and clipboard. Scheduler and policy customisation isn't exposed. |
| Adaptive Resource Engine (learns app usage) | ⚠️ | Since 2026-11-11 the profiles learn: every process exit records its session (`loader::on_process_exit`) and saves `/SCHEDPRO.BIN`. They are read back once the disk is mounted (before, the load ran before storage existed and always found nothing). Checked in QEMU across a reboot. Still open: the scheduler tracks one session at a time (a child process replaces its parent's), and whether a learned priority changes how threads are actually scheduled hasn't been checked. |
| Cluster Mode / VEIL-MESH (delegate, compute, offload, storage, controller, hub nodes) | ⚠️ | `distributed.rs`, `task_capsule.rs` and `checkpoint.rs` exist, with an offload policy in `config.vsh`. The audit found screen capture and input injection faked and the mesh GPU backend deferred. Node types other than offload/compute aren't there. Nodes must be paired (native ABI N5): DFS and remote exec are authenticated and encrypted, and unpaired nodes are refused. Native apps can offload mesh kernels to paired nodes (N6, `net/mesh_kernel.rs`), with a local rerun when a node fails. A laptop and a desktop paired over a home Wi-Fi router, ran commands on each other and copied files (2026-12-23). Paired nodes keep `/mesh` in sync (`mesh_sync.rs`). They reach each other over a cable before Wi-Fi, and through a node that's on both when they share no network (`mesh_relay.rs`). Two real PCs moved from the cable to Wi-Fi and back as it was pulled and put back (2026-12-23); going through a third node is checked with three VMs only. They share real work over a cable (`tests/mesh_bench.exe`, 2026-12-24: up to 2.9x from the laptop). The mesh always keeps a Controller, roles and app permissions last across restarts, and `MESH GAIN` sets how much faster work has to get before it's shared. With `MESH SLEEP` a PC sleeps when idle and is woken over the cable when there is work for it (`mesh_sleep.rs`; two VMs, not yet two real PCs). Since 2026-12-29 the Mesh Manager is a map of the mesh that VSH can restyle (`userland/mesh_manager.rs`, `/system/apps/mesh/ui.vsh`): lines for who reaches whom, and Hubs that PCs can be put under (`mesh_links.rs`, `MESH LINK`). Checked with six VMs (`tools/mesh_test`), not yet with real PCs. A Hub only arranges the map so far: work isn't sent by way of it. |
| Anti-cheat compatibility / hypervisor | ❌ | Games that need EasyAntiCheat or BattlEye don't run. Each brings its own Windows kernel driver, and nothing has been done to load either one. `anticheat.rs`, which answered made-up driver calls with "no cheats found" and which nothing could reach, is gone (2026-12-25). `hypervisor.rs` is still a scaffold. |

## ideas.txt master list

**Core UX foundations**
- [x] Unified Settings Hub *(Settings, with search through the Search box; window tiling and the clipboard are in `config.vsh`)*
- [x] Consistent window manager: tile snapping, snap lines, magnetic edges *(`WindowSnapMode` Magnetic/Sticky/Slippery/Off, `WINDOW_TILES`)*
- [x] Global search palette *(Search, or Win+S: apps, settings, files and commands, 2026-12-07)*
- [~] Notification centre *(toasts with categories and a history, 2026-12-07; no grouping or per-app controls)*
- [~] Package manager GUI *(native apps: the install dialog when a `.vpk` is opened, `PKG` in the terminal, and Start → Packages (only a count); no store or browser of available apps; see §8, "Install software")*
- [~] User profiles and permissions *(users, roles and login are real; per-app permissions aren't enforced on Win32)*

**Premium UX**
- [~] Universal command palette *(Search runs terminal commands and opens settings; not every OS action)*
- [~] Adaptive theming engine *(VScript themes, `THEMES/DARK.VSH`; no dynamic or per-app themes)*
- [~] Unified file dialogs *(since 2026-12-29 Windows programs' Open and Save windows are the File Manager's, in the same look; VEILOS apps can't ask for one yet)*
- [ ] Quick actions bar (screenshots, clipboard history, screen recording) *(clipboard history and screenshots exist; the bar and screen recording don't)*
- [ ] Multi-desktop workspaces
- [~] Smart window layouts *(ratio tiles via `WINDOW_TILE_SIZE_RATIO`; no golden-ratio/70-30 presets)*

**Experimental / unique**
- [~] Per-app sandboxing controls *(`sandbox.rs`/`capability.rs`; no UI, not applied to Win32)*
- [~] Live system introspection *(`DEVICES`, `WORKERS`, a PC sampler and `debugger.rs`; no visualiser)*
- [ ] Modular shell layers
- [ ] Native overlay system
- [ ] Task-oriented workflows
- [ ] AI-assisted system tuning
- [ ] Deep customisation profiles (Gaming/Privacy/Creator/Low-power)
- [x] Unified clipboard timeline *(history log, `CLIPBOARD_LOG_SIZE`; previews are text only)*
- [~] VEIL-MESH *(see above)*
- [ ] 3-phase ledger (directory ledger, directory metadata ledger, system ledger) *(no ledger code in the FS; the only "ledger" is the encryption key ledger)*
- [~] Custom VEIL file types with native encryption *(`encryption.rs` exists, and its keys persist since 2026-11-12; no file type)*

**Developer-focused**
- [~] Syscall inspector *(serial logging, `debugger.rs`; nothing live)*
- [x] Rust tooling integration *(cargo and rustc run on VEILOS, S2; no native debugger)*
- [~] Unified logging framework *(Logs shows the security and audit logs, crash reports and hardware errors since 2026-12-07; the kernel log is `DMESG`, and apps have no shared log)*
- [~] Virtualised test environments *(`hypervisor.rs` scaffold)*
- [ ] Custom file format integration (previews, metadata, encryption)

**Personality and behaviour**
- [ ] Personality profiles
- [ ] Predictive workspace flow
- [ ] Zero-latency windowing (<5 ms input-to-pixel) *(not measured)*
- [ ] Deep freeze sessions (save/restore OS state)
- [ ] Semantic file system (tags, projects)
- [ ] Per-window security zones
- [ ] Live kernel controls (scheduler/memory/I/O)
- [ ] Composable UI blocks *(SHELL.VSH elements are a start)*
- [ ] Context-aware command palette
- [ ] Instant app virtualisation
- [ ] Self-healing system *(only the registry: a damaged file is kept as `registry.bad`)*
- [ ] Native game overlay framework

**Clipboard and data safety**
- [x] Secure clipboard channels: Public, Private, Sensitive, App-restricted
- [ ] Secure drag-and-drop channels *(checked 2026-11-17: there never was drag-and-drop channel code, in the tree or its history. The channels (PUBLIC, PRIVATE, SENSITIVE, APP_RESTRICTED) are the clipboard's (`clipboard.rs`, encrypted). Drag-and-drop is the desktop copying a file between File Manager windows or to the desktop; since 2026-11-17 it checks the signed-in user may write there (a guest can't, and in Security Mode only root changes /system and /etc), as their programs must. Since 2026-12-10 Windows programs' OLE drag-and-drop works, between programs and with the desktop (WIN32_DESIGN.md A6); it has no channels of its own.)*

**Smart security UX**
- [~] Smart error explanations *(missing-import errors name the function; nothing more general)*
- [ ] Live file metadata inspector
- [ ] Process personality profiles

**System hygiene**
- [ ] True app uninstallation
- [ ] System hygiene dashboard
- [ ] Automatic workspace cleanup
- [ ] Cold-boot resume

**Windowing**
- [ ] Universal back/forward navigation
- [ ] Drag-anywhere window movement
- [x] Magnetic window edges
- [ ] Window intent modes

**File explorer**
- [ ] Predictive file actions *(a "frequent files" list exists)*
- [ ] Intent-based file actions
- [ ] Smart explorer tabs
- [ ] Cross-app panels
- [ ] Cross-app undo history

**Predictive and adaptive**
- [ ] Predictive performance boosts
- [~] Adaptive performance scheduler *(see Adaptive Resource Engine)*
- [ ] Adaptive UI density
- [ ] Intent-based notifications

**Tally (ideas.txt list):** 7 of 62 done, 16 partly done, 39 not started.
