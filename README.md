# WinRust 8GB

**Based on [WinRust](https://github.com/Lemxy/WinRust) by [Lemxy](https://github.com/Lemxy) and the [WinRust contributors](CONTRIBUTORS.md).**

[Wariddon](https://github.com/Wariddon) adapted [WinRust v0.8.4](https://github.com/Lemxy/WinRust/tree/0224b4990912e47ee91ba6f07fdad45e760eccb4) to reduce CPU and memory use during file searches on Windows PCs with 8 GB of RAM. This independently maintained version preserves the original Git history, licenses, and [upstream README](README.upstream.md).

> This repository provides source code for testing. The download links in the upstream README point to Lemxy's releases. To try the changes described here, [build from this repository](bench-8gb/README.md#build-and-test).

## What changed

| Feature | Behavior |
| --- | --- |
| [Adaptive search threads](plugins/rust-search/src/budget.rs) | The search service reuses up to four workers per drive. The limit drops to two when CPU usage reaches 75% or RAM usage reaches 85%, and to one at 90% CPU or 93% RAM. |
| [Search delay](common/src/search.rs) | The Alt+Space launcher and the Start menu's executable search wait 200 ms after the last keystroke to avoid repeated searches while you type. |
| [Bigram filter](plugins/rust-search/src/main.rs) | The index stores a 32-bit mask of adjacent byte pairs for each filename. The search skips names missing a required pair and checks every remaining candidate in full. |
| [Result ranking](plugins/rust-search/src/candidates.rs) | Each part of the index retains its top 1,000 candidates while counting every match. The service merges the candidates, ranks the best 1,000 by path, and returns up to 100 results. |
| [Background priority](plugins/rust-search/src/main.rs) | Under heavy load, the service lowers thread priority for index creation, updates, and saves. It restores the previous priority when each task finishes. |
| [Resource monitoring](plugins/rust-search/src/monitor.rs) | The launcher checks CPU and RAM usage every second. If either reaches 90%, it logs at most one event per minute. |

### Keyboard layout and lock state

When WinRust handles Win+Space, a retry can only reach the original app while its window, focused control, thread and layout still match. A new request replaces the pending retry. Apps that ignore both directed requests may require the Windows language shortcut. WinRust no longer forces focus or synthesizes Win+Space on a timeout.

An arrow with a bar underneath next to the language label indicates Caps Lock. An underline below the label indicates Shift. Both can appear at once. The bar reads these states when the foreground changes and during the existing language refresh cycle. It does not toggle either key.

### Local diagnostic logs

The launcher writes to `%LOCALAPPDATA%\WinRust\resource-spikes.log`. Each entry lists up to three programs by CPU usage over the following second and up to three by private committed memory. The log rotates at 256 KiB and keeps one previous copy.

To disable logging, set the `WINRUST_NO_MONITOR` environment variable before starting the launcher.

## Live search benchmarks

These measurements cover the previous v0.8.3-based builds. They predate the v0.8.4 merge.

On a Windows 11 PC with 8 GB of RAM and an Intel Core i7-1165G7, the bigram filter cut median search time for `report` from **211.01 ms to 52.96 ms**. A second run took **51.85 ms**. The service loaded a snapshot of 7,509,414 entries from the system drive.

| Query | Matches | Upstream v0.8.3 (ms) | Before filter (ms) | With filter (ms) | Repeat (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| `notepad.exe` | 11 | 62.58 | 150.18 | 40.76 | 36.18 |
| `report` | 11,895 | 79.60 | 211.01 | 52.96 | 51.85 |
| `main.rs` | 243 | 70.26 | 173.37 | 40.84 | 57.06 |
| Thai text | 9 | 175.60 | 73.12 | 17.63 | 18.22 |

We measured each request through the search service's named pipe after warm-up. The last three columns show medians of seven requests each. The [previous build](https://github.com/Wariddon/WinRust-8GB/tree/7f4c847e1bb919916e8165f9a553d7e6eef46b36) and both filtered runs returned the same results in the same order for all four queries. The times exclude the 200 ms typing delay and screen rendering.

The upstream column gives historical context from five requests per query on the same PC. The live index and system load changed between sessions. For example, `main.rs` had 226 matches in the upstream run and 243 in the three later runs.

**Memory cost.** The filter uses four bytes per index slot. The search process used 29.84 MiB more private committed memory after the change. The service rebuilds the masks from existing snapshots without changing the on-disk format. Single-character ASCII queries still require a full scan.

[Raw live timings](bench-8gb/live-search.csv) · [Benchmark methods](bench-8gb/README.md) · [Earlier synthetic results](bench-8gb/summary.csv)

## License and attribution

Copyright (c) 2026 Lemxy. WinRust is available under the [MIT License](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE), at your option. This adaptation retains both licenses.
