# App policy, mapped snapshots and growth diagnostics

These changes target the interactive rs-launcher and the rs file search service. They do not install a service or edit Windows settings.

## Optional app rules

Create %LOCALAPPDATA%\WinRust\app-policy.txt as UTF-8 with one absolute path per line. Example for two fictional standalone programs

    sleep|C:\Tools\OfflineViewer.exe
    focus|C:\Tools\Previewer.exe

The launcher starts the worker only if there are valid rules and it is unelevated. It checks up to 32 exact paths. A missing or empty file stops the worker. Restart the launcher to enable it again. Rules are read at the next sampling cycle. Use a single rule per executable. A rule covers all eligible instances of that executable.

- Only opt in disposable, standalone desktop applications. Keep calls, chat, playback, VPNs, builds, downloads and anything saving data out of this list. Common executable names are filtered as a precaution. Name filters and I/O sampling cannot identify every activity.
- Sleep requires all visible windows minimized, a known different foreground process, ten quiet minutes, no observed children, and matching process identity. The policy resets after a gap over six seconds, more than 50 ms of CPU time or over 16 KiB of read/write traffic between consecutive samples. Windows must support process state objects. A lease pauses threads for roughly three seconds followed by at least one awake cycle. The launcher checks for foreground or restored windows about every 120 ms during a lease. Scheduling delays can extend these intervals. Closing the state handle releases that suspension. No forced working set eviction. Sleeping can delay timers, network messages and UI requests.
- Focus temporarily lowers eligible background processes from Normal to Below Normal for up to about 750 ms per one-second cycle. The rest of each cycle lets them compete normally. It checks foreground changes while active and restores only if the class is still Below Normal. An abnormal launcher termination may leave a changed priority until the affected process restarts. No real-time priorities or affinity changes in production.
- The service opens immutable snapshots read-only with sharing for deletion. It validates UTF-8 and record bounds, keeps packed entries and bigram masks in RAM and maps the name range. New names append to an owned buffer. The on-disk format is unchanged. If mapping fails it falls back to an owned read. Compaction can return the arena to owned storage. Atomic replacement can retain one extra snapshot on disk while a view exists.
- The existing launcher monitor samples accessible processes approximately once per minute and shares the snapshot with concurrent pressure alerts. The local rotating resource-spikes.log under %LOCALAPPDATA%\WinRust records sustained_growth for an increase of at least 128 MiB in private commit over 10 intervals, at least eight increases of 4 MiB or more, and no drop of 16 MiB or more. A process is identified by PID and creation time. A missed sample over 90 seconds resets history. Repeated alerts are throttled for an hour. Inspect the application before concluding it leaks. Set WINRUST_NO_MONITOR to opt out of the whole monitor.

## Reproduce on Windows x64

Build the rs and rs-launcher test executables from plugins/rust-search with Cargo. The harness uses test binaries only, with no shell restart or connection to the service.

    cargo test --locked --release --bins --no-run -j 1

From the repository root, pass the paths printed by Cargo. Use an output directory outside the repository.

    python bench-8gb/policy.py ..\bench-output --launcher <launcher-test.exe> --search <rs-test.exe> --pairs 8

By default the before path uses the owned reader in the current source. To measure the actual pre-change search code, use --before <eco-test.exe> with the same index_ab.rs test in an Eco source copy. Include the module under cfg(test), replace the mapped load branch with unreachable!() and omit the prefix assertion there. The reported comparison used this separate baseline. Use a local writable disk with at least 300 MiB free for the temporary synthetic snapshot. The search harness alternates order, starts a fresh process per measurement, and rejects differing result hashes. The working set includes mapped pages. The OS may retain cached file pages after unmapping.

The app benchmarks bypass the ten-minute eligibility delay and apply only the production state and priority operations to their own child processes. Test workers have hard timeouts. Focus pins both workers to the same allowed logical CPU for contention. Neither measurement represents system-wide power, temperature or responsiveness. The growth test replays synthetic traces and times read-only sampling of live processes without saving their names.
