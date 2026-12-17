# WinRust 8GB

**Based on [WinRust](https://github.com/Lemxy/WinRust) by [Lemxy](https://github.com/Lemxy) and the [WinRust contributors](CONTRIBUTORS.md).**

[Wariddon](https://github.com/Wariddon) adapted [WinRust v0.8.4](https://github.com/Lemxy/WinRust/tree/0224b4990912e47ee91ba6f07fdad45e760eccb4) to reduce CPU and memory use during file searches on Windows PCs with 8 GB of RAM. This independently maintained version preserves the original Git history, licenses, and [upstream README](README.upstream.md).

> This repository provides source code for testing. The download links in the upstream README point to Lemxy's releases. To try the changes described here, [build from this repository](bench-8gb/README.md#build-and-test).

## Thai search on a live Windows drive

On an 8 GB Windows 11 PC with about 7.5 million indexed files and folders, median search time for `ไทย` fell from **31.235 ms to 1.715 ms**. A second run took **2.025 ms**. The service now skips ASCII-only filenames whenever a query contains a non-ASCII character.

| Query | Matches | Before (ms) | After (ms) | Repeat (ms) |
| --- | ---: | ---: | ---: | ---: |
| `ไทย` | 9 | 31.235 | 1.715 | 2.025 |
| `เอกสาร` | 28 | 26.095 | 1.860 | 2.170 |
| `ภาษา` | 2 | 29.030 | 0.940 | 0.955 |
| `ไ` | 109 | 56.450 | 2.665 | 3.100 |
| `ง` | 571 | 51.495 | 3.670 | 4.810 |
| `notepad.exe` | 11 | 46.085 | 44.450 | 46.015 |
| `report` | 12,073 | 79.135 | 82.595 | 89.225 |
| `main.rs` | 247 | 74.985 | 73.870 | 68.240 |

**One query regressed.** The median for `report` rose by 4.4% in the first run and 12.8% in the repeat. Its 95th percentile rose from 108.92 ms to 118.18 ms and 114.74 ms.

| Search process memory | Before | After | Repeat |
| --- | ---: | ---: | ---: |
| Mean private commit | 108.57 MiB | 94.72 MiB | 94.82 MiB |
| Mean working set | 240.29 MiB | 238.78 MiB | 238.82 MiB |

Private commit fell by **13.85 MiB**. The working set, which includes resident pages from the mapped index, fell by **1.52 MiB**. The two measures overlap. Neither measures total system RAM.

Each timing is the median of 20 requests through the installed service after warm-up. The test excludes the launcher's typing delay and screen rendering. Across 600 measured requests, each query returned the same count and ordered response in all three runs. The drive stayed live, so index contents and system load could change.

[All ten queries and percentiles](bench-8gb/unicode-live.csv) · [Method and separate synthetic test](bench-8gb/README.md#unicode-search-on-v084)

## Terminal Eco and the 8 GB build

The new desktop replaces the wallpaper and icon grid with a keyboard launcher. It remembers a project folder and offers a text preview on F3. To try it in a normal window, run these commands from the repository root on Windows with Rust installed.

```powershell
cargo build --release --locked -p rust-explorer -j 1
.\target\release\rust-explorer.exe --eco-preview
```

The preview opens real files and applications. It leaves the installed shell in place. Read the [desktop guide](bench-8gb/desktop.md) for keyboard shortcuts and the classic desktop fallback before switching shells.

The search service now maps snapshot names read-only. The optional Sleep and Focus rules require an explicit list of applications. Leave meeting, chat, backup and download applications off that list. The launcher also checks for sustained memory growth, which can have legitimate causes. See the [app policy and search guide](bench-8gb/policy.md).

### Earlier desktop and synthetic search benchmarks

| Metric | Before | After |
| --- | ---: | ---: |
| Desktop working set at idle | 48.72 MiB | 12.12 MiB |
| Desktop private working set at idle | 14.05 MiB | 1.55 MiB |
| Desktop CPU time for 60 forced redraws | 546.88 ms | 234.38 ms |
| Search private commit increase during load | 250.17 MiB | 100.37 MiB |
| Search working set after queries | 258.59 MiB | 228.37 MiB |
| Median warm query time | 8.12 ms | 7.46 ms |

The [desktop measurements](bench-8gb/desktop-results.csv) compare four alternating pairs of classic and Terminal Eco processes on isolated Windows desktops at 1920 × 1080. Each idle sample lasted 12 seconds. The taskbar and other applications were outside the measurement. Working sets include shared pages, so the difference overstates the memory freed across the PC.

Before the Unicode optimization, the [search and policy measurements](bench-8gb/policy-results.csv) used a separate experiment. Eight pairs of fresh processes read the same 7.48 million synthetic records. Ordered results matched. Timing varied by query, with the Thai query taking 1.4% longer. Sleep and Focus used test workers. The growth detector caught 60 of 80 simulated leaks and flagged 20 of 160 normal traces. These tests do not measure laptop temperature or battery life.

## What changed

| Feature | Behavior |
| --- | --- |
| [Adaptive search threads](plugins/rust-search/src/budget.rs) | The search service reuses up to four workers per drive. The limit drops to two when CPU usage reaches 75% or RAM usage reaches 85%, and to one at 90% CPU or 93% RAM. |
| [Search delay](common/src/search.rs) | The Alt+Space launcher and the Start menu's executable search wait 200 ms after the last keystroke to avoid repeated searches while you type. |
| [Compact index](plugins/rust-search/src/main.rs) | Common records use 8 bytes for the name offset, parent and length, down from 10. Long names and large parent IDs use a separate table. Existing snapshots remain compatible. |
| [Unicode queries](plugins/rust-search/src/candidates.rs) | A bitmap marks filenames containing non-ASCII text. The service updates it on inserts, renames and deletions. Selective ASCII queries check groups of eight masks at a time. |
| [Bigram filter](plugins/rust-search/src/main.rs) | The index stores a 32-bit mask of adjacent byte pairs for each filename. The search skips names missing a required pair and checks every remaining candidate in full. |
| [Result ranking](plugins/rust-search/src/candidates.rs) | Each part of the index retains its top 1,000 candidates while counting every match. The service merges the candidates, ranks the best 1,000 by path, and returns up to 100 results. |
| [Background priority](plugins/rust-search/src/main.rs) | Under heavy load, the service lowers thread priority for index creation, updates, and saves. It restores the previous priority when each task finishes. |
| [Resource monitoring](plugins/rust-search/src/monitor.rs) | The launcher checks CPU and RAM usage every second. If either reaches 90%, it logs at most one event per minute. |

### Keyboard layout and lock state

When WinRust handles Win+Space, a retry can only reach the original app while its window, focused control, thread and layout still match. A new request replaces the pending retry. Apps that ignore both directed requests may require the Windows language shortcut. WinRust no longer forces focus or synthesizes Win+Space on a timeout.

An arrow with a bar underneath next to the language label indicates Caps Lock. An underline below the label indicates Shift. Both can appear at once. The bar reads these states when the foreground changes and during the existing language refresh cycle. It does not toggle either key.

### Resource controls for 8 GB systems

Click the built-in CPU or RAM indicator on a horizontal bar for the top six processes grouped by executable name and ranked by private working set. The menu also shows available memory, the local mode and a Task Manager shortcut. Protected processes may be missing. The snapshot is taken on click. The RAM indicator changes color during critical pressure.

| Memory load | Mode | Start icons retained when closed | Launcher icon budget | Interval between enabled launcher startup entries |
| --- | --- | ---: | ---: | ---: |
| Below 75% | Normal | 512 | 256 | 1 s |
| 75–84% | Balanced | 256 | 128 | 2 s |
| 85–92% | Eco | 128 | 64 | 4 s |
| 93% or higher | Critical | 64 | 24 | 7 s |

The [policy](common/src/resources.rs) waits for five lower samples before relaxing memory limits. Ten consecutive CPU samples at or above 75% request cooling mode. Twenty at or below 55% release it. This signal measures sustained load. It cannot report temperature. The search service defers optional disk snapshots while cooling or critical and continues journal replay and foreground searches. Background workers use lower priority and Windows EcoQoS where supported.

Start preloads at most 96 or 32 icons in the two lighter modes. Other modes load visible rows on demand. Closing Start allows eviction after the fade. The launcher drops hidden search results after 15 seconds and frees icons under pressure. Startup pacing only covers launcher startup entries and WinRust's own preparation. Existing Windows startup registrations and third-party apps stay under user control. Chrome Memory Saver and Windows power preferences are separate machine settings.

### Local diagnostic logs

The launcher writes to `%LOCALAPPDATA%\WinRust\resource-spikes.log`. Each entry lists up to three programs by CPU usage over the following second and up to three by private committed memory. The log rotates at 256 KiB and keeps one previous copy.

To disable logging, set the `WINRUST_NO_MONITOR` environment variable before starting the launcher.

## Earlier live search benchmarks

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
