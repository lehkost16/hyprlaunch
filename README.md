# Hyprlaunch (Noctalia Plugin)

A native **Noctalia Shell** (v5.7+ Luau) plugin for orchestrating **Hyprland 0.56+** startup workflows, with a status bar widget, visual pipeline editor panel, `/wf` launcher provider, and background workflow runner.

> Looking for the legacy standalone Rust CLI/TUI? It is archived on the [`rust-tui`](https://github.com/lehkost16/hyprlaunch/tree/rust-tui) branch.

## Features

- **Bar Widget (`status`)**: Shows the active default workflow and live execution progress; left-click opens the visual manager panel, right-click runs or cancels the active workflow.
- **Visual Pipeline Manager (`manager`)**: Native Noctalia Material You panel with real application icons, fuzzy `.desktop` app search, sequential and parallel app launch groups, shell scripts, delays, native Hyprland `openwindow` event waits, desktop notifications, Hyprland Lua dispatches, guard conditions (battery/AC, process, time window), session snapshot capture, and health checks.
- **Launcher Integration (`workflows`)**: Type `/wf <query>` in the Noctalia launcher to fuzzy-search and run any workflow immediately.
- **Background Runner (`runner`)**: Executes workflows off-UI via Hyprland 0.56+ Lua (`hl.dsp.exec_cmd` / `hl.dsp.*`), supports optional auto-run on startup, and exposes IPC commands.
- **Zero External Binary Dependencies**: Pure Luau requiring only `hyprctl` on `PATH`. Stores workflows in Noctalia's per-plugin data directory (`noctalia.pluginDataDir()/config.json`) by default.

## Installation

Add this repository as a Noctalia plugin source and enable `lehkost16/hyprlaunch`:

```sh
noctalia msg plugins source add hyprlaunch git https://github.com/lehkost16/hyprlaunch
noctalia msg plugins enable lehkost16/hyprlaunch
```

For full usage, settings, and IPC documentation, see [`hyprlaunch/README.md`](hyprlaunch/README.md).

## License

The Noctalia plugin in [`hyprlaunch/`](hyprlaunch/) is licensed under MIT (`plugin.toml`).
