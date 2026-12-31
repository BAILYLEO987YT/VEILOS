VEILOS
======

An operating system that runs in QEMU, a free virtual machine. You don't need
Rust or anything else; this folder has everything except QEMU itself.

1. Install QEMU (once)
   Windows  https://www.qemu.org/download/#windows  (64-bit installer, default options)
   macOS    brew install qemu
   Linux    sudo apt install qemu-system-x86   (or your distro's QEMU package)

2. Start VEILOS
   Windows  double-click run-windows.bat
   macOS / Linux  open a terminal in this folder and type:  sh run.sh

3. Create your account
   The first boot opens a setup wizard. It asks for your keyboard layout and
   time zone, then for a username, and a password or PIN (or none). There are no built-in logins. It also offers a recovery key:
   write it down, as it's shown only once.

VEILOS gets 4 GB of your PC's memory while it runs, which a web browser needs.
On a PC with 8 GB or less, change "-m 4G" to "-m 1G" in the script you start it
with; everything but the browser runs in that.

4. Get a web browser (if you want one)
   VEILOS comes without one. Start, "Get a browser" downloads Brave from its
   maker (about 250 MB), checks that it's really theirs, and puts it in Start.
   VEILOS looks once a day whether there's a newer version, and tells you.

The first boot can take a minute or two; VEILOS runs emulated, so it's slower
than it would be on real hardware. VirtualBox and VMware aren't supported yet.

Sharing files with VEILOS
   The launch scripts make a folder called "shared" next to them. Whatever is
   in it when VEILOS starts appears inside VEILOS at /mnt/d1p0 (read-only).
   To install an app you built (a .vpk file), put it in "shared", start
   VEILOS, open a terminal and type:  PKG INSTALL /mnt/d1p0/yourapp.vpk
   To make one, app or game: VEILOS-SDK-Windows.zip or -Linux.zip, from where you got this.
   Files added while VEILOS is running show up after a restart. Keep the
   folder under 500 MB: with more, QEMU stops at once with "Directory does
   not fit in FAT16" (empty the folder and start again).

Files you make inside VEILOS are saved in veilos.img, which is the whole
system on one disk. To start over, unzip a fresh copy. If something goes wrong,
serial.log in this folder has the boot messages; send it along with your report.

veilos-uefi.img is the same disk for UEFI firmware (QEMU with OVMF, or a PC);
veilos.img boots through the BIOS. The launch scripts use veilos.img.
On a PC, VEILOS can install itself to a disk, which it erases, and update
itself from there (Settings, System). Read the warnings first:
https://github.com/BAILYLEO987YT/VEILOS#install-and-update

Built from commit: see VERSION.txt
