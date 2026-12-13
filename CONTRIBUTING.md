updated : 08/08/2026

# contributing to oboromi

Thanks for the interest! oboromi is an (not yet what you probably think) emulator written in Rust

## before you start

You'll need:
- **Rust** stable, latest version ([rustup](https://rustup.rs) if you don't have it)
- **CMake** latest version
- **Ninja** (`winget install Ninja-Build.Ninja` on Windows, or your package manager on Linux/macOS)
- **C++ compiler**: MSVC on Windows (via Visual Studio 2022/2026 Build Tools), Clang on Linux/macOS
- **Qt 6** (6.12.0 or later recommended)

### installing Qt

**Windows:**
Download Qt from [qt.io](https://www.qt.io/development/download-qt-installer-oss) and install it. The default installation path is usually `C:\Qt`. During installation, make sure to select the MSVC 64-bit component (e.g., `msvc2022_64`).

**Linux (Debian/Ubuntu):**
```bash
sudo apt install qt6-base-dev qt6-declarative-dev
```
For other distros, use your package manager.

**macOS:**
```bash
brew install qt@6
```

## building

> **Windows users:** run these commands from the **Developer Command Prompt** or **Developer PowerShell** for Visual Studio (not the regular PowerShell). This ensures `cl.exe` and Ninja are in your `PATH`.

### 1. configure the project

Tell CMake where Qt is installed via `CMAKE_PREFIX_PATH`:

**Windows (adjust the path to your Qt install):**
```bash
cmake -B build -G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_PREFIX_PATH="C:/Qt/6.12.0/msvc2022_64"
```

**Linux:**
```bash
cmake -B build -G Ninja -DCMAKE_BUILD_TYPE=Release
```

**macOS:**
```bash
cmake -B build -G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_PREFIX_PATH="$(brew --prefix qt@6)"
```

This only needs to be done once, or whenever you change CMake options.

### 2. build the project

same command on all platforms:

```bash
cmake --build build
```

CMake refreshes rapid-arm-emu from my (Nikilite) fork's `main` branch on
Codeberg before compiling. To build with the revision already in
`Cargo.lock`, configure with `-DOBOROMI_UPDATE_RAPID=OFF`. For direct Cargo
commands, run `cargo update -p rapid-arm-emu` first to refresh that revision.

### 3. run the executable

The executable is placed directly in `build/`:

**Windows:**
```bash
.\build\oboromi.exe
```

**Linux/macOS:**
```bash
./build/oboromi
```

## tests

```sh
cargo update -p rapid-arm-emu
cargo test --locked -p oboromi-core
```

The CPU suite uses [rapid-arm-emu](https://codeberg.org/Nikilite/rapid-arm-emu), including when
run from the GUI. Integration tests exercise multiple cores, shared guest RAM
and task control.

## running a homebrew image

In Qt, choose **File > Run NRO demo** to try the included program,
or **File > Open NRO...** to load your own homebrew.

```sh
cargo run --locked -p oboromi-core --example run_nro -- --demo
cargo run --locked -p oboromi-core --example run_nro -- /path/to/homebrew.nro
```

The runner accepts page-aligned NRO0 images and sets up a minimal homebrew
context. It captures up to 64 KiB of guest debug output via
`svcOutputDebugString` and reports a normal return, process exit, timeout or
the PC of the first unsupported call or exception. Horizon services, assets
and homebrew graphics are still ahead.

## running a standalone nso

```sh
cargo run --release --locked -p oboromi-core --example run_nso -- /path/to/program.nso
```

The headless runner loads raw or LZ4-compressed NSO0 segments, verifies the
hashes requested by the header, and runs A64 code until `svcExitProcess`.
It prints guest debug output and reports the first unsupported call or fault.
Use the ExeFS runner for programs with multiple modules.

## booting an extracted exefs

```sh
cargo run --release --locked -p oboromi-core --example run_exefs -- /path/to/exefs
```

To trace service calls with game data, pass a read-only RomFS image from
the same version as the ExeFS. The runner expects an unpacked ExeFS directory
and a raw RomFS image.

```sh
cargo run --release --locked -p oboromi-core --features trace --example run_exefs -- --romfs /path/to/romfs.bin /path/to/exefs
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

By contributing, you agree your code gets released under GNU GPLv3, same as the rest of the project.
