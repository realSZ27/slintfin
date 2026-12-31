param(
    [Parameter(Mandatory = $true)]
    [ValidateSet("Stage", "Apply")]
    [string]$Mode,
    [string]$Archive,
    [string]$Stage,
    [string]$InstallDir,
    [int]$ProcessId,
    [string]$Version,
    [string]$ErrorLog,
    [string]$SettingsPath
)

$ErrorActionPreference = "Stop"

function Remove-StagedUpdate {
    Remove-Item -LiteralPath $Stage -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $PSScriptRoot -Recurse -Force -ErrorAction SilentlyContinue
}

if ($Mode -eq "Stage") {
    Expand-Archive -LiteralPath $Archive -DestinationPath $Stage
    $package = Join-Path $Stage "Slintfin"
    if (!(Test-Path -LiteralPath (Join-Path $package "Slintfin.exe")) -or
        !(Test-Path -LiteralPath (Join-Path $package "libmpv-2.dll"))) {
        throw "The Windows release archive is missing Slintfin.exe or libmpv-2.dll."
    }
    exit 0
}

try {
    if (Get-Process -Id $ProcessId -ErrorAction SilentlyContinue) {
        Wait-Process -Id $ProcessId
    }

    if (Test-Path -LiteralPath $SettingsPath) {
        try {
            $updateMode = (Get-Content -LiteralPath $SettingsPath -Raw | ConvertFrom-Json).update_mode
        } catch {
            $updateMode = "auto"
        }
        if ($updateMode -and $updateMode -ne "auto") {
            Remove-StagedUpdate
            exit 0
        }
    }

    $package = Join-Path $Stage "Slintfin"
    Copy-Item -Path (Join-Path $package "*") -Destination $InstallDir -Recurse -Force
    Remove-Item -LiteralPath $ErrorLog -Force -ErrorAction SilentlyContinue
    Remove-StagedUpdate
} catch {
    "Update $Version failed: $($_.Exception.Message)" |
        Set-Content -LiteralPath $ErrorLog -Encoding UTF8
    Remove-StagedUpdate
    exit 1
}
