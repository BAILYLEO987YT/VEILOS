# Updating VEILOS from inside VEILOS

**Status: work in progress. Nothing here works yet.** Written so far: the new
dependencies in `Cargo.toml` and `src/net/https/crypto.rs` (rustls's crypto
provider), which isn't in the module tree and has never been compiled.
Everything below is the plan, except "What was found".

## What was found

- `src/net/tls.rs` verifies no certificates (embedded-tls `UnsecureProvider`),
  seeds its keys from the PIT tick count, and `tls_send`/`tls_recv` make a new,
  key-less connection each call, so it can't carry data. Nothing calls it.
  embedded-tls keeps the server's chain private, so a verifier can't be added
  from outside; its own compares only the subject's CN.
- The EFI System Partition is sized to the kernel (1 to 2 MiB spare): no room
  for a second kernel on any installed disk, but enough for a small selector.
- The bootloader's UEFI stage opens `kernel-x86_64` through its LoadedImage's
  DeviceHandle (device path, then SimpleFileSystem), so a selector can start an
  unchanged loader and kernel from any folder of a FAT volume.
- `block::choose_root` finds `/` by looking for the running kernel in a boot
  partition; it must also look in `/boot/<slot>/` on a VEILOS volume.
- FAT on `main`: a rename is two entry writes and an overwrite is in place, so a
  cut can leave two names on one chain, or a torn file. Swarm session 01's
  journal changes that; this must be safe with and without it.
- CI checks out one commit: a commit count can't order builds. Commit time can.

## Plan

1. **HTTPS** (`src/net/https/`): rustls + rustls-webpki + Mozilla's roots, TLS 1.3
   only, entropy pool randomness, own TCP socket, yielding while it waits.
   https-only redirects, Range, timeouts. `/etc/update.conf` can name another
   server and CA (the local tests need it); STATUS shows when it does.
2. **Release**: beside `VEILOS.zip`, unchanged, a manifest (commit, commit time,
   size, SHA-256) and a package (loader, kernel, system files, hash of each).
3. **Signing**: an offline Ed25519 root key signs a short-lived release key that
   CI holds. Off while the root public key file is empty; required once it isn't.
4. **Boot selector** (`tools/bootselect`, a UEFI program as `bootx64.efi`; the
   loader moves to `veilos/loader.efi`). Two CRC'd records in one file on the ESP,
   written in turn: good slot, slot on trial, tries left. A try is used up on disk
   before the new kernel starts, so any failure goes back to the good slot.
5. **Prepare**: resume and hash the download, unpack to `/var/update`, check every
   hash, copy each file to be replaced to a verified backup, put the kernel in
   `/boot/<slot>/`. A full disk stops it here, with nothing installed changed.
6. **Apply**, early in the next start, by the old kernel: copy files into place
   (hash-checked copies, never renames, so repeating it is safe), arm the trial,
   restart. `/etc`, `/home`, `/var`, `/tmp`, `/net`: only what is missing, as UPDATE does.
7. **Confirm** when the desktop has been up 10 s after sign-in. A clean shutdown at
   the sign-in screen allows another try. A panic on trial restarts by itself; the
   watchdog resets a trial that never reaches sign-in. Otherwise the old kernel
   puts the backups back and says so.
8. **Surface**: `UPDATE CHECK/DOWNLOAD/APPLY/CANCEL/STATUS` and Settings, for
   administrators (`Action::AdminTask`), with no automatic checks. `/boot` and
   `/var/update` become protected paths.

Known limits to state: UEFI/GPT installs only (BIOS images can check, not apply);
the selector itself is only replaced by `UPDATE <disk>`; settings a new build
rewrites during a failed trial aren't put back; a hang before `/` is mounted
needs the user to restart the PC.

Tests to write: QEMU + OVMF against a local HTTPS server: a good update with data
kept, tampered file, wrong hash, dropped connection, full disk, power cut during
apply, a new build that fails to start.
