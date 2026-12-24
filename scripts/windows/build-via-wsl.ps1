[CmdletBinding()]
param(
    [ValidateSet('all', 'windows', 'linux', 'win-x64', 'win-x86', 'linux-x64', 'linux-arm64', 'x64', 'x86')]
    [string]$Target = 'windows',
    [switch]$Clean,
    [switch]$Test,
    [switch]$TestOnly,
    [switch]$NoWslBridge,
    [switch]$AllowDirty,
    [int]$Jobs = 0,
    [string]$Distro = 'Debian',
    [switch]$Deploy
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$repoWin = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$repoLinux = '/mnt/' + $repoWin.Substring(0, 1).ToLower() + $repoWin.Substring(2).Replace('\', '/')

$mappedTarget = switch ($Target) {
    'x64' { 'win-x64' }
    'x86' { 'win-x86' }
    default { $Target }
}

$flags = @("--target $mappedTarget")
if ($Jobs -gt 0) { $flags += "--jobs $Jobs" }
if ($Clean) { $flags += '--clean' }
if ($TestOnly) { $flags += '--test-only' } elseif ($Test) { $flags += '--test' }
if ($NoWslBridge) { $flags += '--no-wsl-bridge' }
if ($AllowDirty) { $flags += '--allow-dirty' }
$flagStr = $flags -join ' '
$bashCmd = "set -euo pipefail; cd '$repoLinux'; bash scripts/build.sh $flagStr"

Write-Output "=== DropbearPlus Windows->WSL Delegated Cross-Build (for native Windows build, use scripts/windows/build.ps1) ==="
Write-Output "  Repo  : $repoWin ($repoLinux)"
Write-Output "  Flags : $flagStr"

$dbpBridge = 'C:\Program Files\DropbearPlus\wsl-bridge.exe'
$dbwBridge = 'C:\Program Files\DropbearWin\wsl-bridge.exe'
$stdBridge = 'C:\Program Files\wsl-bridge\wsl-bridge.exe'
if (Test-Path -LiteralPath $dbpBridge) {
    & $dbpBridge exec -- bash -lc $bashCmd
} elseif (Test-Path -LiteralPath $dbwBridge) {
    & $dbwBridge exec -- bash -lc $bashCmd
} elseif (Test-Path -LiteralPath $stdBridge) {
    & $stdBridge bash -lc $bashCmd
} else {
    & C:\Windows\System32\wsl.exe -d $Distro --exec /usr/bin/bash -lc $bashCmd
}
if ($LASTEXITCODE -ne 0) {
    throw "WSL build/test failed with exit code $LASTEXITCODE"
}
if ($TestOnly) { return }

$manifestPath = Join-Path $repoWin 'build\build-manifest.json'
if (Test-Path -LiteralPath $manifestPath) {
    Write-Output "=== Release Manifest ($manifestPath) ==="
    Get-Content -LiteralPath $manifestPath
}

if ($Deploy) {
    $manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
    $artifact = @($manifest.artifacts | Where-Object { $_.os -eq 'windows' -and $_.architecture -eq 'x64' })
    if ($artifact.Count -ne 1) { throw 'Deploy requires a Windows x64 build.' }
    $srcExe = Join-Path (Join-Path $repoWin 'dist') $artifact[0].file
    if ((Get-FileHash -LiteralPath $srcExe -Algorithm SHA256).Hash -ne $artifact[0].sha256) {
        throw 'Release executable does not match its manifest.'
    }
    $dstDir = 'C:\Program Files\DropbearPlus'
    $dstExe = Join-Path $dstDir 'dropbear-plus-windows-x64.exe'
    if (-not (Test-Path -LiteralPath $srcExe)) {
        throw "Built Windows x64 release EXE not found: $srcExe"
    }
    if (Test-Path -LiteralPath $dstExe) {
        $prevEap = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        $null = & $dstExe --hot-status 2>$null
        $hasSupervisor = ($LASTEXITCODE -eq 0)
        $ErrorActionPreference = $prevEap
        if ($hasSupervisor) {
            Write-Output '=== Zero-Downtime Rolling Hot-Upgrade via --hot-upgrade ==='
            & $dstExe --hot-upgrade $srcExe
            if ($LASTEXITCODE -ne 0) {
                throw "hot-upgrade failed with exit code $LASTEXITCODE"
            }
            Write-Output 'DEPLOY_HOT_OK'
            return
        }
    }
    & $srcExe --install-autostart
    if ($LASTEXITCODE -ne 0) {
        throw "--install-autostart failed with exit code $LASTEXITCODE"
    }
    Write-Output 'DEPLOY_OK'
}
