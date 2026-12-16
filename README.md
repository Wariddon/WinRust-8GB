# WinRust 8GB

**Based on [WinRust](https://github.com/Lemxy/WinRust) by [Lemxy](https://github.com/Lemxy) and the [WinRust contributors](CONTRIBUTORS.md).**

[Wariddon](https://github.com/Wariddon) adapted [WinRust v0.8.3](https://github.com/Lemxy/WinRust/tree/544e8c9194aee47f280dd52441d1fbc4d0aa9f1e) to reduce CPU and memory use during file searches on Windows PCs with 8 GB of RAM. This independently maintained version preserves the original Git history, licenses, and [upstream README](README.upstream.md).

> This repository provides source code for testing. The download links in the upstream README point to Lemxy's releases. To try the changes described here, [build from this repository](bench-8gb/README.md#build-and-test).

## What changed

| Feature | Behavior |
| --- | --- |
| [Adaptive search threads](plugins/rust-search/src/budget.rs) | The search service reuses up to four workers per drive. The limit drops to two when CPU usage reaches 75% or RAM usage reaches 85%, and to one at 90% CPU or 93% RAM. |
| [Search delay](common/src/search.rs) | The Alt+Space launcher and the Start menu's executable search wait 200 ms after the last keystroke to avoid repeated searches while you type. |
| [Result ranking](plugins/rust-search/src/candidates.rs) | Each part of the index retains its top 1,000 candidates while counting every match. The service merges the candidates, ranks the best 1,000 by path, and returns up to 100 results. |
| [Background priority](plugins/rust-search/src/main.rs) | Under heavy load, the service lowers thread priority for index creation, updates, and saves. It restores the previous priority when each task finishes. |
| [Resource monitoring](plugins/rust-search/src/monitor.rs) | The launcher checks CPU and RAM usage every second. If either reaches 90%, it logs at most one event per minute. |

### Local diagnostic logs

The launcher writes to `%LOCALAPPDATA%\WinRust\resource-spikes.log`. Each entry lists up to three programs by CPU usage over the following second and up to three by private committed memory. The log rotates at 256 KiB and keeps one previous copy.

To disable logging, set the `WINRUST_NO_MONITOR` environment variable before starting the launcher.

## Search benchmarks

We compared both versions on Windows 11 x64 with an Intel Core i7-1165G7 and 8 GB of RAM. The table shows median search times after warm-up on an index of 300,000 synthetic filenames. Timings exclude the typing delay and screen rendering.

| Query | Matches | Upstream, 8 threads (ms) | This version, 4 threads (ms) |
| --- | ---: | ---: | ---: |
| `report` | 300,000 | 13.172 | 3.330 |
| `299999` | 1 | 1.952 | 2.300 |
| Thai text | 300 | 9.535 | 0.493 |
| `missing` | 0 | 1.818 | 2.203 |

For `report`, peak temporary heap use fell from 11.87 MiB to about 80 KiB. Searches with one match or no matches took slightly longer. The benchmark measures extra heap allocations during a search. It does not measure total system RAM use or application startup time.

[Reproduce the benchmarks](bench-8gb/README.md) · [Results for all load levels](bench-8gb/summary.csv) · [Original documentation](README.upstream.md)

## License and attribution

Copyright (c) 2026 Lemxy. WinRust is available under the [MIT License](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE), at your option. This adaptation retains both licenses.
