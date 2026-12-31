# Every call

What VEILOS does for a Native app, ABI 1.15. These are the functions of
[`veil.h`](../include/veil.h) and of `veil::ffi` in Rust; the header has the structures
and constants they use. Most apps need few of them directly: the short forms in
[`veil_app.h`](../include/veil_app.h) and the [`veil` crate](rust.md) come first.

`VeilStatus` is 0 or more for success and [below 0 for an error](troubleshooting.md#status-codes).
Strings are UTF-8 with a length, not ended by a zero. Times are milliseconds;
`VEIL_WAIT_FOREVER` waits without end.

Made by `veilpack calls` from `win32/veil_abi`; don't edit it.

## Windows

### `veil_ui_open`

```c
VeilStatus veil_ui_open(const VeilWindowSpec *spec, VeilHandle *out);
```

Opens a window whose content the app's VSH scripts define (its
manifest's `ui` scripts, then the user's override for the app) and
writes its handle to `*out`. `spec->width` and `spec->height` are the
content's size (0: 480 x 360), `spec->title` its title (empty: the
app's name). The scripts' `start` event has run when it returns. Needs
ui.script; the user's override applies only with ui.user_script.

### `veil_ui_close`

```c
VeilStatus veil_ui_close(VeilHandle window);
```

Closes a window and its handle.

### `veil_ui_set`

```c
VeilStatus veil_ui_set(VeilHandle window, const char *name, uint64_t name_len, const VeilValue *value);
```

Sets the window's script variable `name` (letters, digits and `_`,
not starting with a digit; not THEME or APP_THEME) to `*value`: live
properties that read it update on their own. Kept across
`veil_ui_reload`.

### `veil_ui_next_event`

```c
VeilStatus veil_ui_next_event(VeilHandle window, VeilUiEvent *event, uint64_t timeout_ms);
```

Waits up to `timeout_ms` (0: don't wait; VEIL_WAIT_FOREVER: no limit)
for the window's next event and writes it to `*event` (set
`event->size` to sizeof(VeilUiEvent) first). VEIL_TIMEOUT when none
came. Events: a script's `emit(name, value)`, the close button, a
canvas's size, a key, a script error, a reload, the pointer on a
canvas.

### `veil_ui_reload`

```c
VeilStatus veil_ui_reload(VeilHandle window);
```

Loads the window's scripts again from their files (the app's, then
the user's override), keeping the variables `veil_ui_set` set, and
runs `start`. A VEIL_UI_EVENT_RELOADED event follows.

### `veil_ui_canvas_info`

```c
VeilStatus veil_ui_canvas_info(VeilHandle window, const char *id, uint64_t id_len, VeilCanvasInfo *info);
```

Writes the size, in pixels, of the canvas element whose `id` is
`id[0 .. id_len]` to `*info` (set `info->size` to
sizeof(VeilCanvasInfo) first). 0 x 0 while it isn't shown.

### `veil_ui_canvas_present`

```c
VeilStatus veil_ui_canvas_present(VeilHandle window, const char *id, uint64_t id_len, const VeilImage *image);
```

Shows `*image` in the canvas element whose `id` is `id[0 .. id_len]`,
its top-left at the canvas's top-left, 1:1 and cut to the canvas. The
pixels are copied: the app may change or free them once this returns.

### `veil_ui_field_set`

```c
VeilStatus veil_ui_field_set(VeilHandle window, const char *id, uint64_t id_len, const char *text, uint64_t text_len);
```

Sets the text of the window's `field` element whose `id` is `id`
(UTF-8, one line: control characters are left out, and what is past
its `max_length` is cut), the caret at its end. No FIELD event comes
of it. An empty text clears it (a secure field after its text was
used). VEIL_NOT_FOUND if there's no such field.

### `veil_clipboard_get`

```c
VeilStatus veil_clipboard_get(char *buf, uint64_t cap, uint64_t *len);
```

Copies the clipboard's text (UTF-8, a newline between lines, no NUL) to
`buf` and its length in bytes to `*len`. VEIL_TOO_SMALL if it is more
than `cap`: `*len` says how much, and nothing is copied (so `cap` 0
asks for the length). VEIL_NOT_FOUND if there's no text on it. Needs
ui.clipboard, and that one of the app's windows is the one the user
is in (has the keyboard): VEIL_DENIED otherwise.

### `veil_clipboard_set`

```c
VeilStatus veil_clipboard_set(const char *text, uint64_t len);
```

Puts `len` bytes of text (UTF-8, at most VEIL_CLIPBOARD_MAX) on the
clipboard, for any program to paste; `len` 0 empties it. Needs what
`veil_clipboard_get` does.

