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
#
# FFmpeg is linked into the programs, so there is no ffmpeg to ship. LICENSE, THIRD-PARTY.txt and licenses/ go in
# instead, made from the libraries installed in vcpkg (VCPKG_ROOT, see setup-ffmpeg.ps1).
param(
    [ValidateSet('cuda', 'vulkan', 'cpu', 'all')][string]$Backend = 'cuda',
    [string]$Out = 'dist',
    [switch]$SkipBuild,
    [switch]$Zip
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

# the libraries linked into the programs, for the notice; checked before the long build
$triplet = 'x64-windows-static-md'
$vcpkg = @($env:VCPKG_ROOT, $env:VCPKG_INSTALLATION_ROOT) |
    Where-Object { $_ -and (Test-Path (Join-Path $_ "installed\$triplet")) } |
    Select-Object -First 1
if (-not $vcpkg) { throw 'the FFmpeg libraries were not found: set VCPKG_ROOT (see scripts\setup-ffmpeg.ps1)' }
$libraries = Get-ChildItem (Join-Path $vcpkg "installed\vcpkg\info\*_$triplet.list") | ForEach-Object {
    $name, $version = ($_.BaseName -replace "_$triplet$", '') -split '_', 2
    [pscustomobject]@{ Name = $name; Version = $version }
}
$ffmpeg = $libraries | Where-Object Name -EQ 'ffmpeg'
if (-not $ffmpeg) { throw "FFmpeg is not installed in $vcpkg (see scripts\setup-ffmpeg.ps1)" }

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
Copy-Item (Join-Path $root 'models.json') $dest
Copy-Item (Join-Path $root 'prompts') (Join-Path $dest 'prompts') -Recurse
if (Test-Path (Join-Path $root 'glossary.txt')) { Copy-Item (Join-Path $root 'glossary.txt') $dest }

# the licences, and where the source of everything linked in is to be found
Copy-Item (Join-Path $root 'LICENSE') $dest
New-Item -ItemType Directory -Force (Join-Path $dest 'licenses') | Out-Null
foreach ($library in $libraries) {
    $text = Join-Path $vcpkg "installed\$triplet\share\$($library.Name)\copyright"
    if (Test-Path $text) { Copy-Item $text (Join-Path $dest "licenses\$($library.Name).txt") }
    else { Write-Warning "no licence text for $($library.Name)" }
}
$commit = git -C $vcpkg rev-parse HEAD
if ($LASTEXITCODE -ne 0) { throw "cannot tell which vcpkg commit is in $vcpkg" }
# as a web address anyone can open, and without any user name or token the remote may hold
$source = git -C $root remote get-url origin 2>$null
$source = $source -replace '^git@([^:]+):', 'https://$1/' -replace '^ssh://', 'https://' -replace '(?<=://)[^/@]+@' -replace '\.git$'
if (-not $source) { $source = 'available from whoever gave you this program' }
$others = $libraries | Where-Object Name -NotIn 'ffmpeg', 'x264', 'x265' |
    ForEach-Object { "  $($_.Name) $($_.Version)" }
$versions = @{}
foreach ($library in $libraries) { $versions[$library.Name] = $library.Version }
@(
    'ViPr is free software under the GNU General Public License, version 3 or later (the file LICENSE).'
    ''
    'vipr.exe and engine-cli.exe have these libraries linked into them:'
    ''
    "  FFmpeg $($ffmpeg.Version), built with its GPL parts, so under the GNU GPL (version 2 or later)"
    "  x264 $($versions['x264']) (GNU GPL, version 2 or later)"
    "  x265 $($versions['x265']) (GNU GPL, version 2 or later)"
    $others
    ''
    'The licence and copyright notice of each library is in the licenses folder.'
    ''
    'Source code'
    ''
    'The libraries were built from the ports of vcpkg, https://github.com/microsoft/vcpkg, at commit'
    "$commit."
    'The folder ports\<name> there names the exact source archive each library was built from, with its'
    'checksum, and holds the patches applied to it. scripts\setup-ffmpeg.ps1 in the source of ViPr builds'
    'them the same way.'
    ''
    "The source of ViPr itself: $source"
) | Set-Content (Join-Path $dest 'THIRD-PARTY.txt') -Encoding utf8
'  + LICENSE, THIRD-PARTY.txt, licenses\'

if ($missing.Count -gt 0) { Write-Warning ("not found (build them first): " + ($missing -join ', ')) }
"Assembled $dest"

if ($Zip) {
    $zipPath = Join-Path $root "$Out\vipr-$Backend.zip"
    if (Test-Path $zipPath) { Remove-Item $zipPath }
    Compress-Archive -Path "$dest\*" -DestinationPath $zipPath
    "Zip: $zipPath"
}
