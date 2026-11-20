# One-time setup for the CUDA build: downloads only the parts of NVIDIA's CUDA toolkit that the CUDA workers need,
# instead of the 3+ GB installer, into tools\cuda13 (about 0.5 GB, not committed).
#
#   scripts\setup-cuda.ps1                    # CUDA 13.4.3
#   scripts\setup-cuda.ps1 -Version 13.5.0    # another release listed at
#                                             #   https://developer.download.nvidia.com/compute/cuda/redist/
#
# What comes down: the compiler (nvcc), the runtime (cudart) and cuBLAS with their headers and libraries, plus the
# small pieces nvcc and the Visual Studio build need. The same folder holds the DLLs the workers load at start
# (cublas64_13.dll ...), which build-workers.ps1 copies next to the CUDA workers. NVIDIA lets you redistribute those.
# Every archive is checked against the SHA-256 in NVIDIA's own manifest.
#
# Nothing is installed and nothing outside this folder changes. build-workers.ps1 uses tools\cuda13 by itself when
# CUDA_PATH is not set; a toolkit you installed yourself (CUDA_PATH set) is used instead.
#
# If Windows refuses to run scripts:  powershell -ExecutionPolicy Bypass -File scripts\setup-cuda.ps1
param(
    [string]$Version = '13.4.3',
    [string]$Dir = 'tools\cuda13'
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue' # the progress bar makes Invoke-WebRequest many times slower
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$base = 'https://developer.download.nvidia.com/compute/cuda/redist'
$components = 'cuda_nvcc', 'cuda_cudart', 'cuda_crt', 'cccl', 'libnvvm', 'libcublas', 'cuda_profiler_api', 'visual_studio_integration'

if (Test-Path "$Dir\bin\nvcc.exe") { "ok: $Dir already has nvcc ($(& "$Dir\bin\nvcc.exe" --version | Select-String 'release'))"; return }

$manifest = Invoke-RestMethod "$base/redistrib_$Version.json"
$work = Join-Path ([IO.Path]::GetTempPath()) "vipr-cuda-$Version"
if (Test-Path $work) { Remove-Item $work -Recurse -Force }
New-Item -ItemType Directory -Force $work, $Dir | Out-Null

foreach ($name in $components) {
    $pkg = $manifest.$name.'windows-x86_64'
    if (-not $pkg) { throw "$name has no Windows build in CUDA $Version" }
    $zip = Join-Path $work (Split-Path $pkg.relative_path -Leaf)
    '  {0}  {1:N0} MB' -f $name, ([double]$pkg.size / 1MB)
    Invoke-WebRequest "$base/$($pkg.relative_path)" -OutFile $zip
    $hash = (Get-FileHash $zip -Algorithm SHA256).Hash
    if ($hash -ne $pkg.sha256.ToUpper()) { throw "${name}: the download is damaged (SHA-256 does not match NVIDIA's manifest)" }
    # every archive holds one folder with bin\, include\, lib\ ...: they all merge into one toolkit folder
    $out = Join-Path $work $name
    Expand-Archive $zip -DestinationPath $out -Force
    Get-ChildItem $out -Directory | ForEach-Object { Copy-Item "$($_.FullName)\*" $Dir -Recurse -Force }
    Remove-Item $zip, $out -Recurse -Force
}
Remove-Item $work -Recurse -Force

if (-not (Test-Path "$Dir\bin\nvcc.exe")) { throw 'nvcc.exe not found after the download' }
"ok: CUDA $Version in $Dir"
