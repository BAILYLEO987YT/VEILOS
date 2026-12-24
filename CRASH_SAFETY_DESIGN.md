# Surviving a power cut

How the VEILOS volume (FAT) stays whole when the power goes at any moment.
Code: `src/fs/journal.rs`, `src/fs/fat.rs`, `src/fs/fat_check.rs`, `src/fs/block.rs`.
Test: `tools/fscrash`.

## What is promised

After a cut at any point, once VEILOS has started again:

- **Metadata.** Every create, extend, rename, delete, mkdir and overwrite is
  there completely or not at all, in the order they were made. No cluster is
  lost or belongs to two files.
- **How recent.** Everything before the last `FlushFileBuffers` that succeeded
  is there. Beyond that at most about the last second is lost, in both modes.
  If only the kernel stops (a panic) and the drive keeps its power, Security
  Mode loses no finished operation, except growth through a handle not yet
  closed; Performance Mode up to a second.
- **Whole-file writes** (`VFS.write_file`: settings, the user database, the
  registry): the old contents or the new, never a mixture. Exception: when the
  volume has no room for a second copy the file is overwritten in place, and
  the log says so.
- **New data** in a file that grew: never what a former owner of the clusters
  left there.

Not promised:

- Data written **inside** a file's existing length through a handle can be old
  or new sector by sector after a cut, unless flushed, as on NTFS and ext4.
- A drive that confirms a flush without doing it, or that tears a 512-byte
  sector. The check after every unclean stop repairs what it can of that.
- USB sticks that have no SYNCHRONIZE CACHE command (the log says when).
- The boot partition, which `UPDATE` rewrites in place.
- A volume with no journal: QEMU's `fat:rw:` folder disk, the RAM disk, and one
  with less than four journals' worth of free space. The last is repaired by
  the check at the next start: consistent, but not "old or new".

## How it was

| Operation | Metadata writes, each to its own place |
|---|---|
| create | FAT 1, FAT 2 per sector, then data, then the directory entry |
| extend | new chain in both FATs, link from the old end, entry, then data |
| rename | new entry, old entry erased, time, `..` of a moved folder |
| delete | entry erased, then both FATs |
| overwrite | chain, entry, data over the old data, then freed clusters |

A cut between any two of those left lost clusters, differing FATs, an entry with
no clusters, or a file half old and half new. Nor was the order kept:

- **AHCI and USB had no flush.** `Transport::flush` had a default that returned
  true, so `FlushFileBuffers` reported success with the data still in the
  drive's cache. Only NVMe flushed. The default is gone: each transport must
  now say what it does (FLUSH CACHE EXT, SYNCHRONIZE CACHE (10), Flush).
- The lazy writer (`block::tick`) never flushed the drive.
- Performance Mode writes back in sector order, or by age when the cache is
  full: FATs before the data they point to.

Measured with `tools/fscrash` on that driver (250 operations): 72% of cuts in
Security Mode and 68% in Performance Mode left damage or a tree that was never
there.

## Why a journal in a file

- *Careful write order plus fsck* needs a flush between steps, still leaks
  clusters, and can't make a rename or an overwrite atomic.
- *A copy-on-write or journaled native filesystem* means reformatting, and no
  other system could read the volume.
- *A redo journal of metadata sectors in an ordinary file* keeps the volume
  plain FAT, needs no reformatting, and makes any operation atomic. An
  existing volume gets its journal at the first start.

`VEILOS.JNL` is a hidden system file in the root, 1/256 of the volume between
256 KiB and 4 MiB. VEILOS doesn't list it or let anything open, change or
delete it. If another system deletes it, it is made again after a full check.

## How it works

One operation (`FatFileSystem::mutate`) collects the FAT, directory and FSInfo
sectors it changes. When it succeeds they go to the journal together; when it
fails they are dropped, so an error halfway changes nothing either.

    running  -> commit       appended to the log as one checksummed record
    logged   -> make_durable the drive's cache is flushed
    durable  -> checkpoint   written home, flushed, a new header, flushed

A sector is never written to its own place before its record is durable;
readers look in the journal's memory first (`Vol::read_run` for bulk reads:
**never read the FAT or a directory straight from the device**). Security Mode
commits at the end of each operation, Performance Mode once a second in one
record. Both flush once a second and on `FlushFileBuffers`. After a quiet second
the log is emptied, so the volume is usually whole by itself too.

Rules that are easy to break, each with a test that fails without it:

1. Data for new clusters is flushed before the record that refers to them.
2. A freed cluster isn't reused until its freeing is durable.
3. Data isn't written over a sector the log still has an image of (a deleted
   folder's cluster made into a file) before a checkpoint.
4. The new header is flushed before new records overwrite old ones.
5. After a recovery a new epoch always begins, even if the log looked empty: a
   cut can lose record 0 and keep record 1, which must not come back later.
6. An operation too large for one record goes in parts; the chain that no file
   has meanwhile is noted in each record and freed at the next start.

Each record says what its sectors' own places held before. If a place holds
something else at recovery, another system has written to the volume since the
cut: the log is dropped and the volume checked instead.

Open files: replacing a file by its path moves its clusters, so handles on it
are told (`FileState::link`) and read its entry again; a handle on a deleted
file gets an error instead of writing into clusters that aren't its own.

## The check at start

`fat_check.rs` runs when the volume wasn't closed cleanly, has no usable
journal, or was marked by another system. After a cut it follows the replay and
should find nothing; it is there for damage from before the journal, from other
systems and from drives that lost flushed data. It makes the FATs agree, ends
broken chains, gives files that share clusters a copy each, fixes sizes, names
and `.`/`..`, and frees lost clusters. What it did goes to the serial log, and
a notice tells the user. It takes 30 to 45 ms on a 1 GiB volume with 229 files
in QEMU (TCG); time grows with the FAT's size (4 bytes a cluster, read whole
into memory).

While in use the volume carries FAT's own "not clean" mark, so Windows offers to
check it if it is moved there after a cut. Power-off closes it and writes
FSInfo's free count.

## Testing

    bash tools/fscrash/run.sh quick     # about a minute; CI runs it
    bash tools/fscrash/run.sh full      # every cut, more seeds
    sh tools/build.sh --bios --features fs-crash-test
    python3 tools/fscrash/qemu.py target/x86_64-unknown-none/debug/veilos-bios.img

`fscrash` is the kernel's own `src/fs` built for Linux. It records every write
and flush of a random workload and cuts after each: what was in flight is lost,
kept, or kept in part in any order, and some recoveries are cut again. The tree
must equal the one after some operation, the journal alone must have been
enough, and `fsck.fat` must find nothing. `qemu.py` does the same with writes
recorded from the whole kernel, and with QEMU killed and started again.
