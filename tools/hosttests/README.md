# Host tests

The kernel's parsers, compiled for Linux from the kernel's own files and
tested and fuzzed there. In the kernel a panic stops the machine, an overflow
is a panic (VEILOS ships its dev profile), and so is running out of heap.

```bash
bash tools/hosttests/run.sh                        # everything, a few minutes
bash tools/hosttests/run.sh test                   # unit tests and regressions, seconds
bash tools/hosttests/run.sh fuzz --secs 600 ntfs   # one parser, longer
bash tools/hosttests/run.sh coverage               # line coverage, with the kept inputs
```

It needs the kernel's nightly (`nightly-2026-05-11`, with
`llvm-tools-preview` for the coverage) and nothing else. The script starts
cargo outside the repository, as the root `.cargo/config.toml` is for bare
metal.

## How it works

- `src/*.rs` declare modules with the kernel's names whose `#[path]` is the
  kernel's file. Nothing is copied. `src/shims.rs` has what those files need
  from the rest of the kernel; `shims/x86_64` is a PCI bus in memory.
- `src/targets.rs`: per parser, how an input reaches it and what must hold.
  `src/images.rs` makes the well-formed inputs (disks, a font, a program).
- `src/engine.rs`: the fuzzer. Mutation guided by coverage and by the values
  the code compares, under AddressSanitizer, with the kernel's smallest heap
  (64 MiB) as the limit and 5 seconds as a hang. Each parser has a child
  process, so an input that kills it is kept too.
- `tests/units.rs`: published vectors and known answers. `tests/stack.rs`: how
  much stack the recursive ones take. `tests/regressions.rs`: every file in
  `regressions/PARSER/`.
- `tests/wifi_hostapd.rs`: joining a real access point's software; run by
  `tools/wpa_test/run.sh`, which builds that, and skipped otherwise.
- `tests/waits.rs`: not a parser: drivers' waits (`src/nt/ntos/ke.rs`) on real
  threads, each a CPU to the kernel's code.

## When something is found

`FOUND parser | file:line | why | input`. Fix the cause in the kernel's file,
then copy the input to `regressions/PARSER/`. `HOSTTESTS_LOG=1` shows the
kernel's log lines. `KNOWN` marks files another open pull request is changing
(`ELSEWHERE` in `src/targets.rs`): empty that list when it merges.

## Adding a parser

Give it a module (`#[path]`), a target with a seed, and its file name in the
target's `files`, which the coverage report uses. If it can't be compiled
here, move the part that only reads bytes to a file of its own, as
`src/exec/image.rs` was. Hooks a test needs in a kernel file go under
`#[cfg(not(target_os = "none"))]`, which the kernel never compiles.

`sbc_frames` compares a hash. The frames behind it were decoded by ffmpeg 6
and BlueZ's sbcdec, both giving the input back at 65 dB; to check again after
a change to the encoder, run the test with `SBC_OUT=file` and decode the file.
