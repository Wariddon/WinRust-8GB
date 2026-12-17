# Terminal Eco desktop

This is a change to the WinRust rust-explorer binary. The normal file browser and Recycle Bin still use their existing entry points. For the shell, --desktop now creates the Terminal Eco view under the same Progman class and rs-desktop title used by the watchdog. The former desktop can still be selected with --desktop --classic or by placing a file named classic-desktop in %LOCALAPPDATA%\WinRust before the next desktop start. The change only takes effect when the new binary is used. Do not run a second shell desktop on your active session.

## Try it first

Launch the new binary with --eco-preview to use a normal, maximized, closeable window. The preview can open real files and apps. It does not install anything, turn off Explorer or save a project selection. Closing it returns to the existing desktop. The separate WinRust taskbar and existing Alt+Space launcher retain their own settings. There is no second global keyboard hook.

- Select a folder and press Enter to open it. The shell remembers folders opened from this view in %LOCALAPPDATA%\WinRust\last-project.txt. A new profile starts in Documents. An absolute local folder path in WINRUST_ECO_PROJECT overrides the initial project and disables persistence. The current branch is read from a regular .git\HEAD file without launching Git. Linked worktrees with a .git file do not show a branch.
- Type a query or paste a local path. Results include a bounded project scan and results from the existing search service, including application shortcuts. Without the service the fallback is limited to 640 directory entries across up to 32 folders. Use Up, Down, Page Up and Page Down or click to select. Double click or Enter opens the result. Ctrl+Enter opens the containing directory. Esc clears the query.
- F3 toggles preview for supported text files. Input is limited to 16 KiB and 40 lines. Non-text content, hidden system data, unsupported file formats and cloud placeholders may have no preview. No syntax engine or separate WebView runs in the background.
- Use the terminal action or Ctrl+grave to start a terminal in the project. VS Code is offered when a standard installation is found. The old desktop files remain accessible via Desktop files. Right-clicking the canvas opens the user Desktop folder. The classic icon grid, wallpaper, shell background menu, and desktop drag and drop are only available in classic mode.
- On a multi-monitor desktop the canvas spans the virtual screen and the controls sit inside the primary work area. The app only paints on demand. No wallpaper watcher, periodic recycle-bin scan, or icon compositor is started in Eco mode.

## Measure

Build the old and new rust-explorer with the same Rust toolchain, target and optimization flags. Save the old executable separately before rebuilding. Use the repository root as the working directory.

    cargo build --locked --release -p rust-explorer -j 1
    python bench-8gb/desktop.py ..\desktop-results --classic <old.exe> --eco <new.exe> --pairs 4 --seconds 12 --frames 60

The script creates a fresh private Windows desktop per trial. It never switches the visible desktop. It checks the window PID and the presence or absence of the native edit control, then samples the launched process only and disposes of that process. No user application is terminated. A 2 second settling period precedes each idle window. CPU time combines kernel and user time. CPU percentage is divided by elapsed time and logical processor count. The timer has finite resolution. The separate cycle counter can detect small workloads when CPU time rounds to zero. Paint trials request synchronous full redraws with children. These are stress tests, not frame rates during normal use.

For keyboard and screenshot checks run a separate --eco trial with --ui --pairs 1 --project <example-folder> and a folder containing multiple filenames matching bench. This optional step requires Pillow. Supplying --preview checks the normal preview window and its close action. Captures may contain local filenames. Use synthetic data for public screenshots.
