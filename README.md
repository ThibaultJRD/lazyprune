# lazyprune

[![Crates.io](https://img.shields.io/crates/v/lazyprune)](https://crates.io/crates/lazyprune)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

A lazygit-style TUI to win back the disk space your dev tools eat, and to see what's listening on your ports.

- **Prune** finds the heavy directories that come back by themselves (`node_modules`, `target`, `Pods`, `.venv`, Gradle and Flutter builds, package manager caches...) across JavaScript, Python, Rust, JVM, Swift, .NET, Go, PHP and more, and deletes them safely
- **Ports** lists listening processes with the project each one runs in, and kills them

![lazyprune demo](assets/demo.gif)

- A side column shows the scan status and every target type with its count and size: move in it to filter the list, `Space` selects a whole type
- Small fry stays out of the way: items under 10 MB are hidden until you press `a`
- Safe by default: never offers what git tracks, asks before deleting, and warns when a dev server is running in a project you're about to clean
- Each port shows its project, directory, uptime and memory

Switch between Prune and Ports with `Tab`, `1` or `2`. Vim-style keybindings throughout. Runs on macOS and Linux.

## Install

With [Homebrew](https://brew.sh) (macOS, no Rust toolchain needed):

```bash
brew install ThibaultJRD/tap/lazyprune
```

With Cargo:

```bash
cargo install lazyprune
```

On Linux, download a static binary (x86_64 or arm64, any distribution) from the [latest release](https://github.com/ThibaultJRD/lazyprune/releases/latest), then put it in your `PATH`:

```bash
tar -xzf lazyprune-v*-x86_64-unknown-linux-musl.tar.gz   # or aarch64-unknown-linux-musl
sudo mv lazyprune /usr/local/bin/
```

Or build from source:

```bash
git clone https://github.com/ThibaultJRD/lazyprune.git
cd lazyprune
cargo install --path .
```

## Usage

```bash
lazyprune                            # Start in prune mode (default)
lazyprune -p / --ports               # Start in ports mode
lazyprune ~/Develop                  # Scan a specific directory
lazyprune -t / --target node_modules # Only look for node_modules
lazyprune -d / --dry-run             # Print results to stdout, no TUI
lazyprune --dry-run --ports          # Print open ports to stdout
lazyprune -H / --hidden              # Also scan hidden directories (e.g. ~/.cache)
lazyprune --include-tracked          # Also show directories holding files tracked by git
lazyprune -D / --dir vendor          # Scan for arbitrary directory names (ad-hoc)
lazyprune --min-size 100M            # Hide directories under 100 MB (default: 10M from config, 0 shows all)
lazyprune --init-config              # Generate config at ~/.config/lazyprune/config.toml
```

## Interface

Each tool has a side column on the left (**Status**, then **Types** in Prune or **Filters** in Ports), the list in the middle and the **Details** of the current row on the right. `h`/`l` move the focus from panel to panel; the footer shows the keys of the focused one, and `?` lists them all.

On a narrow terminal, panels that don't fit are hidden and the focused panel takes the list's place: below 100 columns, Details shows instead of the list when focused; below 70, only the focused panel shows.

## Keybindings

### Shared

| Key | Action |
|-----|--------|
| `Tab` | Toggle between Prune and Ports |
| `1` / `2` | Switch to Prune / Ports |
| `j/k` `↑/↓` | Navigate |
| `g/G` | Jump top/bottom |
| `Space` | Toggle selection |
| `v` | Invert selection |
| `Ctrl+a` | Select all (again: none) |
| `/` | Filter |
| `s` | Cycle sort |
| `h/l` `←/→` | Move between panels (Types/Filters, list, details) |
| `Enter` | Open details panel |
| `Esc` | Back to list |
| `?` | Help |
| `q` / `Ctrl+c` | Quit |

### Prune mode

The left column shows the scan status and every target type with its count and size. In the **Types** panel (`h` from the list), `j/k` filters the list by type as you move (`All` clears it) and `Space` selects every shown item of that type: `h`, `j` to `node_modules`, `Space`, `d`. Keys acting on the whole view or the selection (`s`, `a`, `p`, `r`, `/`, `d`, `Ctrl+a`, `v`) work from the Types panel too.

| Key | Action |
|-----|--------|
| `d` | Delete selected directories |
| `p` | Toggle project grouping |
| `r` | Rescan |
| `a` | Show/hide items under `min_size` |
| `o` | Reveal in file manager |
| `y` | Copy path (in details) |

### Ports mode

The **Filters** panel (`h` from the list) picks the protocol as you move (`j/k`: All, TCP, UDP); `Space` selects every shown port of that protocol, or toggles the dev port filter on its last line. `s`, `a`, `r`, `/`, `d`, `Ctrl+a`, `v` work from it too.

| Key | Action |
|-----|--------|
| `d` | Kill selected ports |
| `a` | Toggle dev port filter |
| `r` | Refresh port list |
| `o` | Open in browser |

## Config

Override defaults with `~/.config/lazyprune/config.toml` (`lazyprune --init-config` writes a copy of the defaults there to start from). For example:

```toml
root = "~"
min_size = "10M"   # hide smaller items ("0" shows all; `a` toggles them in the TUI)
skip = [".Trash", "Library", "Applications"]

[[targets]]
name = "node_modules"
dirs = ["node_modules"]
indicator = "package.json"

[[targets]]
name = "npm cache"
paths = ["~/.npm/_cacache"]

# --- Ports mode ---
[ports]
# Only show ports matching these ranges on startup (toggle with 'a' in TUI)
dev_filter_enabled = true
# Port ranges to show when dev filter is active (supports "PORT" and "START-END")
dev_filter = ["3000-3009", "4000-4009", "5173-5174", "8080-8090"]
```

Each setting you write **replaces** its default as a whole; settings you leave out keep their default:
- `root`, `skip`, `min_size` -- your value replaces the default one (your `skip` list is not added to the default list)
- `[[targets]]` -- as soon as your file has one, only your targets are scanned. A file with just a `node_modules` target finds only `node_modules`: no other default target, no global cache
- `[ports]` -- each key replaces its default on its own

New default targets from later versions don't reach a config file that lists its own `[[targets]]`: compare it with [`config.default.toml`](config.default.toml) to pick them up.

**Targets** have:
- `dirs` -- directory names to look for (nested paths like `.yarn/cache` work too)
- `indicator` (optional) -- a file, or a list of files, one of which must exist in the project dir to confirm it's a real target. A `*` matches any part of a name in the project dir (`"*.csproj"`)
- `paths` (optional) -- fixed locations such as global caches, checked directly instead of searched for (`~` is your home). Shown only when under the scan root; missing ones are ignored

A target needs `dirs`, `paths`, or both.

Default targets, in projects (most confirmed by a project file, e.g. `package.json`, `Cargo.toml`, `*.csproj`):
- **JavaScript / TypeScript**: `node_modules`, `.yarn/cache`, `.pnpm-store`, `dist`, `coverage`, `.next`, `.nuxt`/`.output`, `.svelte-kit`, `.angular/cache`, `.nx/cache`, `.turbo`, `.parcel-cache`, `.expo`, `.docusaurus`, `storybook-static`
- **Python**: `.venv`/`venv`, `.tox`/`.nox`, `.mypy_cache`, `.pytest_cache`, `.ruff_cache`
- **Mobile**: `Pods`, Gradle `.gradle`/`build`/`.cxx`/`.externalNativeBuild`, Flutter `.dart_tool`/`build`
- **Compiled languages**: Rust `target`, Maven `target`, SwiftPM `.build`, .NET `bin`/`obj`, Go `vendor`, Elixir `_build`/`deps`, Haskell `.stack-work`/`dist-newstyle`, Zig `.zig-cache`/`zig-out`, CMake `build` (once configured)/`cmake-build-*`
- **Others**: PHP `vendor`, Ruby `vendor/bundle`, Terraform `.terraform`, Unity `Library`, Godot `.godot`

Default global caches (macOS and Linux locations):
- **JavaScript**: npm, pnpm store and cache, Yarn (classic and Berry), Bun, Deno, node-gyp, Electron, Playwright, Cypress, Puppeteer
- **Python**: pip, uv, Poetry, pre-commit, Conda packages
- **JVM / mobile**: Gradle, Maven, CocoaPods, Carthage, SwiftPM, Xcode DerivedData and DeviceSupport, Simulator caches, pub (Dart/Flutter)
- **Others**: Cargo registry and git checkouts, Go modules and build cache, Composer, NuGet, Homebrew, ccache, sccache

All of them are re-downloaded or rebuilt on demand (install, build, or the tool's own install command). AI models, simulators and IDE data are not.

**Ports** config:
- `dev_filter_enabled` -- only show ports in the configured ranges on startup
- `dev_filter` -- list of port ranges (`"3000-3009"`) and individual ports (`"5173"`)

## How it works

**Prune mode:**
- Walks the filesystem, computes disk usage in parallel with [rayon](https://crates.io/crates/rayon)
- Sizes are what deleting a directory frees: hard-linked files also present elsewhere (e.g. a pnpm store) are shown as shared, not counted
- Skips hidden directories unless they match a target
- Never walks into `skip` directories. One skipped by name is still shown when it is a target itself (a Unity project's `Library` despite the default `Library` entry); one skipped by path (with a `/`) is not
- Leaves out directories holding files tracked by git (a committed `dist`, a Yarn zero-install cache): deleting them would change the repo. `--include-tracked` shows them
- Global caches (`paths`) are checked directly, even inside skipped or hidden directories, and never walked into
- Never follows symlinks
- Deletion requires explicit confirmation; the confirmation first checks for dev servers (processes listening on a port) running in the projects being deleted and warns about them, since deleting their dependencies breaks them

**Ports mode:**
- Lists listening ports (TCP `LISTEN`, bound UDP) via `lsof`, one row per port/protocol/process. `lsof` ships with macOS; on Linux, install it from your distribution if it's missing (`apt install lsof`, `dnf install lsof`...)
- Shows each process's project: the git repo of its working directory (`repo`, or `repo/dir` from a subfolder), else the folder's name; details add the directory, uptime and memory (`ps`). `/` filters by project too
- Dev filter hides system ports, showing only your dev servers
- Kill sends SIGTERM once per process, then SIGKILL after 3s if it survives; a PID that no longer runs the scanned process is never signalled
- Kill requires explicit confirmation

## License

MIT
