# Build asr-worker and llm-worker for one GPU backend and put them where the app looks for them:
#
#   target\release\workers\<backend>\asr-worker.exe, llm-worker.exe   (+ the CUDA libraries for cuda)
#
#   scripts\build-workers.ps1 -Backend cuda      # NVIDIA (CUDA 13 toolkit + MSVC needed)
#   scripts\build-workers.ps1 -Backend vulkan    # AMD / Intel / any Vulkan GPU (Vulkan SDK + MSVC needed)
#   scripts\build-workers.ps1 -Backend cpu       # runs on any computer (MSVC + CMake needed)
#
# whisper.cpp and llama.cpp pick their GPU backend when they are compiled, so each backend is a separate build.
# The app starts the best one for the computer and, when it cannot run (a library is missing, the driver is too old,
# the card is out of memory), falls back to the next, the CPU build last. Build the CPU one at least: it is the
# one that always runs.
#
# If Windows refuses to run scripts:  powershell -ExecutionPolicy Bypass -File scripts\build-workers.ps1 -Backend cpu
param(
    [ValidateSet('cuda', 'vulkan', 'cpu')][string]$Backend = 'cuda',
    # Several GPU generations in one CUDA build, for a release (the dev default in .cargo/config.toml is only sm_86).
    [string]$CudaArchitectures = ''
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

if (-not (Test-Path 'tools\libclang18\clang\native\libclang.dll')) { & "$PSScriptRoot\setup-build-tools.ps1" }
if ($Backend -eq 'cuda' -and $CudaArchitectures) { $env:CMAKE_CUDA_ARCHITECTURES = $CudaArchitectures }
$features = if ($Backend -eq 'cpu') { @() } else { @('--features', $Backend) }
cargo build --release -p asr-worker -p llm-worker @features
if ($LASTEXITCODE -ne 0) { throw "build failed (asr-worker / llm-worker, $Backend)" }

# cargo writes every backend to the same file name, so the result is copied away before the next build
$dest = Join-Path $root "target\release\workers\$Backend"
New-Item -ItemType Directory -Force $dest | Out-Null
foreach ($name in 'asr-worker', 'llm-worker') {
    Copy-Item (Join-Path $root "target\release\$name.exe") $dest -Force
    "  + workers\$Backend\$name.exe"
}

if ($Backend -eq 'cuda') {
    # The CUDA workers load NVIDIA's cuBLAS when they start. A computer without the CUDA Toolkit does not have it,
    # and a worker then ends at once with 0xC0000135, so the libraries sit next to the workers (NVIDIA lets you
    # redistribute them). CUDA 13 keeps them in bin\x64, older toolkits in bin.
    $copied = @()
    $bins = @()
    if ($env:CUDA_PATH) { $bins = @((Join-Path $env:CUDA_PATH 'bin\x64'), (Join-Path $env:CUDA_PATH 'bin')) }
    foreach ($bin in $bins | Where-Object { Test-Path $_ }) {
        foreach ($pattern in 'cublas64_*.dll', 'cublasLt64_*.dll', 'cudart64_*.dll') {
            foreach ($dll in Get-ChildItem $bin -Filter $pattern) {
                if ($copied -notcontains $dll.Name) {
                    Copy-Item $dll.FullName $dest -Force
                    $copied += $dll.Name
                    "  + workers\$Backend\$($dll.Name)"
                }
            }
        }
    }
    if ($copied.Count -eq 0) {
        Write-Warning 'CUDA libraries (cublas64_*.dll) not found. Set CUDA_PATH to the CUDA 13 toolkit and run again, or the CUDA workers will not start on a computer without the toolkit (the app then falls back to the next build).'
    }
}
"Staged $dest"