## Files

### `veil_file_open`

```c
VeilStatus veil_file_open(const char *path, uint64_t path_len, uint32_t flags, VeilHandle *out);
```

Opens the file at `path` (UTF-8, `path_len` bytes, `/`-separated;
relative to the app's own folder unless it starts with `/`) with
`flags` (VEIL_OPEN_*) and writes its handle to `*out`. Reading needs
the files.read ability; writing, creating or emptying files.write
(VEIL_DENIED, logged, without them), in the app's folder too.
`vault:name` names a file in the app's vault (VEIL_VAULT_PREFIX,
sec.vault): it also needs the sec.vault grant in force and a
signed-in user; VEIL_DAMAGED if it fails its integrity check.

### `veil_file_read`

```c
VeilStatus veil_file_read(VeilHandle file, uint64_t offset, void *buf, uint64_t len, uint64_t *done);
```

Reads up to `len` bytes at byte `offset` of the file into `buf` and
writes how many were read to `*done` (0 at the end of the file;
`done` may be null).
Positional, so a crew's workers can read one file at once.

### `veil_file_write`

```c
VeilStatus veil_file_write(VeilHandle file, uint64_t offset, const void *buf, uint64_t len, uint64_t *done);
```

Writes `len` bytes from `buf` at byte `offset` of the file, growing it
if needed, and writes how many were written to `*done` (may be null).

### `veil_file_close`

```c
VeilStatus veil_file_close(VeilHandle file);
```

Closes a handle.

### `veil_file_stat`

```c
VeilStatus veil_file_stat(const char *path, uint64_t path_len, VeilFileInfo *info);
```

