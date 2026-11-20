# Build everything and assemble a ready-to-run folder: dist/<backend>/
#
#   scripts\build-release.ps1 -Backend cuda      # NVIDIA (CUDA 13 toolkit + MSVC needed): CUDA + CPU workers
#   scripts\build-release.ps1 -Backend vulkan    # AMD / Intel / any Vulkan GPU: Vulkan + CPU workers
#   scripts\build-release.ps1 -Backend cpu       # no GPU: the CPU workers
#   scripts\build-release.ps1 -Backend all       # one folder that suits every computer: CUDA, Vulkan and CPU workers
#   scripts\build-release.ps1 -Backend cuda -SkipBuild   # only (re)assemble from existing builds
#
# If Windows refuses to run scripts:  powershell -ExecutionPolicy Bypass -File scripts\build-release.ps1 -Backend cuda
#
# The speech and AI workers are built once per backend and sit in workers\<backend>\ (see build-workers.ps1). The app
# starts the best one for the computer and falls back to the next when one cannot run, ending on the CPU build, which
# is why the CPU workers are in every folder. The app finds all of this next to itself, so the folder can be moved or
# zipped as it is.
# Models are NOT included (they are downloaded on first start); models.json, prompts/ and
# glossary.txt are.
param(
    [ValidateSet('cuda', 'vulkan', 'cpu', 'all')][string]$Backend = 'cuda',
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

# the worker builds this folder carries, best first, the CPU one always last
$builds = switch ($Backend) {
    'cuda' { @('cuda', 'cpu') }
    'vulkan' { @('vulkan', 'cpu') }
    'cpu' { @('cpu') }
    'all' { @('cuda', 'vulkan', 'cpu') }
}

if (-not $SkipBuild) {
    if (-not (Test-Path 'tools\libclang18\clang\native\libclang.dll')) { & "$PSScriptRoot\setup-build-tools.ps1" }
    # Plain engines: no native-code GPU libraries.
    cargo build --release -p vipr -p engine-cli -p gpu-detect -p diar-worker
    if ($LASTEXITCODE -ne 0) { throw 'build failed (app / cli / diar-worker)' }
    foreach ($b in $builds) {
        & "$PSScriptRoot\build-workers.ps1" -Backend $b -CudaArchitectures '75;80;86;89'
    }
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
foreach ($name in 'vipr', 'engine-cli', 'detect', 'diar-worker') {
    $src = Find-Exe $name
    if ($src) { Copy-Item $src $dest; "  + $name.exe" } else { $missing += $name }
}
foreach ($b in $builds) {
    $src = Join-Path $root "target\release\workers\$b"
    if (Test-Path $src) {
        New-Item -ItemType Directory -Force (Join-Path $dest 'workers') | Out-Null
        Copy-Item $src (Join-Path $dest 'workers') -Recurse
        "  + workers\$b"
    } else { $missing += "workers\$b (run scripts\build-workers.ps1 -Backend $b)" }
}
if ($FfmpegPath) {
    if (-not (Test-Path $FfmpegPath)) { throw "ffmpeg not found: $FfmpegPath" }
    Copy-Item $FfmpegPath (Join-Path $dest (Split-Path $FfmpegPath -Leaf)); '  + ffmpeg (extra formats)'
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
