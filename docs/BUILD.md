# Building ViPr

These steps are for **Windows 10 or 11, 64-bit**, which is what ViPr is built and tested on. Run the commands
in PowerShell from the project folder.

## 1. Install the tools

| Tool | Why | Needed for |
|---|---|---|
| [Visual Studio](https://visualstudio.microsoft.com/) or its Build Tools, with "Desktop development with C++" | compiles whisper.cpp, llama.cpp and FFmpeg | everything |
| [Rust](https://rustup.rs/), a current stable version | the app itself | everything |
| [CMake](https://cmake.org/download/) | builds the speech and AI engines | workers |
| [uv](https://docs.astral.sh/uv/) | downloads libclang 18; runs the Python and TOML linters | everything |
| [vcpkg](https://github.com/microsoft/vcpkg) | builds the FFmpeg libraries | everything |
| `make` (optional) | shortcuts for the commands below | optional |

Install vcpkg and tell the build where it is:

```powershell
git clone https://github.com/microsoft/vcpkg C:\vcpkg
C:\vcpkg\bootstrap-vcpkg.bat
[Environment]::SetEnvironmentVariable('VCPKG_ROOT', 'C:\vcpkg', 'User')
$env:VCPKG_ROOT = 'C:\vcpkg'
```

If Windows refuses to run a script, start it as
`powershell -ExecutionPolicy Bypass -File scripts\<name>.ps1`.

## 2. One-time setup

```powershell
scripts\setup-build-tools.ps1   # libclang 18 into tools\ (newer versions break the bindings)
scripts\setup-ffmpeg.ps1        # builds FFmpeg with x264 and x265; slow the first time
```

or `make setup` for both.

## 3. Build and run the app

```powershell
cargo run --release -p vipr
```

This builds the window, the player, editing and export. Transcribing also needs the **workers** below.

## 4. Build the workers

Speech recognition and text cleanup run in separate programs, built once per kind of graphics card.

```powershell
cargo build --release -p diar-worker -p gpu-detect -p engine-cli
scripts\build-workers.ps1 -Backend cpu      # runs on any computer: build this one at least
scripts\build-workers.ps1 -Backend cuda     # NVIDIA
scripts\build-workers.ps1 -Backend vulkan   # AMD, Intel and others (needs the Vulkan SDK)
```

- **CUDA:** an installed CUDA 13 toolkit is used if `CUDA_PATH` is set. Without one, the script downloads just
  the parts it needs (about 0.5 GB, `scripts\setup-cuda.ps1`) and builds with Ninja, which comes with Visual
  Studio.
- **Vulkan:** install the [Vulkan SDK](https://vulkan.lunarg.com/) first.
- The development build targets one NVIDIA generation (`CMAKE_CUDA_ARCHITECTURES` in `.cargo\config.toml`,
  set to `86`, the RTX 30 series). The packaging script builds for several.

The app starts the best worker the computer can run and falls back to the next, ending on the CPU one.

## 5. Make a folder you can run anywhere

```powershell
scripts\build-release.ps1 -Backend cuda         # dist\cuda: CUDA and CPU workers
scripts\build-release.ps1 -Backend cpu          # dist\cpu
scripts\build-release.ps1 -Backend all -Zip     # CUDA, Vulkan and CPU, zipped
```

`-SkipBuild` assembles the folder again from what is already built. Copy the whole folder: the program needs
the files next to it (`workers\`, `models.json`, `prompts\`).

### An optimised build

The release settings in `Cargo.toml` favour build time. For a build you are going to keep, set these first;
it takes noticeably longer to compile.

```powershell
$env:CARGO_PROFILE_RELEASE_LTO = 'fat'
$env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = '1'
$env:CARGO_PROFILE_RELEASE_STRIP = 'symbols'
scripts\build-release.ps1 -Backend cuda
```

## Models

No model is in the package. The app downloads what it needs the first time, to
`%LOCALAPPDATA%\ViPr\models`, and every copy of the app on the computer shares them. Set `MT_MODELS_DIR` to
keep them somewhere else. `models.json` lists what can be downloaded.

## Checks before a commit

```powershell
make check     # format, the strict Clippy set, Python and TOML lint, all tests
make fix       # apply what can be fixed automatically
```

Without `make`:

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The Clippy rules are set in `Cargo.toml` (`[workspace.lints.clippy]`) and `clippy.toml`. CI runs the same
checks on every push to `main` (`.github\workflows\ci.yml`).

## When something fails

| Message | What to do |
|---|---|
| `the FFmpeg libraries were not found` | set `VCPKG_ROOT` and run `scripts\setup-ffmpeg.ps1` |
| empty structs or type errors from `whisper-rs` | run `scripts\setup-build-tools.ps1`; the build needs libclang 18 |
| `Ninja was not found` | `winget install Ninja-build.Ninja` |
| a CUDA worker ends with `0xC0000135` | the CUDA libraries are missing next to it; run `build-workers.ps1 -Backend cuda` again |
