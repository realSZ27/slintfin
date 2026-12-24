# Downloads libmpv for Windows into libs\, and makes the import library for it.
# This is the LGPL build, so it may be distributed with the app.
$ErrorActionPreference = 'Stop'
$libs = Join-Path $PSScriptRoot '..\libs' | Resolve-Path

# Always the same version, because an update can break things. To update:
# 1. Pick a release on https://github.com/zhongfly/mpv-winbuild/releases, and change
#    these three. The hash is next to the file there.
# 2. Run this script, and check that videos play, with both renderers.
# 3. Upload the file to a release of this project, with the tag from $mirror.
#    The original is deleted after about a month.
$tag = '2026-12-23-af4a2cd749'
$file = 'mpv-dev-lgpl-x86_64-20261223-git-af4a2cd749.7z'
$sha256 = '832335f33d41f659cd246e0497b931c7ce3c315dd6cb76718ba999bedf9c7774'
$mirror = "https://github.com/realSZ27/slintfin/releases/download/libmpv-$tag/$file"
$original = "https://github.com/zhongfly/mpv-winbuild/releases/download/$tag/$file"

$archive = Join-Path $libs 'libmpv.7z'
$ProgressPreference = 'SilentlyContinue' # makes downloads much faster
try {
    Invoke-WebRequest -UseBasicParsing $mirror -OutFile $archive
} catch {
    Write-Warning "not in our own releases yet, trying the original: $mirror"
    Invoke-WebRequest -UseBasicParsing $original -OutFile $archive
}
if ((Get-FileHash $archive -Algorithm SHA256).Hash -ne $sha256) {
    Remove-Item $archive
    throw 'the download is not the expected file'
}
# Comes with Windows, and can read 7z.
& "$env:SystemRoot\System32\tar.exe" -xf $archive -C $libs libmpv-2.dll
if ($LASTEXITCODE) { throw 'could not unpack libmpv' }
Remove-Item $archive
Set-Content (Join-Path $libs 'mpv-version.txt') $file

$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$lib = & $vswhere -latest -products * -find 'VC\Tools\MSVC\**\bin\Hostx64\x64\lib.exe' |
    Select-Object -Last 1
if (-not $lib) { throw 'the Visual Studio C++ tools are missing' }
& $lib /nologo "/def:$libs\mpv.def" /name:libmpv-2.dll "/out:$libs\mpv.lib" /machine:x64
if ($LASTEXITCODE) { throw 'could not make mpv.lib' }
"libs\ now has $file"
