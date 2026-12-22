<p align="center">
  <img width="32%" src="https://github.com/user-attachments/assets/2cf6431e-e9a5-4f03-98ce-d8c975ddde77" alt="oboromi logo"/>
</p>

<p align="center">
  <a href="license.txt"><img alt="License" src="https://img.shields.io/badge/license-AGPL--3.0-blue.svg?style=flat"></a>
  <a href="https://discord.gg/g9sehj8bPz"><img alt="Discord" src="https://img.shields.io/discord/1387476383663390732?style=flat&label=Discord&color=5865F2&logo=discord&logoColor=white"></a>
</p>

<h4 align="center">(◕‿◕)&nbsp;&nbsp;join our discord ↑</h4>

<h1 align="center">oboromi</h1>
<h4 align="center">a work-in-progress nintendo switch 2 emulator foundation</h4>
<h5 align="center">written lowercase.</h5>

oboromi is an experimental emulator written in Rust, with a Qt 6 / QML desktop frontend powered by [qtbridge-rust](https://github.com/qt/qtbridge-rust).

## status

oboromi runs small AArch64 programs and replays GPU copy commands. Commercial
games don't boot yet.

[![oboromi progress map][progress-map]][progress]

you can click the map for a closer look at Switch 2 CPU instructions, shaders and Horizon services.

- **CPU and homebrew.** [rapid][rapid] runs the bundled NRO demo and supports
  a subset of A64 scalar floating-point and NEON instructions.
- **Horizon.** The ExeFS runner handles threads, events, mutexes and memory
  permissions. It can read a matching RomFS image.
- **GPU.** Nintendo Switch 2 Welcome Tour opens the NVIDIA control device,
  queries GPU characteristics and opens the default display. It still stops
  before rendering a frame. The Qt texture demo runs separately.

### try it

- In **Library**, choose a folder containing NUP games or NRO files.
  Double-click a title to start it. Press F5 to rescan.
- [NUP v1](https://github.com/a55uka/nup) games open directly. oboromi uses the
  newest bundled update and reads RomFS files on demand. Update-only packages
  and DLC are unsupported. The bar tracks module loading. Game rendering is
  still in development.
- **Logs** shows the session output. In **Settings**, you can open a console
  at startup and filter its output. When launched from a terminal, oboromi
  reuses it. Otherwise, Linux builds try the default terminal and fall back
  to a separate Qt window.
- Right-click a title for **Properties**. **Settings** controls the NUP
  timeout and whether the library scans subfolders.
- Open **Tools** for CPU and GPU tests.
- Open the [texture demo](docs/ampere-gpu.md#texture-demo) to try a copy with your own image.
- Choose **File > Run NRO demo** or **Open file...** to run a guest and see
  its debug output and stop reason. [Homebrew guide](CONTRIBUTING.md#running-a-homebrew-image)
- Run a standalone NSO from the terminal. [NSO guide](CONTRIBUTING.md#running-a-standalone-nso)
- Boot an extracted ExeFS from the terminal. [ExeFS guide](CONTRIBUTING.md#booting-an-extracted-exefs)

[progress]: https://0xnikilite.github.io/oboromi/
[progress-map]: https://0xnikilite.github.io/oboromi/status.svg
[rapid]: https://codeberg.org/Nikilite/rapid-arm-emu

## repository

- `oboromi/` Rust emulator, CLI, and Qt 6 / QML desktop frontend
- `gpu/` standalone Ampere GPU & Vulkan crate (`oboromi-gpu`)
- `scripts/` code-generation and helper scripts
- `docs/` documentation

## building

Requirements: Rust (Cargo) and Qt 6 (with Qt Quick / QML and `qmake6` on `PATH`).

```sh
# Launch the desktop UI
cargo run -p oboromi

# Run a guest headlessly from the CLI
cargo run -p oboromi -- guest --format nro
cargo run -p oboromi -- guest --format nup --path path/to/game.nup
cargo run -p oboromi -- guest --format exefs --path path/to/exefs_dir

# Run the workspace test suite
cargo test --workspace
```

See [`CONTRIBUTING.md`](CONTRIBUTING.md) for setup and build instructions.

## license

AGPL-3.0. See [`license.txt`](license.txt).

## what does the name mean?

**oboromi (朧実)** is a constructed japanese neologism combining **朧 (oboro**, "hazy/vague") + **実 (-mi**, "essence/fruit").

it means **"the tangible essence of imperfection."** even if oboromi was ever finished, it could never be perfect, and that's not a failure, just what it means to be an emulator.