Describes the file or folder at `path` (as for `veil_file_open`) in
`*info` (set `info->size` to `sizeof(VeilFileInfo)` first). Needs
files.read (and, for `vault:name`, sec.vault: the length is the
app's bytes, not what the disk holds).

### `veil_file_sync`

```c
VeilStatus veil_file_sync(VeilHandle file);
```

Puts what was written to the file on the disk before returning:
for an app whose files are written back (perf.writeback, or a
scratch folder), the moments it needs them durable.

### `veil_file_scratch`

```c
VeilStatus veil_file_scratch(const char *path, uint64_t path_len);
```

Marks the folder at `path` (inside the app's own folder, not the
folder itself) as scratch until the app ends: files in it hold
what the app can make again (caches, temporary files), so they are
written back, not through, even in Security Mode. Needs files.write.

### `veil_file_list`

```c
VeilStatus veil_file_list(const char *path, uint64_t path_len, uint64_t first, VeilFileEntry *out, uint64_t max);
```

Lists the folder at `path` (as for `veil_file_open`; "." is the app's
own): writes up to `max` of what is in it, from entry number `first`
on, to `out` (an array; set `out[0].size` to sizeof(VeilFileEntry)
first), and returns how many it wrote: 0 when there are no more. The
entries are in the order of their names, capitals or not. Each call
reads the folder again, so a file made or deleted between two calls
can shift the ones after it. Needs files.read. VEIL_NOT_FOUND if
there's no such folder, VEIL_INVALID_ARGUMENT if it's a file. The
app's vault can't be listed.

### `veil_console_write`

```c
VeilStatus veil_console_write(const char *text, uint64_t len);
```

Writes `len` bytes of UTF-8 text to the app's console: its terminal
window, or, for an app with none (`console = false`), the kernel log
as `[NATIVE \<pid>] text` (DMESG in the terminal shows it).

## The app and its memory

### `veil_exit`

```c
VeilStatus veil_exit(int32_t code);
```

Ends the process with `code`. Never returns.

### `veil_mem_alloc`

```c
VeilStatus veil_mem_alloc(uint64_t size, uint32_t protect, void **out);
```

Reserves and commits `size` bytes (rounded up to whole pages, zeroed)
with `protect` (VEIL_PROT_*, always including VEIL_PROT_READ) and
writes their address to `*out`. Writable and executable together is
refused (VEIL_DENIED) where the app's mode enforces W^X. With
VEIL_MEM_SECRET (the sec.secret grant; not with VEIL_PROT_EXECUTE) the
memory is secret: no other program can read or write it, even in
Performance Mode, it is left out of logs and crash reports, and it
reads as zero after a switch to Security Mode (keep only what can be
made again). While the perf.memory grant is in force, `size` of 2 MiB
or more is placed on a 2 MiB boundary and each whole 2 MiB of it is
one 2 MiB page, where the memory has free 2 MiB runs left.

### `veil_mem_free`

```c
VeilStatus veil_mem_free(void *base);
```

Frees a region `veil_mem_alloc` gave, by its address.

### `veil_mem_protect`

```c
VeilStatus veil_mem_protect(void *base, uint64_t size, uint32_t protect);
```

Changes the protection of the pages covering `base .. base + size`
(`base` page-aligned, the range inside one region `veil_mem_alloc`
gave) to `protect`, as for `veil_mem_alloc`.

### `veil_mem_seal`

```c
VeilStatus veil_mem_seal(void *base, uint64_t size);
```

Seals the pages covering `base .. base + size` (`base` page-aligned,
inside one region `veil_mem_alloc` gave or the app's own image): their
protection can't change again and they can't be freed, until the app
ends, in either mode. Pages writable and executable together can't be
sealed (VEIL_DENIED). Needs the sec.seal grant.

### `veil_mem_stats`

```c
VeilStatus veil_mem_stats(VeilMemStats *out);
```

Writes what the app's memory is now to `*out` (set `out->size` to
sizeof(VeilMemStats) first): bytes in, bytes of them in 2 MiB pages,
pages brought in by a fault so far, and whether perf.memory is in
force (VEIL_MEM_UP_FRONT). Needs no ability.

## The system, time and messages

### `veil_sys_version`

```c
VeilStatus veil_sys_version(uint32_t *out);
```

Writes the kernel's ABI version (major \<\< 16 | minor) to `*out`.

### `veil_sys_has`

```c
VeilStatus veil_sys_has(uint64_t number);
```

1 if the kernel does call `number` (a VEIL_CALL_* value), else 0.

### `veil_sys_topology`

```c
VeilStatus veil_sys_topology(VeilTopology *out);
```

Describes the CPUs in `*out` (set `out->size` to
sizeof(VeilTopology) first): how many, which the app may pin threads
to, and which share a core (SMT siblings) or a package.

### `veil_sys_clock`

```c
VeilStatus veil_sys_clock(uint64_t *ns);
```

Writes the time since the machine started, in nanoseconds, to `*ns`.
It only goes forward, so differences time things.

## Threads and crews

### `veil_thread_start`

```c
VeilStatus veil_thread_start(VeilThreadFn entry, void *arg, uint32_t cpu, VeilHandle *out);
```

Starts a thread running `entry(arg, 0)` and writes its handle to
`*out`. `cpu` is VEIL_CPU_ANY (the kernel picks the least busy CPU)
or a CPU number, which pins the thread there for its life: that needs
the crew ability, and CPU 0 (the desktop's) also crew.all_cpus. A
thread ends when `entry` returns (with what it returns as its code)
or calls `veil_thread_exit`; the app ends when its last thread does,
or when any thread calls `veil_exit`. Join or detach every handle.

### `veil_thread_exit`

```c
VeilStatus veil_thread_exit(uint32_t code);
```

Ends the calling thread with `code`. Never returns.

### `veil_thread_join`

```c
VeilStatus veil_thread_join(VeilHandle thread, uint64_t timeout_ms, uint32_t *code);
```

Waits up to `timeout_ms` (VEIL_WAIT_FOREVER: no limit) for a thread
to end, writes its code to `*code` (may be null) and closes the
handle. VEIL_TIMEOUT leaves the handle open.

### `veil_thread_detach`

```c
VeilStatus veil_thread_detach(VeilHandle thread);
```

Closes a thread's handle without waiting; the thread runs on.

### `veil_thread_cpu`

```c
VeilStatus veil_thread_cpu(void);
```

The number of the CPU the calling thread runs on (0 or more).

### `veil_thread_yield`

```c
VeilStatus veil_thread_yield(void);
```

Gives the rest of the thread's time slice to another thread on its
CPU, if one is waiting.

### `veil_crew_create`

```c
VeilStatus veil_crew_create(const VeilCrewSpec *spec, VeilHandle *out);
```

Starts a crew: one thread pinned to each CPU of `spec->cpus` (0: every
CPU the app may use, as `veil_sys_topology` lists them), lowest CPU
first, each running `spec->entry(spec->arg, worker)` with its worker
number 0, 1, .... Writes the crew's handle to `*out` and returns how
many workers it has (0 when the app may use no CPU but the one
running it). Needs the crew ability; CPU 0 also needs crew.all_cpus.
Most apps use the crew functions below instead, which run one.

### `veil_crew_destroy`

```c
VeilStatus veil_crew_destroy(VeilHandle crew);
```

Waits for every worker of a crew to return (tell them to first), then
closes its handle.

### `veil_crew_for_each`

```c
void veil_crew_for_each(uint64_t count, uint64_t grain, VeilRangeFn body, void *ctx);
```

Runs `body(ctx, begin, end)` over pieces of `0 .. count` on the
app's crew, and returns when every piece is done. A piece has at most
`grain` items (0: chosen from `count` and the number of workers). Pieces
run in any order, at the same time on different CPUs. Called from a
piece, it runs nested work on the same crew.

### `veil_crew_spawn`

```c
void veil_crew_spawn(VeilCrewGroup *group, VeilTaskFn task, void *ctx);
```

Queues `task(ctx)` to run on the crew as part of `group` (zeroed
before its first use, left where it is until `veil_crew_wait` on it
returns). A task can spawn more into the same group.

### `veil_crew_wait`

```c
void veil_crew_wait(VeilCrewGroup *group);
```

Returns once every task spawned into `group` has finished, helping to
run them meanwhile when called from the crew.

### `veil_crew_workers`

```c
uint32_t veil_crew_workers(void);
```

How many workers the app's crew has, starting it if it hasn't been. 0
when the app may not start one (no crew ability, or no CPU it may use
but the one running it): the crew functions then run everything on the
calling thread.

### `veil_crew_shutdown`

```c
VeilStatus veil_crew_shutdown(void);
```

Stops the app's crew once its work is done and waits for its workers
to end. The next crew function starts it again. Not from a worker.

### `veil_crew_for_each_mesh`

```c
VeilStatus veil_crew_for_each_mesh(const char *export_name, uint64_t export_len, VeilMeshKernelFn kernel, const VeilBytes *pieces, uint64_t count, VeilMeshDoneFn done, void *ctx);
```

Runs the mesh kernel `kernel` (the app's export `export_name`) on every
piece and calls `done(ctx, index, code, output, len, remote)` once for
each, from any thread, in any order: `code` is what the kernel returned
and `remote` is 1 when it ran on a paired node. Pieces run on the crew
here; with the mesh ability, a paired node and the user's
MESH_OFFLOAD_POLICY allowing it, some go to other machines too, and one
a node fails (it dropped, timed out or refused) runs here instead. So a
kernel must be pure: the same input always gives the same output.
An output over VEIL_MESH_OUTPUT_MAX, or one memory ran out for, is
reported with code VEIL_TOO_SMALL or VEIL_NO_MEMORY. Returns once every
piece is reported: VEIL_OK, or VEIL_INVALID_ARGUMENT.

### `veil_cell_send`

```c
VeilStatus veil_cell_send(VeilCellChannel *channel, uint32_t tag, const void *data, uint64_t len, uint64_t timeout_ms);
```

Sends one message (`tag`, any value but VEIL_CELL_TAG_PAD, and `len`
bytes, at most VEIL_CELL_MESSAGE_MAX(channel->pipe_size)) to the other
end of a cell's channel: the app's end (VeilCellInfo) or the cell's
(VeilCellStart). Waits up to `timeout_ms` for room. VEIL_TIMEOUT if
there was none; VEIL_TOO_SMALL if the message can never fit; VEIL_GONE
once the cell has ended. One thread at a time sends on a channel's end.

### `veil_cell_recv`

```c
VeilStatus veil_cell_recv(VeilCellChannel *channel, uint32_t *tag, void *buf, uint64_t cap, uint64_t *len, uint64_t timeout_ms);
```

Takes the next message from the other end of a cell's channel,
waiting up to `timeout_ms` for one: its tag to `*tag`, its bytes to
`buf` and their number to `*len`. The bytes are copied out of the
shared memory before it returns, so the other side can't change them
afterwards; check them as input from a stranger all the same.
VEIL_TOO_SMALL (`*len` says how big, the message stays) if `cap` is
too small; VEIL_TIMEOUT if none came; VEIL_GONE once the cell has ended
and everything it sent is read; VEIL_BROKEN if the other side wrote
something impossible. One thread at a time receives on a channel's end.

## Waiting and waking

### `veil_wait`

```c
VeilStatus veil_wait(const volatile uint32_t *addr, uint32_t expected, uint64_t timeout_ms);
```

If `*addr` still holds `expected`, sleeps until `veil_wake` on the
same address or `timeout_ms` passes (VEIL_WAIT_FOREVER: no limit).
VEIL_OK when woken or when `*addr` had already changed, VEIL_TIMEOUT
when the time ran out. A wake can come for no reason: check again.
`addr` must be 4-byte aligned.

### `veil_wake`

```c
VeilStatus veil_wake(const volatile uint32_t *addr, uint32_t count);
```

Wakes up to `count` threads sleeping in `veil_wait` on `addr` and
returns how many it woke.

## The network

### `veil_net_open`

```c
VeilStatus veil_net_open(uint32_t kind, VeilHandle *out);
```

Opens a socket: `kind` VEIL_NET_TCP or VEIL_NET_UDP. Its handle to
`*out`. What it may reach past this machine is the app's: 127.x.x.x
needs nothing; connecting, sending and looking names up need
net.connect, listening needs net.bind, and with sec.endpoints in
force only the endpoints the manifest declares can be reached
(VEIL_DENIED for the rest). At most VEIL_NET_SOCKETS_MAX open.

### `veil_net_bind`

```c
VeilStatus veil_net_bind(VeilHandle sock, const VeilNetAddr *addr);
```

Gives the socket its local address and port (`addr->ip` 0.0.0.0:
every address of this machine; 127.0.0.1: this machine only;
`addr->port` 0: one chosen). A UDP socket bound to a network address
with a port hears from outside: net.bind, the firewall and, with
sec.endpoints, a declared `listen udp` endpoint. VEIL_IN_USE if the
port is taken.

### `veil_net_connect`

```c
VeilStatus veil_net_connect(VeilHandle sock, const VeilNetAddr *addr, uint64_t timeout_ms);
```

Connects a TCP socket to `*addr` (a UDP socket: sets where
veil_net_send sends), waiting up to `timeout_ms` (0: start it and
return; VEIL_WAIT_FOREVER: up to the system's limit of 21 s).
VEIL_TIMEOUT while the attempt goes on: call again (with the same
address) to wait for it, or poll for VEIL_NET_WRITE. VEIL_REFUSED,
VEIL_UNREACHABLE; VEIL_DENIED by the app's abilities, its endpoints
or the firewall. With perf.flows in force a connection to a declared
endpoint is approved once here and the firewall's rules are skipped.

### `veil_net_listen`

```c
VeilStatus veil_net_listen(VeilHandle sock, uint32_t backlog);
```

Listens for connections on a bound TCP socket (up to `backlog`
waiting, at most VEIL_NET_BACKLOG_MAX). On a network address: as for
veil_net_bind, with a `listen tcp` endpoint.

### `veil_net_accept`

```c
VeilStatus veil_net_accept(VeilHandle sock, uint64_t timeout_ms, VeilHandle *out, VeilNetAddr *peer);
```

Waits up to `timeout_ms` for a connection to a listening socket:
its new socket's handle to `*out` and the other side's address to
`*peer` (may be NULL). VEIL_TIMEOUT if none came.

### `veil_net_send`

```c
VeilStatus veil_net_send(VeilHandle sock, const void *data, uint64_t len, uint64_t timeout_ms);
```

Sends `len` bytes on a connected socket. TCP: waits up to
`timeout_ms` for room, and returns how many were sent, all of them
unless the time ran out first (VEIL_TIMEOUT only if none were). UDP:
one datagram to the connected address. VEIL_RESET if the connection
broke.

### `veil_net_send_to`

```c
VeilStatus veil_net_send_to(VeilHandle sock, const void *data, uint64_t len, const VeilNetAddr *to);
```

Sends one datagram of `len` bytes from a UDP socket to `*to`, never
waiting, and returns `len`. Checked as veil_net_connect is (each
address once while nothing changes, with perf.flows).

### `veil_net_recv`

```c
VeilStatus veil_net_recv(VeilHandle sock, void *buf, uint64_t cap, uint64_t timeout_ms, VeilNetAddr *from);
```

Waits up to `timeout_ms` for data and returns how much was read, at
most `cap` bytes, and where it came from to `*from` (may be NULL).
TCP: 0 once the other side has finished sending. UDP: one datagram
(the rest of a longer one is lost). VEIL_TIMEOUT if none came.

### `veil_net_shutdown`

```c
VeilStatus veil_net_shutdown(VeilHandle sock, uint32_t how);
```

Stops receiving (VEIL_NET_SHUT_READ), sending (VEIL_NET_SHUT_WRITE:
the other side reads the end of the stream) or both.

### `veil_net_close`

```c
VeilStatus veil_net_close(VeilHandle sock);
```

Closes the socket. A TCP connection's last data still goes out.

### `veil_net_address`

```c
VeilStatus veil_net_address(VeilHandle sock, uint32_t which, VeilNetAddr *out);
```

The socket's own address (`which` VEIL_NET_LOCAL) or the other
side's (VEIL_NET_PEER) to `*out`.

### `veil_net_resolve`

```c
VeilStatus veil_net_resolve(const char *name, uint64_t name_len, VeilNetAddr *out, uint32_t max);
```

Looks up the IPv4 addresses of the host name `name` (`name_len`
bytes, at most VEIL_NET_NAME_MAX) and writes up to `max` of them to
`out` (ports 0). How many it wrote. Needs net.connect; with
sec.endpoints in force only a declared name is looked up, and the
addresses found are the ones that name's endpoints reach. VEIL_NOT_FOUND
if the name has none; VEIL_TIMEOUT if the DNS server didn't answer.

### `veil_net_poll`

```c
VeilStatus veil_net_poll(VeilNetPoll *list, uint32_t count, uint64_t timeout_ms);
```

Waits up to `timeout_ms` until one of the `count` sockets (at most
VEIL_NET_POLL_MAX) is ready for what its `wanted` asks
(VEIL_NET_READ, VEIL_NET_WRITE), and writes to each `got` what it is
ready for (VEIL_NET_ERROR and VEIL_NET_HUP always count). How many
have something; 0 if the time ran out.

### `veil_net_info`

```c
VeilStatus veil_net_info(VeilNetInfo *out);
```

Writes the app's network rules and what they did to `*out` (set
`out->size` to sizeof(VeilNetInfo) first): whether sec.endpoints and
perf.flows are in force, how many endpoints it declared, and how many
operations were approved by a declared endpoint without the firewall,
checked by the firewall, and refused.

## The mesh

### `veil_mesh_submit`

```c
VeilStatus veil_mesh_submit(const VeilMeshJob *job, VeilHandle *out);
```

Sends one piece of work, a mesh kernel of the app's own exe, to a
paired node and writes the job's handle to `*out`. The kernel is the
exe's export `job->export` (see VeilMeshKernelFn), run there in a
fresh process with no abilities on `job->input`. Needs the mesh
ability. VEIL_RUN_LOCALLY when no node can take it now: run it here.
Most apps use veil_crew_for_each_mesh, which does all of this.

### `veil_mesh_wait`

```c
VeilStatus veil_mesh_wait(VeilHandle job, uint64_t timeout_ms, VeilMeshResult *result);
```

Waits up to `timeout_ms` (0: don't wait; VEIL_WAIT_FOREVER: no
limit) for a job to end and describes how in `*result` (set
`result->size` to sizeof(VeilMeshResult) first). VEIL_TIMEOUT while
it runs. A job that FAILED (the node dropped, timed out, refused it,
or the kernel failed there) must be run here.

### `veil_mesh_read`

```c
VeilStatus veil_mesh_read(VeilHandle job, void *buf, uint64_t len);
```

Copies a DONE job's output (`result.output_len` bytes) to `buf` and
closes the handle. VEIL_TOO_SMALL, leaving it open, if `len` is less.

### `veil_mesh_close`

```c
VeilStatus veil_mesh_close(VeilHandle job);
```

Closes a job's handle; a job still running is called off.

### `veil_mesh_output`

```c
VeilStatus veil_mesh_output(const void *data, uint64_t len);
```

Adds `len` bytes to the output of the mesh kernel this process runs
(on the node it was sent to). Kernels reach it through their
VeilMeshSink, never directly; any other process gets
VEIL_INVALID_ARGUMENT.

### `veil_mesh_prepare`

```c
VeilStatus veil_mesh_prepare(uint64_t timeout_ms, uint32_t *ready);
```

Says that work for paired nodes is coming: wakes those asleep that
work may wake, and waits up to `timeout_ms` (0: don't wait;
VEIL_WAIT_FOREVER: until each is up or didn't answer, 45 s) for them.
Writes how many nodes can take work now to `*ready`, which may be
NULL. Waking takes 10 to 20 s, so call it as soon as the app knows,
with 0 if it has something to do meanwhile; work that starts before
they're up still shares what is left with them. VEIL_TIMEOUT, with
`*ready` written, while some are still waking. Needs the mesh
ability. VEIL_RUN_LOCALLY when the user doesn't let the app send
work. Since ABI 1.14.

## Hardware

### `veil_hw_list`

```c
VeilStatus veil_hw_list(uint32_t hw_class, VeilHwDevice *out, uint64_t capacity, uint64_t *count);
```

Describes the devices of `hw_class` (VEIL_HW_CPU) behind the logical
one, one VeilHwDevice each: set `out[0].size` to sizeof(VeilHwDevice)
first, the size of every entry. Writes up to `capacity` entries and
the number there are to `*count`; VEIL_TOO_SMALL when that is more
than `capacity` (the first `capacity` are written). Needs the
hw.inspect ability. VEIL_HW_GPU is VEIL_NOT_IMPLEMENTED until VEILOS
lists GPUs.

### `veil_hw_place`

```c
VeilStatus veil_hw_place(const VeilPlaceRequest *request, VeilPlacement *granted);
```

Asks to run on the devices `*request` describes (an objective,
requirements, preferences, a spread) and writes the set granted to
`*granted` (set `granted->size` first). The user's APP_PLACEMENT
beats the request: the set is chosen inside theirs, with their
objective. VEIL_NOT_FOUND, and nothing changes, when no device meets
the requirements. New threads and crews use the set; threads already
running stay where they are, and a running crew keeps its workers
until veil_crew_shutdown.

### `veil_hw_placement`

```c
VeilStatus veil_hw_placement(uint32_t hw_class, VeilPlacement *out);
```

Writes where the app runs now, for `hw_class`, to `*out` (set
`out->size` first): the set, the objective and who chose it.

## Security and Performance Mode

### `veil_mode_get`

```c
VeilStatus veil_mode_get(VeilModeInfo *out);
```

Writes the mode the app runs in to `*out` (set `out->size` to
sizeof(VeilModeInfo) first): its own (VEIL_MODE_SECURITY or
VEIL_MODE_PERFORMANCE), the system's, whether it follows the system
or the user holds it in its mode, the abilities in force, and the
switch under way, if any, with the time left to answer it.

### `veil_mode_next_event`

```c
VeilStatus veil_mode_next_event(VeilModeEvent *out, uint64_t timeout_ms);
```

Waits up to `timeout_ms` (0: don't wait; VEIL_WAIT_FOREVER) for the
next mode event and writes it to `*out` (set `out->size` first):
VEIL_MODE_CHANGING (a switch is coming: get ready, then call
veil_mode_ready before `deadline_ms` passes) or VEIL_MODE_CHANGED (the
mode in force now and its abilities). VEIL_TIMEOUT if none came. An
app with windows also gets both as VEIL_UI_EVENT_MODE.

### `veil_mode_ready`

```c
VeilStatus veil_mode_ready(void);
```

Answers the switch under way: the app is ready, and the new mode
applies now instead of at the deadline. VEIL_NOT_FOUND when no switch
is waiting for an answer (none came, or its deadline passed and it
was applied without one).

## Abilities

### `veil_ability_drop`

```c
VeilStatus veil_ability_drop(uint64_t abilities);
```

Gives up `abilities` (VEIL_ABILITY_* bits) for good: in both modes,
until the app ends, whatever its manifest says (for example
files.write once its files are loaded). Handles already open lose
what the dropped abilities allowed. Needs the sec.drop grant.

### `veil_self_check`

```c
VeilStatus veil_self_check(VeilSelfCheck *out);
```

Asks the kernel whether the app is the package it was installed from
(set `out->size` to sizeof(VeilSelfCheck) first): every file in its
install record hashed again and compared, and every program file
running in the process (its exe and DLLs; not /SYSTEM's) one of them.
The answer is in `out->result` (VEIL_SELF_*). Program files can't be
changed while they run, so VEIL_SELF_INTACT holds for them until
the app ends; its other files can change after the call. Needs the
sec.self_check grant.

## Sound

### `veil_sound_open`

```c
VeilStatus veil_sound_open(const VeilSoundSpec *spec, VeilHandle *out);
```

Opens a stream of sound (`spec`: its rate, channels and bits) and
writes its handle to `*out`. It plays what `veil_sound_write` queues,
mixed with every other sound, until it is closed. Needs the
sound.play ability. VEIL_NOT_FOUND if the computer has nothing to
play on; VEIL_INVALID_ARGUMENT for a format it doesn't take;
VEIL_NO_MEMORY past VEIL_SOUND_STREAMS_MAX at once. For a sound that
is whole in memory, `veil_voice_play` is less work.

### `veil_sound_write`

```c
VeilStatus veil_sound_write(VeilHandle stream, const void *data, uint64_t len, uint64_t timeout_ms, uint64_t *done);
```

Queues samples: `len` bytes, a whole number of frames (a sample for
each channel). Waits up to `timeout_ms` for room (0: queues what fits
now) and writes how many bytes it queued to `*done` (may be null).
VEIL_TIMEOUT if that isn't all of them.

### `veil_sound_info`

```c
VeilStatus veil_sound_info(VeilHandle stream, VeilSoundInfo *out);
```

Describes the stream now in `*out` (set `out->size` to
sizeof(VeilSoundInfo) first): what is queued, the room left, and how
much has come out of the speakers.

### `veil_sound_control`

```c
VeilStatus veil_sound_control(VeilHandle stream, uint32_t what, uint64_t value);
```

Changes the stream: VEIL_SOUND_PAUSE, VEIL_SOUND_RESUME,
VEIL_SOUND_FLUSH (what is queued is dropped), VEIL_SOUND_VOLUME
(`value`: left | right \<\< 32, each 0 to VEIL_SOUND_FULL) or
VEIL_SOUND_RATE (`value`: frames a second, 100 to 200000: another
speed and pitch). `value` is 0 for the first three.

### `veil_sound_close`

```c
VeilStatus veil_sound_close(VeilHandle stream);
```

Closes the stream. What is still queued isn't played.

### `veil_voice_play`

```c
VeilStatus veil_voice_play(const VeilSoundClip *clip, uint32_t left, uint32_t right, uint32_t flags);
```

Plays `clip` from its start, beside whatever else plays, and returns
the voice's number (above 0). `left` and `right` are its volume, 0 to
VEIL_SOUND_FULL. With VEIL_VOICE_LOOP it starts again at its end until
it is stopped. The samples aren't copied: keep them as they are until
the voice is done or `veil_voice_forget` is called. Needs sound.play.
VEIL_NOT_FOUND if the computer has nothing to play on; VEIL_BUSY while
VEIL_VOICES_MAX play.

### `veil_voice_stop`

```c
void veil_voice_stop(uint64_t voice);
```

Stops a voice at once; 0 stops them all. One that is done is no error.

### `veil_voice_forget`

```c
void veil_voice_forget(const void *samples);
```

Stops every voice that plays the clip whose `samples` these are: when
it returns, the memory can be freed.

### `veil_voice_volume`

```c
void veil_voice_volume(uint64_t voice, uint32_t left, uint32_t right);
```

Changes a voice's volume, 0 to VEIL_SOUND_FULL.

### `veil_voice_playing`

```c
uint32_t veil_voice_playing(uint64_t voice);
```

Whether the voice is still playing: 1 or 0.

## Rings

### `veil_ring_create`

```c
VeilStatus veil_ring_create(const VeilRingSpec *spec, VeilRingInfo *out);
```

Makes a submission and completion ring shared with the kernel
(`*spec`; set `spec->size` first) and describes it in `*out` (set
`out->size` first): its handle and where its header, entries and
completions are mapped. The app adds VeilRingEntry requests and
moves `sq_tail`; the kernel runs them in order and adds a
VeilRingCompletion for each. With VEIL_RING_POLL a kernel thread on
another CPU takes entries as they come (VEIL_RING_POLLING in
`out->flags`; not on a machine with one CPU). Needs the perf.rings
grant, so only in Performance Mode; at most VEIL_RING_MAX per app.

### `veil_ring_enter`

```c
VeilStatus veil_ring_enter(VeilHandle ring, uint32_t min_complete, uint64_t timeout_ms);
```

Runs the ring's new entries (without a poller; with one, wakes it
if it sleeps), then waits up to `timeout_ms` until at least
`min_complete` completions are there to read. The number of entries
this call ran. VEIL_TIMEOUT if the completions didn't come in time
(the entries were still taken); VEIL_DENIED while perf.rings isn't
in force (the ring is VEIL_RING_SUSPENDED: entries wait); VEIL_BUSY
past the end of the completion ring (read some, then call again);
VEIL_INVALID_ARGUMENT if `sq_tail` or `cq_head` is impossible.

### `veil_ring_destroy`

```c
VeilStatus veil_ring_destroy(VeilHandle ring);
```

Stops the ring (its poller first), unmaps it and closes the handle.
Entries not taken yet are never run.

## Cells

### `veil_cell_start`

```c
VeilStatus veil_cell_start(const VeilCellSpec *spec, VeilCellInfo *out);
```

Starts a cell (`*spec`; set `spec->size` first): a process of its
own running the app's export `spec->export_name`, as
`int32_t cell(VeilCellStart *start)`, with only the abilities in
`spec->abilities` (each one the app has in force; never sec.cells),
and a memory limit. Writes its handle, its pid and the app's end of
the channel between them to `*out` (set `out->size` first): talk to
the cell with veil_cell_send and veil_cell_recv. The cell runs as
the same user, in the app's mode, and loses what the app loses
(a switch, a drop). It ends when it returns, when the app closes it,
and when the app ends. Needs the sec.cells grant; at most
VEIL_CELL_MAX at once.

### `veil_cell_wait`

```c
VeilStatus veil_cell_wait(VeilHandle cell, uint64_t timeout_ms, int32_t *code);
```

Waits up to `timeout_ms` (0: don't wait; VEIL_WAIT_FOREVER) for the
cell to end, and writes its exit code to `*code`: what its function
returned, or the fault that ended it. VEIL_TIMEOUT if it still runs.

### `veil_cell_close`

```c
VeilStatus veil_cell_close(VeilHandle cell);
```

Ends the cell if it still runs, unmaps the app's end of the channel
and closes the handle.
