# Downloads libmpv for Windows into libs\, and makes the import library for it.
# This is the LGPL build, so it may be distributed with the app.
$ErrorActionPreference = 'Stop'
$libs = Join-Path $PSScriptRoot '..\libs' | Resolve-Path

# The project deletes its releases after a month, so there is no fixed version.
$headers = @{}
if ($env:GH_TOKEN) { $headers.Authorization = "Bearer $env:GH_TOKEN" }
$release = Invoke-RestMethod -Headers $headers `
    'https://api.github.com/repos/zhongfly/mpv-winbuild/releases/latest'
$asset = $release.assets | Where-Object name -Match '^mpv-dev-lgpl-x86_64-\d+-git-.*\.7z$'
if (@($asset).Count -ne 1) { throw "no libmpv in release $($release.tag_name)" }

$archive = Join-Path $libs 'libmpv.7z'
Invoke-WebRequest -UseBasicParsing $asset.browser_download_url -OutFile $archive
$hash = 'sha256:' + (Get-FileHash $archive -Algorithm SHA256).Hash
if ($asset.digest -and $hash -ne $asset.digest) { throw 'the download is damaged' }
# Comes with Windows, and can read 7z.
& "$env:SystemRoot\System32\tar.exe" -xf $archive -C $libs libmpv-2.dll
if ($LASTEXITCODE) { throw 'could not unpack libmpv' }
Remove-Item $archive
Set-Content (Join-Path $libs 'mpv-version.txt') $asset.name

$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$lib = & $vswhere -latest -products * -find 'VC\Tools\MSVC\**\bin\Hostx64\x64\lib.exe' |
    Select-Object -Last 1
if (-not $lib) { throw 'the Visual Studio C++ tools are missing' }
& $lib /nologo "/def:$libs\mpv.def" /name:libmpv-2.dll "/out:$libs\mpv.lib" /machine:x64
if ($LASTEXITCODE) { throw 'could not make mpv.lib' }
"libs\ now has $($asset.name)"
