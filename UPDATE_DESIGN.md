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

**Revocation** (`net/https/revocation.rs`, with the crate Schannel uses): stapled
answers, OCSP and CRLs, for the whole chain. A certificate known to be revoked is
always refused. When it can't be found out:

- *No answer came*: refused, until releases are signed. The certificate is then
  all that says an update is VEILOS's, and whoever holds a revoked one and sits in
  the way can also keep the answer from coming. An update can wait. With a root key
  built in, a wrong server can't make an update VEILOS takes, and it goes on.
- *The certificate names nobody to ask*: accepted. Only the authority that issued
  it can leave that out, as is done for certificates that last a few days.

## Test builds

An administrator can ask for test builds: Settings (System, Updates) or `UPDATE
TEST ON`, which puts `channel=test` in `/etc/update.conf`. The steps are the same,
and so is what is kept: users, home folders, settings, a browser that was got and
its caches. `UPDATE TEST OFF` looks for releases again; the next one replaces the
test build.

**Making one.** Give one pull request the label `test-build`
(`.github/workflows/test-build.yml`). Its branch is built, booted in QEMU and
published as the prerelease `test-build`, again with every push. There is one test
build at a time: the last one built. `releases/latest` never is a prerelease, so a
VEILOS that wasn't asked for test builds doesn't see them; `channel=test` in the
description and in the kernel (`VEILOS_CHANNEL`) keeps either from being taken for
the other. The branch must have this code: the way back is the test build's work too.

**Which is newer** doesn't matter to or from a test build: the one there now is
offered, if it isn't this one. From release to release the rule above stands.

**Signing.** Test builds aren't signed. A key for them would have to be readable by
every branch's workflow, so it would say no more than that somebody could push to
the repository, which GitHub's account says already; and the release key stays with
`main`. So a test build is as safe as the GitHub account and HTTPS, for the PCs that
chose them only, and the server's certificate is checked as strictly as before
signing (*Revocation*, below). A VEILOS with a root key takes no unsigned *release*,
a test build with one doesn't either.

**Going back.** A release that has proved itself is there to stay. A test build may
go wrong later, so the build before it is kept: its kernel, and the copies of the
files that were replaced (`/var/update/previous.*`, about 60 MB). It is put back,
by its own kernel as after a failed try,

- when asked for: Settings, `UPDATE BACK`, or the recovery screen (F8 while VEILOS
  starts), where it needs no sign-in;
- by itself, when the test build fails to start three times in a row, wherever it
  stops, even before it can count that itself; at once if its kernel can't be loaded.

This needs nothing new of the boot selector, which online updates can't replace: in
its record the old build stays the good one, and the test build stays on trial. Each
good start, and each ending on purpose, gives it its three tries back.

Home folders, `/etc` and what was installed aren't touched by going back. System
files are as the old build shipped them, as after an update.

One build is kept, never two. Installing the next update over a test build drops
what it kept; if that update is a test build as well, it keeps the one it replaced.
`INSTALL` from a test build copies the test build alone.

## What it guarantees

Without signing (a VEILOS from before it, and test builds), an update is as safe as the GitHub account, its Actions and the
web's certificate authorities. The SHA-256 comes from the same place as the
package, so it catches damage, not someone who can change the release.

### Signing

On since 2026-12-30, with a release key good until 2027-12-30. An offline Ed25519 root key
approves a release key for a limited time; CI signs with the release key. Losing
the CI secret then costs one release key, which expires, not the root.

**Making the keys** (done once; Windows, macOS or Linux, with Python 3 and Git or
OpenSSL 3). Private keys are refused inside the repository.

1. On GitHub: Settings, Environments, `release` (the first published release makes
   it; otherwise New environment). Under Deployment
   branches and tags choose Selected branches and tags, and add `main`.
2. In the repository's folder, on a new branch (`E:` being a USB stick):

       python tools/release_key.py root E:/veilos-root.pem
       python tools/release_key.py release E:/veilos-root.pem E:/veilos-release.pem

