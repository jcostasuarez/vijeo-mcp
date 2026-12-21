<#
.SYNOPSIS
  Builds vijeo-mcp for Windows x64, packages the release zip, and optionally creates the GitHub release.

.DESCRIPTION
  1. Reads the version from Cargo.toml ([workspace.package]).
  2. cargo clippy (--all-targets -D warnings) and cargo test (unless -SkipTests).
  3. cargo build --release -p vijeo-mcp and cargo build --release --target i686-pc-windows-msvc -p vijeo-script-x86,
     also syncing vijeo-script-x86.exe into target\release\ so MCP clients pointed at target\release\vijeo-mcp.exe
     never load a stale sibling bridge binary. If either binary in target\release\ is in use (MCP server running),
     renames it first to <name>.run-HHMMSS.exe, which can be deleted once the MCP server restarts.
  4. Assembles dist\vijeo-mcp\ (vijeo-mcp.exe + vijeo-script-x86.exe + README.md) and dist\vijeo-mcp-<version>.zip + .sha256.
  5. With -Publish: requires a clean working tree synced with origin, creates tag v<version> and the GitHub release
     via gh, and uploads dist\vijeo-mcp-<version>.zip and its .sha256 directly.

.EXAMPLE
  .\scripts\release.ps1                 # clippy, test, build, and package into dist\ only
  .\scripts\release.ps1 -SkipTests      # skip cargo clippy and cargo test
  .\scripts\release.ps1 -Publish        # build, package, create release v<version>, and upload zip + sha256
  .\scripts\release.ps1 -Publish -Draft # leave as draft release with assets attached
#>
[CmdletBinding()]
param(
    [switch]$SkipTests,
    [switch]$Publish,
    [switch]$Draft
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

$Name = 'vijeo-mcp'

function Step($msg) { Write-Host "==> $msg" -ForegroundColor Cyan }
function Invoke-Native {
    param([string]$Exe, [string[]]$Arguments)
    # cargo and gh write progress to stderr: in PowerShell 5.1 with 'Stop' that would abort the script.
    $prev = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try { & $Exe @Arguments } finally { $ErrorActionPreference = $prev }
    if ($LASTEXITCODE -ne 0) { throw "Failed: $Exe $($Arguments -join ' ') (exit code $LASTEXITCODE)" }
}

# Runs a command and returns its output (stdout + stderr, trimmed) and exit code without aborting the script.
function Get-Native {
    param([string]$Exe, [string[]]$Arguments)
    $prev = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try { $out = & $Exe @Arguments 2>&1 | ForEach-Object { "$_" } } finally { $ErrorActionPreference = $prev }
    [pscustomobject]@{ Code = $LASTEXITCODE; Text = (($out | Out-String).Trim()) }
}

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw "'cargo' not found in PATH. Install Rust from https://rustup.rs (MSVC toolchain)."
}

# --- Version ---
$m = Select-String -Path (Join-Path $Root 'Cargo.toml') -Pattern '^\s*version\s*=\s*"([^"]+)"' | Select-Object -First 1
if (-not $m) { throw 'Version not found in Cargo.toml' }
$Version = $m.Matches[0].Groups[1].Value
$Tag = "v$Version"
Step "$Name $Version"

# --- Pre-publish checks (before building, to fail fast) ---
if ($Publish) {
    if (-not (Get-Command gh -ErrorAction SilentlyContinue)) { throw "'gh' (GitHub CLI) not found." }
    $dirty = Get-Native git @('status', '--porcelain')
    if ($dirty.Code -ne 0) { throw "git status failed:`n$($dirty.Text)" }
    if ($dirty.Text) { throw "Uncommitted changes present; commit before publishing:`n$($dirty.Text)" }
    Invoke-Native git @('fetch', '--quiet', 'origin')
    $branch = (Get-Native git @('rev-parse', '--abbrev-ref', 'HEAD')).Text
    $local = (Get-Native git @('rev-parse', 'HEAD')).Text
    $remote = Get-Native git @('rev-parse', "origin/$branch")
    if ($remote.Code -ne 0 -or $local -ne $remote.Text) { throw "Branch '$branch' is not in sync with origin (push first)." }
    if ((Get-Native gh @('release', 'view', $Tag)).Code -eq 0) { throw "Release $Tag already exists. Bump the version in Cargo.toml." }
    $global:LASTEXITCODE = 0
}

# --- Checks (clippy + unit/smoke tests; live Vijeo tests use the live-vijeo feature and are not run here) ---
if (-not $SkipTests) {
    Step 'cargo clippy'
    Invoke-Native cargo @('clippy', '--workspace', '--all-targets', '--', '-D', 'warnings')
    Step 'cargo test'
    Invoke-Native cargo @('test', '--workspace', '--quiet')
}

