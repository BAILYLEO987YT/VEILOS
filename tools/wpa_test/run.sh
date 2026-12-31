#!/usr/bin/env bash
# tools/wpa_test/run.sh [hostapd source folder]
#
# Joins networks of a real access point's software, hostapd, with the kernel's
# own code for it (bss.rs, sae.rs, wpa.rs, pmf.rs), on Linux and without a
# radio: driver.c is hostapd's radio, a socket that
# tools/hosttests/tests/wifi_hostapd.rs is at the other end of.
#
# Without a folder, the source comes from the distribution (Debian, Ubuntu:
# apt-get source, which needs a deb-src line). Needs gcc and libssl-dev.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
out="$here/../hosttests/target/hostapd"
mkdir -p "$out"
if [ ! -d "$out/src" ]; then
  src=${1:-}
  if [ -z "$src" ]; then
    (cd "$out" && apt-get source --download-only wpa && dpkg-source --no-check -x wpa_*.dsc download)
    src="$out/download"
  fi
  cp -r "$src" "$out/src.new" && mv "$out/src.new" "$out/src"
fi
if [ ! -x "$out/hostapd" ] || [ "$here/driver.c" -nt "$out/hostapd" ]; then
  cp "$here/driver.c" "$out/src/src/drivers/driver_none.c"
  printf '%s\n' CONFIG_DRIVER_NONE=y CONFIG_SAE=y CONFIG_IEEE80211W=y CONFIG_TLS=openssl CONFIG_NO_RADIUS=y > "$out/src/hostapd/.config"
  make -C "$out/src/hostapd" -j"$(nproc)" hostapd > "$out/make.log" 2>&1 || { tail -30 "$out/make.log"; exit 1; }
  cp "$out/src/hostapd/hostapd" "$out/hostapd"
fi
cd "${TMPDIR:-/tmp}"
HOSTAPD="$out/hostapd" cargo "+${HOSTTESTS_TOOLCHAIN:-nightly-2026-05-11}" test --quiet \
  --manifest-path "$here/../hosttests/Cargo.toml" --target x86_64-unknown-linux-gnu \
  --target-dir "$here/../hosttests/target/test" --test wifi_hostapd -- --nocapture
