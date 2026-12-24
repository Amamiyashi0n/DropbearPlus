[CmdletBinding()]
param(
    [ValidateSet('host', 'win-x64', 'win-x86', 'windows', 'x64', 'x86')]
    [string]$Target = 'host',
    [ValidateSet('auto', 'msvc', 'gnu')]
    [string]$Toolchain = 'auto',
    [int]$Jobs = 0,
    [switch]$Clean,
    [switch]$Test,
    [switch]$TestOnly,
    [switch]$CheckEnv,
    [switch]$BuildWslBridge,
    [string]$WslBridgePath = '',
    [switch]$NoWslBridge,
    [switch]$AllowDirty,
    [switch]$Deploy
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$distDir = Join-Path $repoRoot 'dist'
$buildDir = Join-Path $repoRoot 'build'
$wslBridgeDir = Join-Path (Join-Path (Join-Path $repoRoot 'vendor') 'windows') 'wsl-bridge'
$onWindows = ($env:OS -eq 'Windows_NT')

function Find-CmdPath {
    param([string[]]$Names)
    foreach ($n in $Names) {
        $cmd = Get-Command $n -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($cmd) { return $cmd.Source }
    }
    return $null
}

function Get-InstalledRustTargets {
    param([string]$RustupExe, [string]$RustcExe)
    if ($RustupExe) {
        $out = & $RustupExe target list --installed 2>$null
        if ($LASTEXITCODE -eq 0 -and $out) {
            return @($out | ForEach-Object { $_.Trim() } | Where-Object { $_ })
        }
    }
    if ($RustcExe) {
        $sysroot = (& $RustcExe --print sysroot 2>$null)
        if ($LASTEXITCODE -eq 0 -and $sysroot) {
            $rustlib = Join-Path (Join-Path $sysroot.Trim() 'lib') 'rustlib'
            if (Test-Path -LiteralPath $rustlib) {
                return @(Get-ChildItem -LiteralPath $rustlib -Directory | Where-Object { $_.Name -ne 'etc' } | ForEach-Object { $_.Name })
            }
        }
    }
    return @()
}

function Test-MsvcAvailable {
    if (-not $onWindows) { return $false }
    if (Find-CmdPath @('cl.exe')) { return $true }
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (Test-Path -LiteralPath $vswhere) {
        $vc = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null
        if ($LASTEXITCODE -eq 0 -and $vc) { return $true }
    }
    return $false
}

function Test-GnuTools {
    param([string]$Arch)
    if ($Arch -eq 'x64') {
        $gcc = Find-CmdPath @('x86_64-w64-mingw32-gcc.exe', 'x86_64-w64-mingw32-gcc', 'gcc.exe', 'gcc')
        $ar = Find-CmdPath @('x86_64-w64-mingw32-ar.exe', 'x86_64-w64-mingw32-ar', 'ar.exe', 'ar')
        return @{ Ok = ([bool]$gcc -and [bool]$ar); Gcc = $gcc; Ar = $ar }
    } else {
        $gcc = Find-CmdPath @('i686-w64-mingw32-gcc.exe', 'i686-w64-mingw32-gcc', 'gcc.exe', 'gcc')
        $ar = Find-CmdPath @('i686-w64-mingw32-ar.exe', 'i686-w64-mingw32-ar', 'ar.exe', 'ar')
        return @{ Ok = ([bool]$gcc -and [bool]$ar); Gcc = $gcc; Ar = $ar }
    }
}

function Get-NativeArch {
    $raw = $env:PROCESSOR_ARCHITECTURE
    if ($env:PROCESSOR_ARCHITEW6432) { $raw = $env:PROCESSOR_ARCHITEW6432 }
    if ($raw -eq 'x86') { return 'win-x86' }
    return 'win-x64'
}

function Resolve-TargetList {
    param([string]$Spec)
    switch ($Spec) {
        'host'    { return @(Get-NativeArch) }
        'x64'     { return @('win-x64') }
        'x86'     { return @('win-x86') }
        'win-x64' { return @('win-x64') }
        'win-x86' { return @('win-x86') }
        'windows' { return @('win-x64', 'win-x86') }
    }
}

function Get-Triple {
    param([string]$TargetName, [string]$Tc)
    if ($TargetName -eq 'win-x64') {
        if ($Tc -eq 'msvc') { return 'x86_64-pc-windows-msvc' }
        return 'x86_64-pc-windows-gnu'
    }
    if ($Tc -eq 'msvc') { return 'i686-pc-windows-msvc' }
    return 'i686-pc-windows-gnu'
}

function Invoke-GitCleanCheck {
    param([string]$ExpectedRev)
    Push-Location $repoRoot
    try {
        $head = (& git rev-parse --verify HEAD 2>$null)
        if ($LASTEXITCODE -ne 0 -or -not $head) {
            throw 'Commit the project before building (git rev-parse HEAD failed).'
        }
        $head = $head.Trim()
        $changes = & git status --porcelain --untracked-files=all 2>$null
        if ($LASTEXITCODE -ne 0) { throw 'git status failed.' }
        if ($changes -or ($ExpectedRev -and $head -ne $ExpectedRev)) {
            $preview = @($changes | Select-Object -First 12) -join "`n"
            throw "Release blocked: commit all changes first (or pass -AllowDirty for local dev builds).`n$preview"
        }
        return $head
    } finally {
        Pop-Location
    }
}

function Find-Bytes {
    param([byte[]]$Haystack, [byte[]]$Needle)
    if ($Needle.Length -eq 0 -or $Haystack.Length -lt $Needle.Length) { return $false }
    $first = $Needle[0]
    $maxIdx = $Haystack.Length - $Needle.Length
    $pos = 0
    while ($pos -le $maxIdx) {
        $idx = [Array]::IndexOf($Haystack, $first, $pos, ($maxIdx - $pos + 1))
        if ($idx -lt 0) { return $false }
        $match = $true
        for ($j = 1; $j -lt $Needle.Length; $j++) {
            if ($Haystack[$idx + $j] -ne $Needle[$j]) {
                $match = $false
                break
            }
        }
        if ($match) { return $true }
        $pos = $idx + 1
    }
    return $false
}

function Prune-CrateHashes {
    param([string]$PkgBuildDir)
    if (Test-Path -LiteralPath $PkgBuildDir) {
        $dirs = Get-ChildItem -LiteralPath $PkgBuildDir -Directory | Sort-Object LastWriteTimeUtc -Descending
        if ($dirs.Count -gt 2) {
            $dirs | Select-Object -Skip 2 | Remove-Item -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}

# Locate Rust tools
$rustcExe = Find-CmdPath @('rustc.exe', 'rustc')
$cargoExe = Find-CmdPath @('cargo.exe', 'cargo')
$rustupExe = Find-CmdPath @('rustup.exe', 'rustup')
if (-not $rustupExe -and (Test-Path -LiteralPath '/opt/rust/cargo/bin/rustup')) {
    $rustupExe = '/opt/rust/cargo/bin/rustup'
}
$installedTargets = Get-InstalledRustTargets -RustupExe $rustupExe -RustcExe $rustcExe
$msvcReady = Test-MsvcAvailable
$gnuX64 = Test-GnuTools -Arch 'x64'
$gnuX86 = Test-GnuTools -Arch 'x86'
$clangExe = Find-CmdPath @('clang.exe', 'clang')
$hasLibclang = ([bool]$clangExe -or [bool]$env:LIBCLANG_PATH)

$selectedTc = $Toolchain
if ($selectedTc -eq 'auto') {
    if ($msvcReady) {
        $selectedTc = 'msvc'
    } elseif ($gnuX64.Ok -or $gnuX86.Ok) {
        $selectedTc = 'gnu'
    } else {
        $selectedTc = 'msvc'
    }
}

$targets = Resolve-TargetList -Spec $Target
if ($Jobs -le 0) {
    $Jobs = [Math]::Max(1, [Environment]::ProcessorCount)
}

function Check-WinTargetReady {
    param([string]$TargetName, [string]$Tc)
    $triple = Get-Triple -TargetName $TargetName -Tc $Tc
    $missing = @()
    if ($installedTargets -notcontains $triple) {
        $missing += "rust-std:$triple"
    }
    if ($Tc -eq 'msvc') {
        if (-not $msvcReady) { $missing += 'vs-cpp-build-tools(msvc)' }
    } else {
        $arch = if ($TargetName -eq 'win-x64') { 'x64' } else { 'x86' }
        $gt = if ($arch -eq 'x64') { $gnuX64 } else { $gnuX86 }
        if (-not $gt.Ok) { $missing += "mingw-w64($arch)" }
    }
    if ($TargetName -eq 'win-x86' -and -not $hasLibclang) {
        $missing += 'libclang/clang (for rquickjs/bindgen)'
    }
    if ($missing.Count -eq 0) {
        return @{ Ok = $true; Triple = $triple; Message = "[OK]   $TargetName ($triple)" }
    }
    return @{ Ok = $false; Triple = $triple; Message = "[MISS] $TargetName ($triple) missing: $($missing -join ', ')" }
}

if ($CheckEnv) {
    $rustcVer = 'not found'
    if ($rustcExe) {
        $rv = (& $rustcExe --version 2>$null)
        $rustcVer = if ($LASTEXITCODE -eq 0 -and $rv) { "$rv" } else { 'present (no default toolchain)' }
    }
    $cargoVer = 'not found'
    if ($cargoExe) {
        $cv = (& $cargoExe --version 2>$null)
        $cargoVer = if ($LASTEXITCODE -eq 0 -and $cv) { "$cv" } else { 'present (no default toolchain)' }
    }
    Write-Output "=== DropbearPlus Native Windows Build Environment Check ==="
    Write-Output "  host OS     : $(if ($onWindows) { 'Windows' } else { 'non-Windows (run scripts/build.sh on Linux)' })"
    Write-Output "  rustc       : $rustcVer"
    Write-Output "  cargo       : $cargoVer"
    Write-Output "  rustup      : $(if ($rustupExe) { $rustupExe } else { 'not found' })"
    Write-Output "  toolchain   : $selectedTc (requested: $Toolchain)"
    Write-Output "  msvc tools  : $(if ($msvcReady) { 'available' } else { 'not detected' })"
    Write-Output "  mingw x64   : $(if ($gnuX64.Ok) { $gnuX64.Gcc } else { 'not detected' })"
    Write-Output "  mingw x86   : $(if ($gnuX86.Ok) { $gnuX86.Gcc } else { 'not detected' })"
    Write-Output "  libclang    : $(if ($hasLibclang) { 'available' } else { 'not detected' })"
    $brokerPath = Join-Path (Join-Path $wslBridgeDir 'src') 'broker-linux.bin'
    Write-Output "  wsl-broker  : $(if (Test-Path -LiteralPath $brokerPath) { '[OK] checked-in broker-linux.bin present' } else { '[MISS] missing broker-linux.bin' })"
    Write-Output "Targets ($selectedTc):"
    $anyFail = $false
    foreach ($t in @('win-x64', 'win-x86')) {
        $chk = Check-WinTargetReady -TargetName $t -Tc $selectedTc
        Write-Output "  $($chk.Message)"
        if (-not $chk.Ok -and ($targets -contains $t)) { $anyFail = $true }
    }
    if (-not $onWindows) {
        Write-Output ""
        Write-Output "Note: scripts/windows/build.ps1 is for native Windows -> Windows builds."
        Write-Output "On Linux, use: ./scripts/windows/build-from-linux.sh (or ./scripts/build.sh --target windows)"
        if ($anyFail) { exit 1 }
        exit 0
    }
    if ($anyFail -or -not $rustcExe -or -not $cargoExe) {
        Write-Output ""
        Write-Output "Install hints (native Windows):"
        Write-Output "  MSVC : Install Visual Studio Build Tools ('Desktop development with C++'), then:"
        Write-Output "         rustup target add x86_64-pc-windows-msvc i686-pc-windows-msvc"
        Write-Output "  GNU  : Install MinGW-w64 (MSYS2/winlibs) onto PATH, then:"
        Write-Output "         rustup target add x86_64-pc-windows-gnu i686-pc-windows-gnu"
        Write-Output "  x86  : Also install LLVM/libclang (for rquickjs/bindgen) and set LIBCLANG_PATH if needed."
        exit 1
    }
    exit 0
}

if (-not $onWindows) {
    throw 'scripts/windows/build.ps1 runs on native Windows. On Linux use ./scripts/windows/build-from-linux.sh or ./scripts/build.sh --target windows (or pass -CheckEnv).'
}
if (-not $rustcExe -or -not $cargoExe) {
    throw 'rustc/cargo not found on PATH. Install Rust via https://rustup.rs and retry.'
}

# Preflight target checks
if (-not $TestOnly) {
    Write-Output "=== Preflight check (windows-to-windows [$selectedTc]: $($targets -join ' ')) ==="
    $preflightFail = $false
    foreach ($t in $targets) {
        $chk = Check-WinTargetReady -TargetName $t -Tc $selectedTc
        Write-Output "  $($chk.Message)"
        if (-not $chk.Ok) { $preflightFail = $true }
    }
    if ($preflightFail) {
        throw 'Required Windows toolchain/target is missing. Run with -CheckEnv for install hints.'
    }
}

# Configure unified Cargo target cache
$cacheRoot = $env:DROPBEAR_PLUS_BUILD_ROOT
if (-not $cacheRoot) {
    if ($env:LOCALAPPDATA) {
        $cacheRoot = Join-Path $env:LOCALAPPDATA 'dropbear-plus'
    } else {
        $cacheRoot = Join-Path $HOME '.cache\dropbear-plus'
    }
}
if (-not $env:CARGO_TARGET_DIR) {
    $env:CARGO_TARGET_DIR = Join-Path $cacheRoot 'target'
}
$targetDir = $env:CARGO_TARGET_DIR

if ($Clean) {
    Write-Output "=== Cleaning dist/ and unified Cargo cache ($targetDir) ==="
    Remove-Item -LiteralPath $distDir -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $targetDir -Recurse -Force -ErrorAction SilentlyContinue
}
New-Item -ItemType Directory -Path $targetDir -Force | Out-Null

# Override .cargo/config.toml Linux cross-linker names when building GNU natively on Windows
if ($selectedTc -eq 'gnu') {
    if ($gnuX64.Ok) {
        $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER = $gnuX64.Gcc
        $env:CC_x86_64_pc_windows_gnu = $gnuX64.Gcc
        $env:AR_x86_64_pc_windows_gnu = $gnuX64.Ar
    }
    if ($gnuX86.Ok) {
        $env:CARGO_TARGET_I686_PC_WINDOWS_GNU_LINKER = $gnuX86.Gcc
        $env:CC_i686_pc_windows_gnu = $gnuX86.Gcc
        $env:AR_i686_pc_windows_gnu = $gnuX86.Ar
    }
}

# Resolve git revision
Remove-Item Env:DROPBEAR_PLUS_GIT_REVISION -ErrorAction SilentlyContinue
Remove-Item Env:DROPBEAR_GIT_REVISION -ErrorAction SilentlyContinue
Remove-Item Env:DROPBEAR_ALLOW_DIRTY -ErrorAction SilentlyContinue
$gitRev = ''
if (-not $TestOnly) {
    Push-Location $repoRoot
    try {
        $head = (& git rev-parse --verify HEAD 2>$null)
        if ($LASTEXITCODE -ne 0 -or -not $head) { throw 'git rev-parse HEAD failed.' }
        $head = $head.Trim()
        if ($AllowDirty) {
            $env:DROPBEAR_ALLOW_DIRTY = '1'
            $dirtyFlag = & git status --porcelain --untracked-files=all 2>$null
            $gitRev = if ($dirtyFlag) { "$head.dirty" } else { $head }
        } else {
            $gitRev = Invoke-GitCleanCheck -ExpectedRev $head
        }
    } finally {
        Pop-Location
    }
    $env:DROPBEAR_PLUS_GIT_REVISION = $gitRev
    $env:DROPBEAR_GIT_REVISION = $gitRev
    Write-Output "Git revision: $gitRev"
}

Write-Output "=== DropbearPlus Native Windows Build Pipeline ==="
Write-Output "  mode      : $(if ($TestOnly) { 'test-only' } else { "windows-to-windows ($($targets -join ' '))" })"
Write-Output "  toolchain : $selectedTc"
Write-Output "  rustc     : $(& $rustcExe --version)"
Write-Output "  cargo     : $(& $cargoExe --version)"
Write-Output "  jobs      : $Jobs"
Write-Output "  target    : $targetDir"

if ($Test -or $TestOnly) {
    Write-Output '=== [test] Running host unit tests (cargo test --lib --bins) ==='
    Push-Location $repoRoot
    try {
        & $cargoExe test --lib --bins -j $Jobs
        if ($LASTEXITCODE -ne 0) { throw "cargo test failed with exit code $LASTEXITCODE" }
    } finally {
        Pop-Location
    }
    Prune-CrateHashes -PkgBuildDir (Join-Path $targetDir 'debug\build\dropbear-plus')
}
if ($TestOnly) { return }

# Resolve optional embedded wsl-bridge.exe
$embedBridgePath = ''
Remove-Item Env:DROPBEAR_PLUS_WSL_BRIDGE -ErrorAction SilentlyContinue
Remove-Item Env:DROPBEAR_WSL_BRIDGE -ErrorAction SilentlyContinue
$bridgeTriple = Get-Triple -TargetName 'win-x64' -Tc $selectedTc
$cachedBridge = Join-Path $targetDir "$bridgeTriple\release\wsl-bridge.exe"

if ($WslBridgePath) {
    if (-not (Test-Path -LiteralPath $WslBridgePath)) {
        throw "Specified -WslBridgePath does not exist: $WslBridgePath"
    }
    $embedBridgePath = (Resolve-Path -LiteralPath $WslBridgePath).Path
    Write-Output "=== [win/pre] Embedding specified wsl-bridge.exe: $embedBridgePath ==="
} elseif ($NoWslBridge) {
    Write-Output '=== [win/pre] -NoWslBridge set: building standalone Windows executable(s) ==='
} elseif ($BuildWslBridge) {
    $brokerPath = Join-Path (Join-Path $wslBridgeDir 'src') 'broker-linux.bin'
    if (-not (Test-Path -LiteralPath $brokerPath)) {
        throw "Missing checked-in Linux broker image: $brokerPath (run Linux build once or pass -NoWslBridge)."
    }
    Write-Output "=== [win/pre] Building wsl-bridge.exe natively ($bridgeTriple) ==="
    $env:DROPBEAR_BROKER_BIN = $brokerPath
    Push-Location $wslBridgeDir
    try {
        $prevRustflags = $env:RUSTFLAGS
        if ($selectedTc -eq 'gnu') {
            $env:RUSTFLAGS = "$prevRustflags -C link-arg=-static-libgcc".Trim()
        }
        & $cargoExe build --release --target $bridgeTriple -j $Jobs
        $env:RUSTFLAGS = $prevRustflags
        if ($LASTEXITCODE -ne 0) { throw "wsl-bridge build failed with exit code $LASTEXITCODE" }
    } finally {
        Pop-Location
    }
    Prune-CrateHashes -PkgBuildDir (Join-Path $targetDir "$bridgeTriple\release\build\wsl-bridge")
    $embedBridgePath = $cachedBridge
} elseif (Test-Path -LiteralPath $cachedBridge) {
    $embedBridgePath = $cachedBridge
    Write-Output "=== [win/pre] Reusing cached wsl-bridge.exe: $embedBridgePath ==="
} else {
    Write-Output '=== [win/pre] Note: no wsl-bridge.exe provided or cached; building standalone Windows binary (pass -BuildWslBridge or -WslBridgePath to embed) ==='
}

if ($embedBridgePath) {
    $env:DROPBEAR_PLUS_WSL_BRIDGE = $embedBridgePath
    $env:DROPBEAR_WSL_BRIDGE = $embedBridgePath
}

New-Item -ItemType Directory -Path $buildDir -Force | Out-Null
New-Item -ItemType Directory -Path $distDir -Force | Out-Null
$stageDir = Join-Path $buildDir ("package-" + [Guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Path $stageDir -Force | Out-Null

try {
    $cargoToml = Get-Content -LiteralPath (Join-Path $repoRoot 'Cargo.toml') -Raw
    if ($cargoToml -notmatch '(?m)^version\s*=\s*"([^"]+)"') {
        throw 'Unable to parse package version from Cargo.toml'
    }
    $pkgVer = $Matches[1]
    $isDirty = $gitRev.EndsWith('.dirty')
    $commit = if ($isDirty) { $gitRev.Substring(0, $gitRev.Length - 6) } else { $gitRev }
    $meta = if ($isDirty) { "$($commit.Substring(0, 8)).dirty" } else { $commit.Substring(0, 8) }
    $semver = "$pkgVer+git.$meta"
    $fileVersion = "$pkgVer-git.$meta"
    $serverVersion = "DropbearPlus-$semver"

    $bridgeBytes = $null
    if ($embedBridgePath) {
        $bridgeBytes = [System.IO.File]::ReadAllBytes($embedBridgePath)
        if ($bridgeBytes.Length -lt 2 -or $bridgeBytes[0] -ne 0x4D -or $bridgeBytes[1] -ne 0x5A) {
            throw "wsl-bridge binary does not start with MZ header: $embedBridgePath"
        }
    }

    $artifacts = @()
    foreach ($t in $targets) {
        $triple = Get-Triple -TargetName $t -Tc $selectedTc
        $arch = if ($t -eq 'win-x64') { 'x64' } else { 'x86' }
        Write-Output "=== [$t] Compiling dropbear-plus ($triple) ==="
        Push-Location $repoRoot
        try {
            if ($t -eq 'win-x86') {
                & $cargoExe build --release --bin dropbear-plus --target $triple --features rquickjs/bindgen -j $Jobs
            } else {
                & $cargoExe build --release --bin dropbear-plus --target $triple -j $Jobs
            }
            if ($LASTEXITCODE -ne 0) { throw "cargo build failed for $t ($triple) with exit code $LASTEXITCODE" }
        } finally {
            Pop-Location
        }
        Prune-CrateHashes -PkgBuildDir (Join-Path $targetDir "$triple\release\build\dropbear-plus")

        $builtExe = Join-Path $targetDir "$triple\release\dropbear-plus.exe"
        if (-not (Test-Path -LiteralPath $builtExe)) {
            throw "Expected output binary not found: $builtExe"
        }
        $finalName = "dropbear-plus-windows-$arch-$fileVersion.exe"
        $stageExe = Join-Path $stageDir $finalName
        Copy-Item -LiteralPath $builtExe -Destination $stageExe -Force

        $data = [System.IO.File]::ReadAllBytes($stageExe)
        if ($data.Length -lt 2 -or $data[0] -ne 0x4D -or $data[1] -ne 0x5A) {
            throw "$finalName does not start with MZ PE header"
        }
        $enc = [System.Text.Encoding]::ASCII
        if (-not (Find-Bytes -Haystack $data -Needle $enc.GetBytes($serverVersion)) -or
            -not (Find-Bytes -Haystack $data -Needle $enc.GetBytes($commit))) {
            throw "$finalName does not match $serverVersion ($commit)"
        }
        if (-not (Find-Bytes -Haystack $data -Needle $enc.GetBytes('--cua-mcp'))) {
            throw "$finalName is missing the embedded --cua-mcp entry"
        }
        $wslEmbedded = $false
        if ($bridgeBytes) {
            if (-not (Find-Bytes -Haystack $data -Needle $bridgeBytes)) {
                throw "$finalName is missing the embedded wsl-bridge.exe payload"
            }
            $wslEmbedded = $true
        }

        $sha256 = (Get-FileHash -LiteralPath $stageExe -Algorithm SHA256).Hash.ToUpperInvariant()
        $artifacts += [ordered]@{
            file              = $finalName
            os                = 'windows'
            architecture      = $arch
            toolchain         = $triple
            cuaSupported      = $true
            wslBridgeEmbedded = $wslEmbedded
            bytes             = $data.Length
            sha256            = $sha256
            minimumNt         = '6.1'
        }
        Write-Output "Built $finalName (windows/$arch, $triple, wslBridge=$wslEmbedded): $($data.Length) bytes, SHA-256 $sha256"
    }

    if (-not $AllowDirty) {
        $null = Invoke-GitCleanCheck -ExpectedRev $commit
    }

    $manifest = [ordered]@{
        builtAtUtc    = [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ss.ffffffZ')
        version       = $pkgVer
        semver        = $semver
        fileVersion   = $fileVersion
        serverVersion = $serverVersion
        gitCommit     = $commit
        dirty         = $isDirty
        buildPipeline = 'rust-native-windows'
        buildMode     = 'windows-to-windows'
        hostOs        = 'windows'
        artifacts     = $artifacts
    }
    $manifestStage = Join-Path $stageDir 'build-manifest.json'
    [System.IO.File]::WriteAllText($manifestStage, ($manifest | ConvertTo-Json -Depth 5) + "`n", (New-Object System.Text.UTF8Encoding($false)))

    foreach ($a in $artifacts) {
        Move-Item -LiteralPath (Join-Path $stageDir $a.file) -Destination (Join-Path $distDir $a.file) -Force
    }
    $manifestPath = Join-Path $buildDir 'build-manifest.json'
    Move-Item -LiteralPath $manifestStage -Destination $manifestPath -Force
    Write-Output "Manifest written to $manifestPath"

    if ($Deploy) {
        $x64 = @($artifacts | Where-Object { $_.architecture -eq 'x64' })
        if ($x64.Count -ne 1) { throw 'Deploy requires a Windows x64 build.' }
        $srcExe = Join-Path $distDir $x64[0].file
        if ((Get-FileHash -LiteralPath $srcExe -Algorithm SHA256).Hash.ToUpperInvariant() -ne $x64[0].sha256) {
            throw 'Release executable does not match its manifest.'
        }
        $dstExe = 'C:\Program Files\DropbearPlus\dropbear-plus-windows-x64.exe'
        if (Test-Path -LiteralPath $dstExe) {
            $prevEap = $ErrorActionPreference
            $ErrorActionPreference = 'Continue'
            $null = & $dstExe --hot-status 2>$null
            $hasSupervisor = ($LASTEXITCODE -eq 0)
            $ErrorActionPreference = $prevEap
            if ($hasSupervisor) {
                Write-Output '=== Zero-Downtime Rolling Hot-Upgrade via --hot-upgrade ==='
                & $dstExe --hot-upgrade $srcExe
                if ($LASTEXITCODE -ne 0) { throw "hot-upgrade failed with exit code $LASTEXITCODE" }
                Write-Output 'DEPLOY_HOT_OK'
                return
            }
        }
        & $srcExe --install-autostart
        if ($LASTEXITCODE -ne 0) { throw "--install-autostart failed with exit code $LASTEXITCODE" }
        Write-Output 'DEPLOY_OK'
    }
} finally {
    Remove-Item -LiteralPath $stageDir -Recurse -Force -ErrorAction SilentlyContinue
}
