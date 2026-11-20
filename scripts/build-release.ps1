# Build everything for one GPU backend and assemble a ready-to-run folder: dist/<backend>/
#
#   scripts\build-release.ps1 -Backend cuda      # NVIDIA (CUDA 13 toolkit + MSVC needed)
#   scripts\build-release.ps1 -Backend vulkan    # AMD / Intel / any Vulkan GPU
#   scripts\build-release.ps1 -Backend cpu       # no GPU
#   scripts\build-release.ps1 -Backend cuda -SkipBuild   # only (re)assemble from existing builds
#
# If Windows refuses to run scripts:  powershell -ExecutionPolicy Bypass -File scripts\build-release.ps1 -Backend cuda
#
# The app finds its workers next to itself, so the folder can be moved or zipped as it is.
# Models are NOT included (they are downloaded on first start); models.json, prompts/ and
# glossary.txt are.
param(
    [ValidateSet('cuda', 'vulkan', 'cpu')][string]$Backend = 'cuda',
    [string]$Out = 'dist',
    [switch]$SkipBuild,
    [switch]$Zip,
    # Optional: an ffmpeg.exe to ship next to vipr.exe so AVI, WMV, FLV, MPEG-TS, AMR, AC3 ... also work.
    # Use an LGPL build (no GPL parts) if you distribute it, and ship its licence text with it.
    [string]$FfmpegPath = ''
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

if (-not $SkipBuild) {
    if (-not (Test-Path 'tools\libclang18\clang\native\libclang.dll')) { & "$PSScriptRoot\setup-build-tools.ps1" }
    # Several GPU generations in one build (the dev default in .cargo/config.toml is only sm_86).
    if ($Backend -eq 'cuda') { $env:CMAKE_CUDA_ARCHITECTURES = '75;80;86;89' }
    # Plain engines: no native-code GPU libraries.
    cargo build --release -p vipr -p engine-cli -p gpu-detect -p diar-worker
    if ($LASTEXITCODE -ne 0) { throw 'build failed (app / cli / diar-worker)' }
    # whisper.cpp and llama.cpp each bring their own ggml, so they are separate executables.
    $features = if ($Backend -eq 'cpu') { @() } else { @('--features', $Backend) }
    cargo build --release -p asr-worker -p llm-worker @features
    if ($LASTEXITCODE -ne 0) { throw 'build failed (asr-worker / llm-worker)' }
}

function Find-Exe([string]$name) {
    $p = Join-Path $root "target\release\$name.exe"
    if (Test-Path $p) { return $p }
    return $null
}

$dest = Join-Path $root "$Out\$Backend"
if (Test-Path $dest) { Remove-Item $dest -Recurse -Force }
New-Item -ItemType Directory -Force $dest | Out-Null

$missing = @()
foreach ($name in 'vipr', 'engine-cli', 'detect', 'asr-worker', 'diar-worker', 'llm-worker') {
    $src = Find-Exe $name
    if ($src) { Copy-Item $src $dest; "  + $name.exe" } else { $missing += $name }
}
if ($FfmpegPath) {
    if (-not (Test-Path $FfmpegPath)) { throw "ffmpeg not found: $FfmpegPath" }
    Copy-Item $FfmpegPath (Join-Path $dest (Split-Path $FfmpegPath -Leaf)); '  + ffmpeg (extra formats)'
}
if ($Backend -eq 'cuda') {
    # The CUDA workers load NVIDIA's cuBLAS when they start. A computer without the CUDA Toolkit does not have it,
    # and the workers then end at once with 0xC0000135, so the libraries ship next to them (NVIDIA lets you
    # redistribute them). CUDA 13 keeps them in bin\x64, older toolkits in bin.
    $copied = @()
    $bins = @()
    if ($env:CUDA_PATH) { $bins = @((Join-Path $env:CUDA_PATH 'bin\x64'), (Join-Path $env:CUDA_PATH 'bin')) }
    foreach ($bin in $bins | Where-Object { Test-Path $_ }) {
        foreach ($pattern in 'cublas64_*.dll', 'cublasLt64_*.dll', 'cudart64_*.dll') {
            foreach ($dll in Get-ChildItem $bin -Filter $pattern) {
                if ($copied -notcontains $dll.Name) {
                    Copy-Item $dll.FullName $dest
                    $copied += $dll.Name
                    "  + $($dll.Name)"
                }
            }
        }
    }
    if ($copied.Count -eq 0) {
        Write-Warning 'CUDA libraries (cublas64_*.dll) not found. Set CUDA_PATH to the CUDA 13 toolkit and run again, or the workers will not start on a computer without the toolkit.'
    }
}
Copy-Item (Join-Path $root 'models.json') $dest
Copy-Item (Join-Path $root 'prompts') (Join-Path $dest 'prompts') -Recurse
if (Test-Path (Join-Path $root 'glossary.txt')) { Copy-Item (Join-Path $root 'glossary.txt') $dest }

if ($missing.Count -gt 0) { Write-Warning ("not found (build them first): " + ($missing -join ', ')) }
"Assembled $dest"

if ($Zip) {
    $zipPath = Join-Path $root "$Out\vipr-$Backend.zip"
    if (Test-Path $zipPath) { Remove-Item $zipPath }
    Compress-Archive -Path "$dest\*" -DestinationPath $zipPath
    "Zip: $zipPath"
}

