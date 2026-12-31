# ViPr developer commands. Run `make` to list them.
#
# Recipes are single plain commands, so they work the same from PowerShell, cmd and Git Bash.
# Needs: cargo, uv (for ruff and taplo), MSVC and vcpkg (the app links FFmpeg). `make workers` also needs CMake (run `make setup`
# once for libclang and FFmpeg), for BACKEND=cuda, CUDA: either an installed toolkit (CUDA_PATH set) or the parts that
# `make setup-cuda` downloads, which the build then uses by itself.

# GPU backend for the worker builds: cuda | vulkan | cpu (`make package` also takes all)
BACKEND ?= cuda

PY_DIRS := scripts validation
TOML_FILES := Cargo.toml .cargo/config.toml scripts/pyproject.toml $(wildcard crates/*/Cargo.toml)
RUFF := uvx ruff
TAPLO := uvx taplo

.DEFAULT_GOAL := help
.PHONY: help dev run build workers workers-all package setup setup-cuda fix lint test bench check outdated models gpu clean

define HELP_TEXT
ViPr commands

Run
  make dev       Run the app in debug mode, with backtraces on a crash
  make run       Run the app in release mode (slower build, faster app)

Code quality
  make fix       Apply lint fixes and format all Rust, Python and TOML files
  make lint      Report format and lint problems, changing nothing
  make test      Run all Rust tests
  make bench     Run the engine benchmarks (resampling, subtitle parsing)
  make check     lint + test, for use before a commit
  make outdated  Show which Rust and Python packages have a newer version, changing nothing

Build
  make build     Build the app and the CLI tools (debug)
  make workers   Build the release workers that transcribing needs, for one backend (BACKEND=$(BACKEND))
  make workers-all  Build them for CUDA, Vulkan and CPU: the app falls back from one to the next
  make package   Assemble dist/<backend>/ with that backend's workers and the CPU ones (BACKEND=$(BACKEND) or all)
  make setup     One-time setup: download libclang 18 and build the FFmpeg libraries with vcpkg (slow once)
  make setup-cuda  Download just the CUDA parts the CUDA workers need (about 0.5 GB), no installer; make workers does it by itself
  make clean     Delete target/ (the next worker build takes minutes)

Tools
  make models    List the models in the registry
  make gpu       Show the detected GPU

Choose a backend with BACKEND=cuda|vulkan|cpu, for example: make workers BACKEND=vulkan
The app runs the best build for the computer and, if it cannot run, falls back: CUDA, then Vulkan, then CPU.
Build the CPU one at least (make workers BACKEND=cpu): it is the one that always runs.
endef

# `cd .` does nothing; it stops make adding "Nothing to be done for 'help'".
help:
	$(info $(HELP_TEXT))
	@cd .

# --- Run -------------------------------------------------------------------------------------

# The app finds workers in target/release, so run `make workers` once to be able to transcribe.
dev: export RUST_BACKTRACE := 1
dev:
	cargo run -p vipr

run:
	cargo run --release -p vipr

# --- Code quality ----------------------------------------------------------------------------

# Clippy goes first because its edits may need reformatting. Python is formatted twice: the first
# pass settles lints ruff cannot fix by itself (`a; b` on one line), the second tidies ruff's edits.
# The last check fails on anything that still has to be fixed by hand.
fix:
	cargo clippy --fix --allow-dirty --allow-staged --workspace --all-targets
	cargo fmt --all
	$(TAPLO) fmt $(TOML_FILES)
	$(RUFF) format $(PY_DIRS)
	$(RUFF) check --fix-only $(PY_DIRS)
	$(RUFF) format $(PY_DIRS)
	$(RUFF) check $(PY_DIRS)

lint:
	cargo fmt --all -- --check
	cargo clippy --workspace --all-targets -- -D warnings
	$(RUFF) format --check $(PY_DIRS)
	$(RUFF) check $(PY_DIRS)
	$(TAPLO) fmt --check $(TOML_FILES)

test:
	cargo test --workspace

bench:
	cargo bench -p engine

check: lint test

# Dry runs: nothing is written. Rust lists what `cargo update` would change (new patch/minor versions) and, as
# "Unchanged ... (available: ...)", the packages whose newest version needs a Cargo.toml change (a major update).
# Python lists what `uv lock --upgrade` would change in the test bench (scripts/).
# To apply: `cargo update`, `uv lock --upgrade --project scripts`, and edit Cargo.toml for the majors.
outdated:
	@echo "== Rust packages =="
	cargo update --dry-run --verbose
	@echo "== Python packages (scripts/) =="
	uv lock --upgrade --dry-run --project scripts

# --- Build -----------------------------------------------------------------------------------

build:
	cargo build

# Each backend is staged in target/release/workers/<backend>/, where the app looks first.
workers:
	cargo build --release -p diar-worker
	powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-workers.ps1 -Backend $(BACKEND)

workers-all:
	cargo build --release -p diar-worker
	powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-workers.ps1 -Backend cuda
	powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-workers.ps1 -Backend vulkan
	powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-workers.ps1 -Backend cpu

package:
	powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-release.ps1 -Backend $(BACKEND)

setup:
	powershell -NoProfile -ExecutionPolicy Bypass -File scripts/setup-build-tools.ps1
	powershell -NoProfile -ExecutionPolicy Bypass -File scripts/setup-ffmpeg.ps1

setup-cuda:
	powershell -NoProfile -ExecutionPolicy Bypass -File scripts/setup-cuda.ps1

clean:
	cargo clean

# --- Tools -----------------------------------------------------------------------------------

models:
	cargo run -q -p engine-cli -- models list

gpu:
	cargo run -q -p gpu-detect --bin detect
