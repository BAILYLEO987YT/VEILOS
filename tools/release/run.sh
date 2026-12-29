#!/bin/sh
# Start VEILOS in QEMU on Linux or macOS:  sh run.sh
# Needs QEMU:  Linux   sudo apt install qemu-system-x86   (or your distro's package)
#              macOS   brew install qemu
cd "$(dirname "$0")" || exit 1

QEMU=$(command -v qemu-system-x86_64) || {
    echo "QEMU isn't installed. Linux: sudo apt install qemu-system-x86   macOS: brew install qemu"
    exit 1
}

# Emulated by default: VEILOS currently hangs before the kernel starts under
# KVM (as it sometimes does under Windows' WHPX). To try KVM on Linux anyway:
#   VEILOS_ACCEL=kvm sh run.sh
ACCEL="-accel tcg,thread=multi"
if [ "${VEILOS_ACCEL:-}" = kvm ] && [ "$(uname -s)" = Linux ] && [ -r /dev/kvm ] && [ -w /dev/kvm ]; then
    ACCEL="-accel kvm $ACCEL"
fi

# Sound: an Intel HD Audio card played through the host's sound system
# (PulseAudio, which PipeWire also serves, on Linux; Core Audio on macOS).
# For none:  VEILOS_AUDIO=none sh run.sh
AUDIO=${VEILOS_AUDIO:-pa}
[ "$(uname -s)" = Darwin ] && AUDIO=${VEILOS_AUDIO:-coreaudio}
# With no PulseAudio server to talk to (a server, a container, a CI runner),
# QEMU's "pa" backend makes QEMU exit before VEILOS starts: run silent.
if [ "$AUDIO" = pa ] && [ -z "${VEILOS_AUDIO:-}" ] && [ -z "${PULSE_SERVER:-}" ]     && [ ! -S "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/pulse/native" ]; then
    echo "No PulseAudio server found: starting without sound (VEILOS_AUDIO=pa to force it)."
    AUDIO=none
fi

# The "shared" folder next to this script is a second disk in VEILOS,
# read-only, at /mnt/d1p0: put files there (an app's .vpk, say) before
# starting VEILOS. QEMU presents it as a FAT disk ("fat:rw:" because its
# hard-disk device takes no read-only drive; VEILOS writes only to its own
# volume), so it must stay under 516 MB (QEMU stops with "Directory does
# not fit in FAT16" otherwise).
mkdir -p shared
echo "Starting VEILOS. The first boot can take a minute or two."
echo 'It asks you to create your account the first time.'
# 4 GB of memory and these CPU features are what a browser needs.
# shellcheck disable=SC2086
exec "$QEMU" -cpu qemu64,+ssse3,+sse4.1,+sse4.2,+popcnt,+rdrand,+arat -smp 4 -m 4G $ACCEL \
    -vga std \
    -device usb-ehci,id=usb -device usb-tablet,bus=usb.0 \
    -drive id=disk,file=veilos.img,if=none,format=raw \
    -device ahci,id=ahci -device ide-hd,drive=disk,bus=ahci.0,bootindex=0 \
    -drive id=shared,file=fat:rw:shared,if=none,format=raw -device ide-hd,drive=shared,bus=ahci.1 \
    -netdev user,id=net0 -device virtio-net-pci,netdev=net0 \
    -audiodev "$AUDIO",id=snd0 -device intel-hda -device hda-output,audiodev=snd0 \
    -serial file:serial.log \
    "$@"