3. The whole text of `veilos-release.pem` goes into a secret of that environment
   (not of the repository) named `VEILOS_RELEASE_KEY`. Then delete the file.
4. Commit the two public files these wrote, `src/sys/update/root_key.txt` and
   `tools/release/release-key.txt`, and merge, after step 3.
5. Unplug the stick, and keep a second copy of `veilos-root.pem` elsewhere.

The secret belongs to the environment because every branch's workflows can read a
repository secret; the environment gives it to `main` alone. In `release.yml` only
the job that publishes sees it, and that job runs nothing that was built.

**From then on.** A VEILOS built with a root key takes only signed updates. Builds
from before don't look at the signature, so an installed VEILOS updates to the
first signed one as to any other, and has the key from then on; nothing has to be
installed again. If the secret is missing or wrong, `VEILOS.zip` is still published,
without an update, and the run fails so that it is noticed.

**Each year.** The run warns from 45 days before the release key ends. Do the second
command of step 2 again, then 3 and 4 (`release-key.txt` alone changes); installed
systems need nothing. If the root key is lost, they need `UPDATE <disk>` from a stick.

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
4. **Try.** The new kernel has proved itself with what `sys/recovery` calls a good
   start: the desktop up 20 s after sign-in. Then the boot record makes it the one
   to start, and what is left over goes.

As with `UPDATE <disk>`, `/etc`, `/home`, `/var`, `/tmp`, `/net` and `/config.vsh` only
get files they lack. Unlike it, files the new build no longer has are removed only
if an online update brought them and they are unchanged since. Both also remove
what older versions shipped at the top of the volume and no version does now
(`install::RETIRED`: Microsoft's `cmd.exe` and `notepad.exe`), if it is still as it
was shipped, and leave a copy the user put there. The accounts and
owners files with their copies, and what is this PC's alone, are never touched,
not even where they are missing (`install::its_own`, `stays_here`).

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

Safe boot alone decides whether a start went well; the updater listens.

- A good start confirms the update (`update::proved`). Ending on purpose at the
  sign-in screen or later, or at the recovery screen, gives it another try
  (`update::keep_try`): pressing F8 must not cost a good build its only one.
- The boot record on the boot partition isn't a second opinion: it only makes sure
  that a build that says nothing at all, not even that it started, isn't started
  again. `/etc/boot.state` can't do that before a volume is mounted.
- While a build is on trial, failed starts don't bring up the recovery screen: the
  next start is the old build's anyway. F8 still does.
- When an update is taken back, the failures in a row are forgotten. They were the
  new build's, and would otherwise bring up the recovery screen for the old one.
  RECOVERY in a terminal still lists them, with the build.
- F8 at the start that would install an update shows the recovery screen, and the
  update waits for the next start.

`INSTALL` and `UPDATE <disk>` copy the boot partition with the selector and its
record, and `/boot`; not `/var/update`. They are refused while a build is on trial.

## Limits

- UEFI installations only. A BIOS image can check, and says why it can't go on.
- A VEILOS from before this has no selector: update it once from a stick.
- The selector and the boot partition's own kernel are replaced only by
  `UPDATE <disk>`. That kernel is the last resort if both slots are gone, and
  gets older with every online update.
- What a new build changed in `/etc` or a home folder during a failed try stays.
  The accounts and owners files are readable by older builds and the other way round.
- The volume must be FAT32, and the firmware must read it (every UEFI must read
  FAT). If it can't, the try fails and nothing is lost.
- About 165 MB must be free.

## Testing

    sh tools/update_test/build.sh builds
    python3 tools/update_test/run.py builds good panics dead hangs stalls dropped early f8 copy disk cuts full settings signed
    python3 tools/update_test/run.py builds tests back backcuts testcopy
    python3 tools/update_test/run.py builds github
    bash tools/update_test/signing.sh

`signed` uses a key made for the test (`builds/keys`, `VEILOS_TEST_ROOT_KEY`).
`github` updates from the real release, and needs the internet with no proxy that
replaces certificates. `.github/workflows/update-test.yml` runs these last three,
`tests` and `back` when this code changes.
