# Build the FFmpeg libraries that ViPr links into its own .exe files (static, GPL, with x264 and
# x265), using vcpkg. The first run compiles everything and takes a long time; later runs are quick.
#
#   scripts\setup-ffmpeg.ps1
#
# Needs vcpkg (VCPKG_ROOT set, or one that ships with Visual Studio) and MSVC.
# If Windows refuses to run scripts:  powershell -ExecutionPolicy Bypass -File scripts\setup-ffmpeg.ps1
param(
    # the vcpkg triplet the Rust `vcpkg` crate picks for a static build with the usual MSVC runtime
    [string]$Triplet = 'x64-windows-static-md'
)
$ErrorActionPreference = 'Stop'

$root = @($env:VCPKG_ROOT, $env:VCPKG_INSTALLATION_ROOT) |
    Where-Object { $_ -and (Test-Path (Join-Path $_ 'vcpkg.exe')) } |
    Select-Object -First 1
if (-not $root) {
    throw 'vcpkg not found. Clone https://github.com/microsoft/vcpkg, run bootstrap-vcpkg.bat and set VCPKG_ROOT to that folder.'
}

# core = no default features: only what ViPr uses is built
$features = @(
    'core', 'avcodec', 'avformat', 'avfilter', 'swresample', 'swscale',
    'gpl', 'x264', 'x265', 'svt-av1', 'vpx', 'dav1d', 'mp3lame', 'opus',
    'ass', 'nvcodec', 'zlib', 'bzip2', 'lzma'
) -join ','

& (Join-Path $root 'vcpkg.exe') install "ffmpeg[$features]:$Triplet" --recurse
if ($LASTEXITCODE -ne 0) { throw 'vcpkg could not build FFmpeg (see the log above)' }
"FFmpeg is ready in $root\installed\$Triplet"
