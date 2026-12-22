updated : 23/12/2026

# contributing to oboromi

Thanks for the interest! oboromi is an (not yet what you probably think) emulator written in Rust.

## before you start

You'll need:
- **Rust** stable, latest version ([rustup](https://rustup.rs) if you don't have it)
- **C++ compiler** (required to compile `qtbridge-rust`'s Qt bridge): MSVC on Windows (via Visual Studio 2022/2026 Build Tools), Clang or GCC on Linux/macOS
- **Qt 6** (6.12.0 or later recommended, with Qt Quick / QML and `qmake6`)

### installing Qt

**Windows:**
Download Qt from [qt.io](https://www.qt.io/development/download-qt-installer-oss) and install it. The default installation path is usually `C:\Qt`. During installation, make sure to select the MSVC 64-bit component (e.g., `msvc2022_64`) and ensure its `bin/` directory (containing `qmake6.exe`) is on your `PATH` (or set `QMAKE`).

**Linux (Debian/Ubuntu):**
```bash
sudo apt install qt6-base-dev qt6-declarative-dev qml6-module-qtquick qml6-module-qtquick-controls qml6-module-qtquick-layouts qml6-module-qtquick-dialogs
```
For other distros, use your package manager.

**macOS:**
```bash
brew install qt@6
```
Make sure `$(brew --prefix qt@6)/bin` is on your `PATH` (or set `QMAKE="$(brew --prefix qt@6)/bin/qmake6"`).

## building

> **Windows users:** run these commands from the **Developer Command Prompt** or **Developer PowerShell** for Visual Studio so `cl.exe` is in your `PATH`.

oboromi is built purely with Cargo (no CMake required):

```sh
cargo build --release -p oboromi
```

Run the desktop GUI:

```sh
cargo run --release -p oboromi
```

To refresh `rapid-arm-emu` from the tracked branch before compiling:

```sh
cargo update -p rapid-arm-emu
```

## tests

```sh
cargo test --locked --workspace
```

The CPU suite uses [rapid-arm-emu](https://codeberg.org/Nikilite/rapid-arm-emu), including when
run from the GUI. Integration tests exercise multiple cores, shared guest RAM,
process/task control, NRO/NSO/ExeFS loading, and the Ampere GPU crate (`oboromi-gpu`).

## running a homebrew image

In Qt, choose **File > Run NRO demo** to try the included program,
or **File > Open file...** to load your own homebrew.

From the terminal (either via the `guest` subcommand or the example):

```sh
cargo run --locked -p oboromi -- guest --format nro
cargo run --locked -p oboromi -- guest --format nro --path /path/to/homebrew.nro

cargo run --locked -p oboromi --example run_nro -- --demo
cargo run --locked -p oboromi --example run_nro -- /path/to/homebrew.nro
```

The runner accepts page-aligned NRO0 images and sets up a minimal homebrew
context. It captures up to 64 KiB of guest debug output via
`svcOutputDebugString` and reports a normal return, process exit, timeout or
the PC of the first unsupported call or exception. Horizon services, assets
and homebrew graphics are still ahead.

## running a standalone nso

```sh
cargo run --release --locked -p oboromi --example run_nso -- /path/to/program.nso
```

The headless runner loads raw or LZ4-compressed NSO0 segments, verifies the
hashes requested by the header, and runs A64 code until `svcExitProcess`.
It prints guest debug output and reports the first unsupported call or fault.
Use the ExeFS runner for programs with multiple modules.

## booting an extracted exefs

```sh
cargo run --release --locked -p oboromi -- guest --format exefs --path /path/to/exefs
cargo run --release --locked -p oboromi --example run_exefs -- /path/to/exefs
```

To trace service calls with game data, pass a read-only RomFS image from
the same version as the ExeFS. The runner expects an unpacked ExeFS directory
and a raw RomFS image.

```sh
cargo run --release --locked -p oboromi --features trace -- guest --format exefs --path /path/to/exefs --romfs /path/to/romfs.bin
cargo run --release --locked -p oboromi --features trace --example run_exefs -- --romfs /path/to/romfs.bin /path/to/exefs
```

The directory needs `main.npdm` and `main`. The runner maps `rtld`, `main`,
`subsdk0` through `subsdk9`, and `sdk` in loader order and enters the first
module. The guest's `rtld` handles linking. oboromi reads the address-space
type and stack size from NPDM and provides bootstrap memory and thread queries.
The runner stops at an unhandled syscall or CPU fault. Pass a timeout in
seconds after the directory to override the 60-second default.
ZBIC compression is still unsupported.

## code style

~~- Run `cargo fmt` before committing, please.~~ (skip this for now)

## opening a PR

1. Fork, branch off `main`.
2. commit changes.
3. Open the PR and explain the "why," not just the "what."

## reporting bugs

open an issue with:
- a clear title
- steps to reproduce
- what you expected vs. what actually happened

## license

By contributing, you agree your code gets released under GNU AGPLv3, same as the rest of the project.
