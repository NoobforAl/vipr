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

# Imports the environment Visual Studio's C++ tools set up (what a "Developer PowerShell" does), unless it is there.
function Enter-MsvcEnvironment {
    if (Get-Command cl.exe -ErrorAction SilentlyContinue) { return }
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    $vs = $null
    if (Test-Path $vswhere) {
        $vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    }
    if (-not $vs) { throw 'Visual Studio with the C++ tools was not found (needed to compile the workers).' }
    $bat = Join-Path $vs 'VC\Auxiliary\Build\vcvars64.bat'
    cmd /c "`"$bat`" >nul && set" | ForEach-Object {
        if ($_ -match '^([^=]+)=(.*)$') { Set-Item "env:$($Matches[1])" $Matches[2] }
    }
    # Visual Studio brings its own Ninja
    if (-not (Get-Command ninja -ErrorAction SilentlyContinue)) {
        $ninja = Join-Path $vs 'Common7\IDE\CommonExtensions\Microsoft\CMake\Ninja'
        if (Test-Path $ninja) { $env:PATH = "$ninja;$env:PATH" }
    }
}

if ($Backend -eq 'cuda' -and -not $env:CUDA_PATH) {
    # No CUDA toolkit installed: build with the parts setup-cuda.ps1 downloads (tools\cuda13). The Visual Studio
    # generator needs NVIDIA's installer to have set Visual Studio up for CUDA, so Ninja builds this one instead.
    if (-not (Test-Path 'tools\cuda13\bin\nvcc.exe')) { & "$PSScriptRoot\setup-cuda.ps1" }
    $env:CUDA_PATH = Join-Path $root 'tools\cuda13'
    $env:PATH = "$env:CUDA_PATH\bin;$env:PATH"
    Enter-MsvcEnvironment
    if (-not (Get-Command ninja -ErrorAction SilentlyContinue)) { throw 'Ninja was not found. Install it with: winget install Ninja-build.Ninja' }
    $env:CMAKE_GENERATOR = 'Ninja'
    "Building with the CUDA parts in $env:CUDA_PATH (Ninja)"
}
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
