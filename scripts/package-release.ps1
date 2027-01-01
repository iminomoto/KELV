<#
.SYNOPSIS
Builds, verifies, and packages kelv for Windows x64.

.DESCRIPTION
Runs the test suite and clippy, builds the release exe, verifies the PE
headers/resources (GUI subsystem, embedded icon/version/manifest), and copies
the single self-installing kelv.exe plus SHA256SUMS.txt. No zip or docs bundle
is shipped: the exe installs itself, and documentation lives in the repo.
Packages are unsigned.

.PARAMETER SkipChecks
Skip cargo test and clippy (the release build and artifact verification still
run).

.PARAMETER OutputDir
Directory for kelv.exe and SHA256SUMS.txt. Defaults to .\dist.
#>
[CmdletBinding()]
param(
    [switch]$SkipChecks,
    [string]$OutputDir = ''
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$ProjectRoot = Split-Path -Parent $PSScriptRoot
if (-not $OutputDir) {
    $OutputDir = Join-Path $ProjectRoot 'dist'
}
$CargoToml = Join-Path $ProjectRoot 'Cargo.toml'
$ExePath = Join-Path $ProjectRoot 'target\release\kelv.exe'

function Write-Step([string]$Text) {
    Write-Host ""
    Write-Host "== $Text =="
}

function Invoke-Checked([string]$FilePath, [string[]]$Arguments, [string]$Label) {
    $stdout = [System.IO.Path]::GetTempFileName()
    $stderr = [System.IO.Path]::GetTempFileName()
    try {
        $process = Start-Process -FilePath $FilePath -ArgumentList $Arguments `
            -WorkingDirectory $ProjectRoot -NoNewWindow -Wait -PassThru `
            -RedirectStandardOutput $stdout -RedirectStandardError $stderr
        if ($process.ExitCode -ne 0) {
            Write-Host "--- $Label stdout ---"
            Get-Content -Path $stdout -ErrorAction SilentlyContinue | ForEach-Object { Write-Host $_ }
            Write-Host "--- $Label stderr ---"
            Get-Content -Path $stderr -ErrorAction SilentlyContinue | ForEach-Object { Write-Host $_ }
            throw "$Label failed with exit code $($process.ExitCode)"
        }
        Write-Host "  $Label : ok"
    } finally {
        Remove-Item -Path $stdout, $stderr -ErrorAction SilentlyContinue
    }
}

function Get-PeResourceInfo([string]$Path) {
    $bytes = [System.IO.File]::ReadAllBytes($Path)
    if ($bytes.Length -lt 64 -or [BitConverter]::ToUInt16($bytes, 0) -ne 0x5A4D) {
        throw "not a PE file: $Path"
    }
    $pe = [int][BitConverter]::ToUInt32($bytes, 0x3C)
    if ($pe + 24 -gt $bytes.Length -or [BitConverter]::ToUInt32($bytes, $pe) -ne 0x00004550) {
        throw "missing PE signature: $Path"
    }
    $machine = [BitConverter]::ToUInt16($bytes, $pe + 4)
    $sectionCount = [int][BitConverter]::ToUInt16($bytes, $pe + 6)
    $optionalSize = [int][BitConverter]::ToUInt16($bytes, $pe + 20)
    $optional = $pe + 24
    $magic = [BitConverter]::ToUInt16($bytes, $optional)
    if ($magic -ne 0x20B) {
        throw ("expected PE32+ (x64), found optional-header magic 0x{0:X4}" -f $magic)
    }
    $subsystem = [BitConverter]::ToUInt16($bytes, $optional + 68)
    $dataDirCount = [BitConverter]::ToUInt32($bytes, $optional + 108)
    if ($dataDirCount -lt 3) {
        throw "PE optional header has no resource data directory"
    }
    $rsrcRva = [long][BitConverter]::ToUInt32($bytes, $optional + 112 + 2 * 8)
    $rsrcSize = [long][BitConverter]::ToUInt32($bytes, $optional + 112 + 2 * 8 + 4)
    $sectionTable = $optional + $optionalSize
    $rsrcRaw = $null
    $rsrcVirtual = $null
    for ($i = 0; $i -lt $sectionCount; $i++) {
        $offset = $sectionTable + $i * 40
        $name = [Text.Encoding]::ASCII.GetString($bytes, $offset, 8).TrimEnd([char]0)
        if ($name -eq '.rsrc') {
            $rsrcVirtual = [long][BitConverter]::ToUInt32($bytes, $offset + 12)
            $rsrcRaw = [long][BitConverter]::ToUInt32($bytes, $offset + 20)
            break
        }
    }
    if ($null -eq $rsrcRaw) {
        throw "PE has no .rsrc section"
    }
    $root = [int]$rsrcRaw

    function Read-Directory([int]$DirectoryOffset) {
        $dir = $root + $DirectoryOffset
        $named = [int][BitConverter]::ToUInt16($bytes, $dir + 12)
        $ids = [int][BitConverter]::ToUInt16($bytes, $dir + 14)
        $list = @()
        for ($i = 0; $i -lt $named + $ids; $i++) {
            $entry = $dir + 16 + $i * 8
            $list += [pscustomobject]@{
                Name   = [long][BitConverter]::ToUInt32($bytes, $entry)
                Offset = [long][BitConverter]::ToUInt32($bytes, $entry + 4)
            }
        }
        return $list
    }

    $resources = @()
    foreach ($typeEntry in @(Read-Directory 0)) {
        if (($typeEntry.Offset -band 0x80000000) -eq 0) { continue }
        $typeDir = [int]($typeEntry.Offset -band 0x7FFFFFFF)
        foreach ($nameEntry in @(Read-Directory $typeDir)) {
            if (($nameEntry.Offset -band 0x80000000) -eq 0) { continue }
            $nameDir = [int]($nameEntry.Offset -band 0x7FFFFFFF)
            foreach ($langEntry in @(Read-Directory $nameDir)) {
                $dataEntry = $root + [int]$langEntry.Offset
                $dataRva = [long][BitConverter]::ToUInt32($bytes, $dataEntry)
                $dataSize = [long][BitConverter]::ToUInt32($bytes, $dataEntry + 4)
                $resources += [pscustomobject]@{
                    TypeId  = [long]$typeEntry.Name
                    NameId  = [long]$nameEntry.Name
                    LangId  = [long]$langEntry.Name
                    Size    = $dataSize
                    DataRva = $dataRva
                    FileOff = [int]($rsrcRaw + ($dataRva - $rsrcVirtual))
                }
            }
        }
    }

    return [pscustomobject]@{
        Bytes      = $bytes
        Machine    = $machine
        Subsystem  = $subsystem
        RsrcRva    = $rsrcRva
        RsrcSize   = $rsrcSize
        Resources  = $resources
    }
}

function Get-ResourceText($PeInfo, [long]$TypeId, [long]$NameId) {
    $entry = $PeInfo.Resources | Where-Object { $_.TypeId -eq $TypeId -and $_.NameId -eq $NameId } | Select-Object -First 1
    if ($null -eq $entry) { return $null }
    return [Text.Encoding]::UTF8.GetString($PeInfo.Bytes, $entry.FileOff, [int]$entry.Size)
}

function Get-Sha256([string]$Path) {
    return (Get-FileHash -Path $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Assert-ReleaseExe([string]$Path) {
    $pe = Get-PeResourceInfo $Path
    if ($pe.Machine -ne 0x8664) {
        throw ("Expected x64 machine 0x8664, found 0x{0:X4}" -f $pe.Machine)
    }
    if ($pe.Subsystem -ne 2) {
        throw "Expected Windows GUI subsystem (2), found $($pe.Subsystem)"
    }
    $icons = @($pe.Resources | Where-Object { $_.TypeId -eq 3 })
    $groups = @($pe.Resources | Where-Object { $_.TypeId -eq 14 })
    $versions = @($pe.Resources | Where-Object { $_.TypeId -eq 16 -and $_.NameId -eq 1 })
    $manifests = @($pe.Resources | Where-Object { $_.TypeId -eq 24 -and $_.NameId -eq 1 })
    if ($icons.Count -ne 21) { throw "Expected 21 RT_ICON entries (9 app + 6 dark tray + 6 light tray), found $($icons.Count)" }
    $groupIds = @($groups | ForEach-Object { $_.NameId } | Sort-Object)
    if (($groupIds -join ',') -ne '1,2,3') { throw "Expected RT_GROUP_ICON IDs 1,2,3, found $($groupIds -join ',')" }
    if ($versions.Count -ne 1) { throw "Expected RT_VERSION ID 1" }
    if ($manifests.Count -ne 1) { throw "Expected RT_MANIFEST ID 1" }

    $manifest = Get-ResourceText $pe 24 1
    foreach ($required in @(
        'level="requireAdministrator"',
        '{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}',
        'longPathAware',
        'dpiAwareness',
        'PerMonitorV2'
    )) {
        if ($manifest -notlike "*$required*") {
            throw "Embedded manifest is missing: $required"
        }
    }

    $fileInfo = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($Path)
    $expectedInfo = @{
        FileDescription  = 'KELV - LM360 1-bit display monitor'
        FileVersion      = "$version.0"
        ProductName      = 'KELV'
        ProductVersion   = $version
        CompanyName      = 'KELV project'
        OriginalFilename = 'kelv.exe'
        LegalCopyright   = 'MIT License'
    }
    foreach ($key in $expectedInfo.Keys) {
        $actual = $fileInfo.$key
        if ($actual -ne $expectedInfo[$key]) {
            throw "Version resource mismatch for ${key}: expected '$($expectedInfo[$key])', found '$actual'"
        }
    }
    $exeSize = (Get-Item -LiteralPath $Path).Length
    Write-Host "  file:       $Path"
    Write-Host "  PE:         x64, subsystem 2 (GUI), .rsrc RVA 0x$('{0:X}' -f $pe.RsrcRva)"
    Write-Host "  resources:  21 icons in 3 groups (app + dark/light tray), version 1, manifest 1 (requireAdministrator)"
    Write-Host "  version:    $version ($($fileInfo.FileVersion))"
    Write-Host "  size:       $exeSize bytes"
}

# ---------------------------------------------------------------- cargo setup
$cargo = $null
$cargoCommand = Get-Command cargo.exe -ErrorAction SilentlyContinue
if ($cargoCommand) {
    $cargo = $cargoCommand.Source
} else {
    $fallback = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
    if (-not (Test-Path -LiteralPath $fallback)) {
        throw "cargo.exe not found. Install Rust or add %USERPROFILE%\.cargo\bin to PATH."
    }
    $cargo = $fallback
    $env:Path = (Split-Path -Parent $fallback) + ';' + $env:Path
}

$cargoText = Get-Content -Path $CargoToml -Raw
if ($cargoText -notmatch '(?m)^version\s*=\s*"([^"]+)"') {
    throw "Could not read package version from $CargoToml"
}
$version = $Matches[1]
Write-Host "KELV release packaging $version (unsigned)"

# ---------------------------------------------------------------- build and checks
Write-Step "Build and checks"
if (-not $SkipChecks) {
    Invoke-Checked $cargo @('test', '--locked') 'cargo test'
    Invoke-Checked $cargo @('clippy', '--locked', '--all-targets', '--', '-D', 'warnings') 'cargo clippy --all-targets -- -D warnings'
}
Invoke-Checked $cargo @('build', '--locked', '--release') 'cargo build --locked --release'
if (-not (Test-Path -LiteralPath $ExePath)) {
    throw "Release executable missing after build: $ExePath"
}
if ($SkipChecks) {
    Write-Warning "cargo test and clippy were skipped (-SkipChecks)."
}

# ---------------------------------------------------------------- artifact verification
Write-Step "Verify release executable"
Assert-ReleaseExe $ExePath

# ---------------------------------------------------------------- brand guard
# Retired brand token, decoded from base64 so the plain string is never written in script source
$legacyToken = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('a3J5b3g='))

function Get-LegacyBrandToken {
    return $legacyToken
}

# Directories excluded from the brand-guard walk. Kept in sync with .gitignore
# so local tool checkouts (mingit, skills) are never traversed.
$excludedScanDirectories = @('.git', 'target', 'dist', 'soak', 'mingit', 'skills')
$excludedScanExtensions = @('.ico', '.bin', '.png', '.rgb565', '.exe', '.zip', '.pdb')

function Get-BrandGuardFiles {
    param([string]$Root)
    $pending = New-Object System.Collections.Generic.Stack[string]
    $pending.Push($Root)
    while ($pending.Count -gt 0) {
        $current = $pending.Pop()
        foreach ($directory in [System.IO.Directory]::GetDirectories($current)) {
            $name = [System.IO.Path]::GetFileName($directory)
            if ($excludedScanDirectories -notcontains $name) {
                $pending.Push($directory)
            }
        }
        foreach ($file in [System.IO.Directory]::GetFiles($current)) {
            $extension = [System.IO.Path]::GetExtension($file).ToLowerInvariant()
            if ($excludedScanExtensions -notcontains $extension) {
                $file
            }
        }
    }
}

function Assert-NoLegacyBrand {
    param([string]$Root = $ProjectRoot)
    $ErrorActionPreference = 'Stop'
    $textFiles = @(Get-BrandGuardFiles -Root $Root)
    $bad = @()
    foreach ($f in $textFiles) {
        $text = [IO.File]::ReadAllText($f)
        if ($text.IndexOf($legacyToken, [StringComparison]::OrdinalIgnoreCase) -ge 0) {
            $bad += $f
        }
    }
    if ($bad.Count -gt 0) {
        throw ("Retired brand token found:`n  " + (($bad | Select-Object -Unique) -join "`n  "))
    }
    Write-Host ("text scan: {0} files OK" -f $textFiles.Count)
}

# Check source tree and built exe before packaging
$RepoPath = $ProjectRoot
Assert-NoLegacyBrand -Root $RepoPath
$exePath = Join-Path $RepoPath 'target\release\kelv.exe'
if (Test-Path -LiteralPath $exePath) {
    $bytes = [IO.File]::ReadAllBytes($exePath)
    $latin = [Text.Encoding]::GetEncoding(28591).GetString($bytes)
    $utf16 = [Text.Encoding]::Unicode.GetString($bytes)
    if ($latin.IndexOf($legacyToken, [StringComparison]::OrdinalIgnoreCase) -ge 0 -or
        $utf16.IndexOf($legacyToken, [StringComparison]::OrdinalIgnoreCase) -ge 0) {
        throw "Retired brand token found in $exePath"
    }
    Write-Host ("exe scan: {0} ({1} bytes) OK" -f $exePath, $bytes.Length)
}

# ---------------------------------------------------------------- packaging notice
Write-Step "Packaging notice"
Write-Host "  package:    unsigned (no code signing performed)"
Write-Warning "Release packages are UNSIGNED; Windows SmartScreen or antivirus may warn."
Write-Host "CPU temperature uses the external signed PawnIO driver (downloaded silently from namazso/PawnIO.Setup if missing) plus only the matching LGPL-2.1 module (AMDFamily17.bin for AMD Family 17h/19h/1Ah or IntelMSR.bin for Intel Family 6). GPU temperature uses one hardware-selected vendor user-mode library (NVAPI nvapi64.dll, AMD ADL atiadlxx.dll, or Intel IGCL ControlLib.dll) that is not bundled and adds no kernel driver or service. See drivers\README.md; set KELV_NO_CPU=1, --no-cpu, or --no-gpu to opt out."

# ---------------------------------------------------------------- output: exe only
Write-Step "Copy release exe and write SHA256SUMS.txt"
$dist = [System.IO.Path]::GetFullPath($OutputDir)
if (-not (Test-Path -LiteralPath $dist)) {
    New-Item -ItemType Directory -Path $dist -Force | Out-Null
}
# Remove any stale zip/staged bundle from earlier runs.
$stale = Join-Path $dist "kelv-v$version-win64"
if (Test-Path -LiteralPath $stale) {
    Remove-Item -LiteralPath $stale -Recurse -Force
}
$staleZip = Join-Path $dist "kelv-v$version-win64.zip"
if (Test-Path -LiteralPath $staleZip) {
    Remove-Item -LiteralPath $staleZip -Force
}
$outExe = Join-Path $dist 'kelv.exe'
Copy-Item -LiteralPath $ExePath -Destination $outExe -Force
if ((Get-Sha256 $outExe) -ne (Get-Sha256 $ExePath)) {
    throw "Copied executable hash does not match the built executable."
}
Write-Host "  + kelv.exe"

$exeHash = Get-Sha256 $outExe
$sumsPath = Join-Path $dist 'SHA256SUMS.txt'
Set-Content -LiteralPath $sumsPath -Encoding ASCII -Value @(
    "$exeHash  kelv.exe"
)

Write-Host ""
Write-Host "Release ready:"
Write-Host "  version:    $version"
Write-Host "  exe:        $outExe ($((Get-Item -LiteralPath $outExe).Length) bytes)"
Write-Host "  exe sha256: $exeHash"
Write-Host "  checksums:  $sumsPath"
Write-Host "  package:    unsigned"