# Avoid embedding workstation paths in Rust diagnostics in distributed binaries.
function Build-ReleaseBinary {
    param([string[]]$BuildArgs)
    $previous = $env:CARGO_ENCODED_RUSTFLAGS
    $flags = @()
    if ($previous) { $flags += $previous.Split([char]31) }
    elseif ($env:RUSTFLAGS) { $flags += $env:RUSTFLAGS.Split(' ', [StringSplitOptions]::RemoveEmptyEntries) }
    elseif ($BuildArgs -notcontains '--target') { $flags += '-Ctarget-feature=+crt-static' }
    $flags += "--remap-path-prefix=$Root=/source"
    if ($env:USERPROFILE) { $flags += "--remap-path-prefix=$env:USERPROFILE=/home/build" }
    if ($env:CARGO_HOME) { $flags += "--remap-path-prefix=$env:CARGO_HOME=/cargo" }
    try {
        $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]31
        Invoke-Native cargo (@('build', '--locked', '--release') + $BuildArgs)
    } finally { $env:CARGO_ENCODED_RUSTFLAGS = $previous }
}

# --- Build ---
$Exe = Join-Path $Root "target\release\$Name.exe"
if (Test-Path $Exe) {
    try {
        [IO.File]::Open($Exe, 'Open', 'ReadWrite', 'None').Dispose()
    } catch {
        $old = "$Name.run-$(Get-Date -Format HHmmss).exe"
        Write-Host "$Name.exe is in use (MCP running): renaming to $old" -ForegroundColor DarkGray
        Rename-Item $Exe $old
    }
}
Step 'Building x64'
Build-ReleaseBinary @('-p', $Name)
if (-not (Test-Path $Exe)) { throw "$Exe was not generated" }

$BridgeName = 'vijeo-script-x86'
$BridgeExe = Join-Path $Root "target\i686-pc-windows-msvc\release\$BridgeName.exe"
Step "Building x86 ($BridgeName)"
Build-ReleaseBinary @('--target', 'i686-pc-windows-msvc', '-p', $BridgeName)
if (-not (Test-Path $BridgeExe)) { throw "$BridgeExe was not generated" }

$SiblingBridge = Join-Path $Root "target\release\$BridgeName.exe"
if (Test-Path $SiblingBridge) {
    try {
        [IO.File]::Open($SiblingBridge, 'Open', 'ReadWrite', 'None').Dispose()
    } catch {
        $old = "$BridgeName.run-$(Get-Date -Format HHmmss).exe"
        Write-Host "$BridgeName.exe is in use (script worker running): renaming to $old" -ForegroundColor DarkGray
        Rename-Item $SiblingBridge $old
    }
}
Copy-Item $BridgeExe $SiblingBridge -Force

# --- Package ---
Step 'Assembling dist\'
$Dist = Join-Path $Root 'dist'
$Stage = Join-Path $Dist $Name
if (Test-Path $Stage) { Remove-Item $Stage -Recurse -Force }
New-Item -ItemType Directory -Force $Stage | Out-Null
Copy-Item $Exe, $BridgeExe, (Join-Path $Root 'README.md') $Stage

$Zip = Join-Path $Dist "$Name-$Version.zip"
if (Test-Path $Zip) { Remove-Item $Zip -Force }
Add-Type -AssemblyName System.IO.Compression.FileSystem
[IO.Compression.ZipFile]::CreateFromDirectory($Stage, $Zip, [IO.Compression.CompressionLevel]::Optimal, $true)

$Hash = (Get-FileHash $Zip -Algorithm SHA256).Hash.ToLower()
$ShaFile = "$Zip.sha256"
[IO.File]::WriteAllText($ShaFile, "$Hash  $(Split-Path $Zip -Leaf)`n")

Write-Host ''
Write-Host "Package: $Zip" -ForegroundColor Green
Write-Host "SHA256:  $Hash"
Get-ChildItem $Stage -Recurse -File | ForEach-Object {
    '  {0,-40} {1,10:N0} bytes' -f $_.FullName.Substring($Stage.Length + 1), $_.Length
}

# --- Release (uploads zip + sha256 directly via gh) ---
if ($Publish) {
    Step "Creating release $Tag and uploading assets"
    $notes = @"
MCP server for Vijeo-Designer 6.2 SP9 / 6.3, version $Version.

- ``$Name.exe``: Windows x64. Supports Vijeo-Designer 6.2 SP9 (``6.2.9.36``) and 6.3 (``6.3.0.103``), pure offline mode without Vijeo installed, granular offline capabilities, and runtime version switching via ``vijeo_select_version``.
- ``$BridgeName.exe``: native 32-bit COM bridge for compiling scripts via ``ScriptEngine.dll`` with dynamic TypeLib GUID resolution.

Extract and register the executable in your agent (see README).
"@
    $ghArgs = @('release', 'create', $Tag, $Zip, $ShaFile, '--title', "$Name $Version", '--notes', $notes, '--target', $local)
    if ($Draft) { $ghArgs += '--draft' }
    Invoke-Native gh $ghArgs
    Write-Host "Release $Tag created with assets ($Zip, $ShaFile)." -ForegroundColor Green
}
