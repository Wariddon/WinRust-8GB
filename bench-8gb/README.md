# Benchmark WinRust Search on Windows x64

## Unicode search on v0.8.4

The [live benchmark](unicode-live.csv) compares the installed [mapped search build](https://github.com/Wariddon/WinRust-8GB/commit/5ea85f44c669b04c869b8944bb319ef4d2de7680) with the compact index and Unicode filter on 17 December 2026. The Windows 11 x64 PC had an Intel Core i7-1165G7 and 8 GB of RAM. Both builds used the same adaptive worker policy.

- The two service startups logged 7,508,143 and 7,508,443 entries. Both followed changes to the live drive. Those startup counts can differ from the number of records at query time.
- We ran the baseline once and the updated service twice. Each run rotated ten queries through three warm-up rounds and 20 measured rounds with 85 ms between requests. Times cover opening the named pipe through reading the reply. P95 uses the nearest rank.
- For every query, the total hit count and SHA-256 of the ordered response matched across runs. Each response contains up to 100 paths and a count of additional matches. The CSV contains aggregate metrics only. Seven queries contain Thai text, so the combined median depends heavily on the query mix.
- Memory sampling started five seconds into each run and continued roughly every 350 ms. The means cover 71, 54 and 54 samples of the service process. The `private` and `ws` rows give private commit and working set in MiB. All percentage changes use the original baseline. Negative changes indicate less memory or shorter waits.

### Reproduce the isolated comparison

The [synthetic results](unicode-synthetic.csv) use 7,508,143 generated names, including 107,669 with non-ASCII text. These runs time the search engine directly. They exclude the named pipe, desktop and live filesystem updates. The median for `report` improved in this experiment and regressed in both live runs.

Build two copies of the `rs` test executable with the same [test harness](../plugins/rust-search/src/index_ab.rs). In a separate checkout of `5ea85f4`, copy in the current `index_ab.rs` before compiling the baseline. Build the updated checkout with its own harness. Use `cargo test --manifest-path plugins/rust-search/Cargo.toml --release --locked --bin rs --no-run -j 1` in each checkout. Copy the test executables printed by Cargo to the paths used below. The recorded runs used Windows x64 GNU with release optimization level 2, LTO disabled and 16 codegen units.

```powershell
python -X utf8 bench-8gb/search_ab.py ..\before.exe ..\after.exe ..\bench-two --pairs 8 --workers 2
python -X utf8 bench-8gb/search_ab.py ..\before.exe ..\after.exe ..\bench-one --pairs 4 --workers 1
```

The [runner](search_ab.py) alternates launch order. Each pair reads the same snapshot. Round zero captures the first query after load. Five subsequent rounds measure warm requests. The runner verifies counts and ordered result digests and writes `queries.csv` and `memory.csv`. Snapshot load time varied across runs. The pooled median rose from 353.22 to 375.12 ms across 12 processes per version.

## Earlier live search on the system drive

[Live timings](live-search.csv) cover four queries against the installed search service on 17 December 2026. The service loaded a snapshot with 7,509,414 entries on Windows 11 x64 with an Intel Core i7-1165G7 and 8 GB of RAM.

- `pre-fix` used [7f4c847](https://github.com/Wariddon/WinRust-8GB/tree/7f4c847e1bb919916e8165f9a553d7e6eef46b36). Both `post-fix` and `post-repeat` used the new bigram filter with the same adaptive worker limits.
- Each phase started with one warm-up per query. The client then rotated the query order over seven rounds, measuring elapsed milliseconds from opening the named pipe to reading the complete reply. The results exclude the launcher's typing delay and rendering.
- For each query, all 21 measured responses had identical match counts and response hashes. The CSV omits filenames returned by the service. The upstream comparison in the [project README](../README.md#earlier-live-search-benchmarks) comes from a separate, earlier five-round run.
- Private committed memory rose from 216,776,704 to 248,070,144 bytes between the first and second phases. These figures cover the search process, including its index. The synthetic heap benchmark below measures temporary allocations per query.

## Synthetic benchmark

The checked-in [synthetic summary](summary.csv) records the earlier build before the bigram filter. Running the script below measures the current checkout.

This benchmark compares the current working tree with [WinRust v0.8.3](https://github.com/Lemxy/WinRust/tree/544e8c9194aee47f280dd52441d1fbc4d0aa9f1e). The script reads the original source with `git show`, so your clone must include commit `544e8c9194aee47f280dd52441d1fbc4d0aa9f1e`.

## Run the benchmark

Install Git, Python 3, and a Rust toolchain that supports the 2024 edition with a Windows linker. Open PowerShell at the repository root. Choose a fresh output directory for each run to avoid overwriting previous CSV files.

For the GNU toolchain, run the following commands.

```powershell
$env:BENCH_TOOLCHAIN = 'stable-x86_64-pc-windows-gnu'
$env:RUSTFLAGS = '-C debuginfo=0 -C link-self-contained=yes'
$env:CARGO_BUILD_JOBS = '1'
$env:Path = "$(rustc +stable-x86_64-pc-windows-gnu --print sysroot)\lib\rustlib\x86_64-pc-windows-gnu\bin;$env:Path"
python -X utf8 bench-8gb/run.py ..\bench-repeat
```

If you use MSVC with Visual Studio Build Tools, open a fresh PowerShell session at the repository root and run only the Python command.

## How the comparison works

The script creates a separate Rust crate in `bench-build` under the output directory. It extracts the index and query code from both versions, along with the new candidate ranking and worker limits. It adjusts visibility so the benchmark can call both implementations.

Both indexes contain the same 300,000 synthetic filenames. Before measuring each query, the benchmark checks that every worker configuration returns the same match count and ordered results as the original. It uses simulated CPU and RAM levels to select worker limits.

| Output | What it measures |
| --- | --- |
| `timing.csv` | Search times from a release build without allocation tracking. The four configurations rotate over 12 rounds. Each runs 12 searches per round, or 32 for the Thai query to reduce the effect of CPU timer resolution. |
| `heap.csv` | Peak additional bytes requested through Rust's global allocator in a separate release build. Three rounds per configuration run after indexing and warm-up. The measurements exclude stack space, operating system memory, earlier allocations, and allocator overhead. |
| [summary.csv](summary.csv) | Median of the per-round mean search times, mean CPU time per query from `GetProcessTimes`, and median peak additional heap usage. |
| `typing.csv` | Simulated request counts for typing `rustcode` at different speeds, using the delays in the source code. The script sends no keystrokes to the desktop. |

## Build and test

From the repository root, use the GNU environment settings above to test and build `rs` and `rs-launcher`, then check Topbar. These commands leave the installed desktop unchanged.

```powershell
Set-Location plugins/rust-search
cargo +stable-x86_64-pc-windows-gnu test --locked -j 1 --bins -- --test-threads=1 --nocapture
cargo +stable-x86_64-pc-windows-gnu build --locked -j 1 --bins
Set-Location ../topbar
cargo +stable-x86_64-pc-windows-gnu check --locked -j 1 --bins
```

When running the modified launcher, CPU or RAM usage of 90% or higher can trigger a local entry in `%LOCALAPPDATA%\WinRust\resource-spikes.log`. Set `WINRUST_NO_MONITOR` before starting the launcher to disable logging.
