# Updating VEILOS from inside VEILOS

Code: `src/sys/update/`, `src/net/https/`, `tools/bootselect`, `tools/mkupdate.py`,
`tools/release_key.py`. Tests: `tools/update_test`.

An administrator asks for each step, in Settings (System, Updates) or with
`UPDATE CHECK`, `DOWNLOAD`, `APPLY`, `CANCEL` and `STATUS`. VEILOS never looks
for, fetches or installs an update otherwise. `UPDATE <disk>` is something else:
it upgrades another disk's VEILOS from the running one (`sys/install.rs`).

## Which build is newer

`build.rs` puts the commit and its time in the kernel. The later commit time is
the newer build (CI checks out one commit, so commits can't be counted there).
An older or equal release is never offered.

## The release

`tools/package_release.sh` makes these beside `VEILOS.zip`, which is unchanged:

- `VEILOS-update.txt`: commit, time, size and SHA-256 of the package
- `VEILOS-update-<commit>.zip`: loader, kernel, the volume's files, and
  `files.txt` with the SHA-256 of each
- `VEILOS-update.sig`, once releases are signed

VEILOS asks `releases/latest/download/` for them. `/etc/update.conf` can name
another server (`server=https://.../`) and the only CA to trust for it
(`ca=/path.der`); only the system can write there, and `UPDATE STATUS` shows it.

## The connection

`net/tls.rs` verifies no certificate and can't carry data after its handshake, and
embedded-tls keeps the server's chain to itself, so a check can't be added. Updates
use `net/https`: rustls, TLS 1.3 only, with rustls-webpki checking the chain up to
Mozilla's roots, the name, the dates and the CA constraints. Redirects are followed
to https only. A connection cut without TLS's own ending counts as cut.

Not checked: revocation.

## What it guarantees

Without signing, an update is as safe as the GitHub account, its Actions and the
web's certificate authorities. The SHA-256 comes from the same place as the
package, so it catches damage, not someone who can change the release.

### Signing

Off until the owner makes the keys; no key exists yet. An offline Ed25519 root key
approves a release key for a limited time; CI signs with the release key. Losing
the CI secret then costs one release key, which expires, not the root.

    python3 tools/release_key.py root /safe/place/root.pem
        # the line it prints goes into src/sys/update/root_key.txt
    python3 tools/release_key.py release /safe/place/root.pem release.pem --days 365
        # release.pem: the GitHub secret VEILOS_RELEASE_KEY, then delete it
        # commit tools/release/release-key.txt

A VEILOS built with a root key takes only signed updates. Builds from before don't
look at the signature, so they can still update to the first signed one. Before
the release key runs out, make another with the same root key. If the root key
is lost, installed systems need `UPDATE <disk>` from a stick.

A release key that has leaked can be used until its date: there is no way to take
it back sooner except a new root key.

## Installing

1. **Download**, resumed with Range after a dropped connection or a power cut, to
   `/var/update`. The whole file's SHA-256 is checked before it is opened.
2. **Prepare.** Every file is unpacked beside the system and checked, each file it
   replaces is copied and the copy checked, and the new kernel goes to
   `/boot/<commit>/`. Nothing installed has changed; the disk being full stops here.
3. **Apply**, at the next start, by the *old* kernel before anything else reads the
   volume: the files are copied into place, the new kernel is given one try, and
   the PC restarts. Contents are told by hash and nothing is moved, so after a power
   cut it is simply run again (three times at most, then the old files go back).
4. **Try.** The new kernel has proved itself when the desktop has been up 10 s after
   sign-in. Then the boot record makes it the one to start, and what is left over goes.

As with `UPDATE <disk>`, `/etc`, `/home`, `/var`, `/tmp`, `/net` and `/config.vsh` only
get files they lack. Unlike it, files the new build no longer has are removed only
if an online update brought them and they are unchanged since.

## Falling back

The boot partition has no room for a second kernel, but the bootloader reads its
kernel from the device it was loaded from. `tools/bootselect`, a 10 KB UEFI program,
is what the firmware starts. It starts the bootloader beside it
(`veilos/loader.efi`), or one from `/boot/<slot>` on the same disk's VEILOS volume as
if that folder were a device.

It goes by `veilos/bootsel.dat` (`src/sys/update/record.rs`): the slot that works, the
slot on trial, and the tries left, in two sectors written in turn with a CRC. The try
is counted down **before** the new kernel starts, and if that can't be written it
isn't started. So however a try ends, the next start is the old kernel, which puts
the old files back and says so.

| The new build... | What happens |
|---|---|
| can't be loaded | the selector starts the old one at once |
| crashes the PC in its first instructions | the PC resets; the old one starts |
| hangs before the volume is mounted | someone must reset the PC; the old one starts |
| panics later | the report is shown and saved, and it restarts by itself after 8 s |
| never gets to the sign-in screen | restarted after five minutes (from the second CPU) |
| is shut down or restarted properly first | it gets another try |

### With safe boot (`sys/recovery`)

The two count different things and can live side by side. The boot record must stay
the updater's: it also covers builds that die before a volume is mounted, which
`/etc/boot.state` can't. To join them, `update::tick` could take
`recovery`'s "good start" as its proof instead of its own timer, and recovery's
screen could stay away while `update::on_trial()`.

## Limits

- UEFI installations only. A BIOS image can check, and says why it can't go on.
- A VEILOS from before this has no selector: update it once from a stick.
- The selector and the boot partition's own kernel are replaced only by
  `UPDATE <disk>`. That kernel is the last resort if both slots are gone, and
  gets older with every online update.
- What a new build changed in `/etc` or a home folder during a failed try stays.
- The volume must be FAT32, and the firmware must read it (every UEFI must read
  FAT). If it can't, the try fails and nothing is lost.
- About 165 MB must be free.

## Testing

    sh tools/update_test/build.sh builds
    python3 tools/update_test/run.py builds good panics dead hangs stalls early copy cuts full settings
    bash tools/update_test/signing.sh
