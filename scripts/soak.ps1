<#
.SYNOPSIS
Runs a multi-hour physical LM360 soak of the native tray app and records
working set, private memory, handles, threads, CPU time, and graceful exit.

.DESCRIPTION
Close any other LM360 tool first: only one application
may stream to the panel at a time. Run this script from an elevated PowerShell
window so the release build starts without a UAC prompt and can use the CPU
temperature driver.

By default the installed copy (%LOCALAPPDATA%\KELV\app\kelv.exe) is
launched with no arguments. With -NoLaunch an already-running kelv.exe is
monitored instead. Samples are written to a CSV and a summary text file in
-OutDir. At the end (unless -KeepRunning is passed) the script posts WM_CLOSE to
the KELVTray window and checks that the process exits cleanly within 15
seconds, so the worker join and clean exit run.

.PARAMETER ExeArguments
Optional arguments passed to the launched exe. Use -ExeArguments '--tray-no-usb'
for an off-panel soak/dry run that never opens the LM360.

.PARAMETER Hours
Soak duration in hours. Fractional values are allowed (for example 0.01 = 36 s).

.PARAMETER IntervalSeconds
Seconds between samples (minimum 1).

.PARAMETER NoLaunch
Monitor an existing kelv.exe instead of starting one.

.PARAMETER KeepRunning
Do not request a graceful close when the soak finishes.

.PARAMETER OutDir
Directory for the CSV and summary files. Defaults to .\soak.
#>
[CmdletBinding()]
param(
    [string]$Exe = (Join-Path $env:LOCALAPPDATA 'KELV\app\kelv.exe'),
    [string[]]$ExeArguments = @(),
    [double]$Hours = 4,
    [int]$IntervalSeconds = 60,
    [string]$OutDir = '',
    [switch]$NoLaunch,
    [switch]$KeepRunning
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

if (-not $OutDir) {
    $OutDir = Join-Path (Split-Path -Parent $PSScriptRoot) 'soak'
}
if ($Hours -le 0) { throw "Hours must be greater than 0. Fractional values are allowed (for example -Hours 0.01 = 36 s)." }
if ($IntervalSeconds -lt 1) { throw "IntervalSeconds must be at least 1." }
if ($NoLaunch -and $PSBoundParameters.ContainsKey('Exe')) {
    Write-Warning "-Exe is ignored with -NoLaunch; the script monitors the existing kelv.exe process instead."
}

if (-not $NoLaunch) {
    $Exe = [System.IO.Path]::GetFullPath($Exe)
    if (-not (Test-Path -LiteralPath $Exe)) {
        throw "Executable not found: $Exe. Install first (kelv.exe with no arguments or --install) or pass -Exe."
    }
}

if (-not ('KelvSoak.Native' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
namespace KelvSoak {
    public static class Native {
        [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        public static extern IntPtr FindWindowW(string className, IntPtr windowName);
        [DllImport("user32.dll", SetLastError = true)]
        public static extern bool PostMessageW(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);
        public static int LastError = 0;
        public static bool RequestClose() {
            LastError = 0;
            IntPtr h = FindWindowW("KELVTray", IntPtr.Zero);
            if (h == IntPtr.Zero) {
                LastError = Marshal.GetLastWin32Error();
                return false;
            }
            if (!PostMessageW(h, 0x0010, IntPtr.Zero, IntPtr.Zero)) {
                LastError = Marshal.GetLastWin32Error();
                return false;
            }
            return true;
        }
    }
}
'@
}

$startedAt = Get-Date
$stamp = $startedAt.ToString('yyyyMMdd-HHmmss')
if (-not (Test-Path -LiteralPath $OutDir)) {
    New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
}
$outDirFull = [System.IO.Path]::GetFullPath($OutDir)
$csvPath = Join-Path $outDirFull "soak-$stamp.csv"
$summaryPath = Join-Path $outDirFull "soak-$stamp-summary.txt"
$crashLog = Join-Path $env:LOCALAPPDATA 'KELV\logs\crash.log'
$crashCountBefore = 0
if (Test-Path -LiteralPath $crashLog) {
    $crashCountBefore = @(Get-Content -Path $crashLog -ErrorAction SilentlyContinue).Count
}

$process = $null
if ($NoLaunch) {
    $running = @(Get-Process -Name 'kelv' -ErrorAction SilentlyContinue)
    if ($running.Count -eq 0) { throw "No kelv process is running for -NoLaunch." }
    if ($running.Count -gt 1) { throw "Multiple kelv processes are running; cannot choose one." }
    $process = $running[0]
    Write-Host "Monitoring existing kelv PID $($process.Id)."
} else {
    $running = @(Get-Process -Name 'kelv' -ErrorAction SilentlyContinue)
    if ($running.Count -gt 0) {
        throw "kelv is already running (PID $($running[0].Id)). Close it first or use -NoLaunch."
    }
    $installed = [System.IO.Path]::GetFullPath((Join-Path $env:LOCALAPPDATA 'KELV\app\kelv.exe'))
    $isInstalled = [string]::Equals($Exe, $installed, [System.StringComparison]::OrdinalIgnoreCase)
    $savedNoDeploy = $env:KELV_NODEPLOY
    if (-not $isInstalled) {
        # Launch the dev copy in place instead of triggering the auto-deploy flow.
        $env:KELV_NODEPLOY = '1'
    }
    # Redirecting stdout/stderr forces CreateProcess (not ShellExecute), so the
    # child inherits this process's token/environment instead of triggering a
    # separate elevation prompt through its requireAdministrator manifest.
    $launchOut = Join-Path $env:TEMP "KELV\soak-launch-$stamp.out"
    $launchErr = Join-Path $env:TEMP "KELV\soak-launch-$stamp.err"
    $launchDir = Split-Path -Parent $launchOut
    if (-not (Test-Path -LiteralPath $launchDir)) {
        New-Item -ItemType Directory -Path $launchDir -Force | Out-Null
    }
    try {
        $launchArgs = @{
            FilePath               = $Exe
            PassThru               = $true
            WindowStyle            = 'Hidden'
            RedirectStandardOutput = $launchOut
            RedirectStandardError  = $launchErr
        }
        if ($ExeArguments.Count -gt 0) {
            $launchArgs['ArgumentList'] = $ExeArguments
        }
        $process = Start-Process @launchArgs
    } catch {
        Remove-Item -LiteralPath $launchOut, $launchErr -ErrorAction SilentlyContinue
        throw "Could not launch $Exe (run this script from an elevated PowerShell, and close any running kelv first): $($_.Exception.Message)"
    } finally {
        if ($null -eq $savedNoDeploy) {
            Remove-Item Env:\KELV_NODEPLOY -ErrorAction SilentlyContinue
        } else {
            $env:KELV_NODEPLOY = $savedNoDeploy
        }
    }
    Write-Host "Launched $Exe (PID $($process.Id))."
}

$header = 'Timestamp,ElapsedMinutes,Pid,WorkingSetMiB,PrivateMiB,Handles,Threads,CpuSeconds,CpuPercent'
Set-Content -LiteralPath $csvPath -Value $header -Encoding ASCII

$deadline = $startedAt.AddHours($Hours)
$nextSample = $startedAt
$lastCpu = $null
$lastSampleAt = $null
$samples = 0
$unexpectedExit = $false
$failed = $false
$closedGracefully = $null
$exitCode = $null
$wsList = New-Object System.Collections.Generic.List[double]
$privateList = New-Object System.Collections.Generic.List[double]
$handleList = New-Object System.Collections.Generic.List[int]
$cpuPctList = New-Object System.Collections.Generic.List[double]

Write-Host ("Soaking for {0:N3} h, sampling every {1} s. CSV: {2}" -f $Hours, $IntervalSeconds, $csvPath)

while ($true) {
    $current = Get-Process -Id $process.Id -ErrorAction SilentlyContinue
    if (-not $current) {
        Write-Host "FAIL: process exited unexpectedly before the soak deadline." -ForegroundColor Red
        $failed = $true
        $unexpectedExit = $true
        break
    }
    $now = Get-Date
    try {
        $current.Refresh()
        $cpuSeconds = $current.TotalProcessorTime.TotalSeconds
        $ws = $current.WorkingSet64 / 1MB
        $private = $current.PrivateMemorySize64 / 1MB
        $handles = $current.HandleCount
        $threads = $current.Threads.Count
    } catch {
        Write-Host "FAIL: process exited while sampling: $($_.Exception.Message)" -ForegroundColor Red
        $failed = $true
        $unexpectedExit = $true
        break
    }
    $cpuPercent = $null
    if ($null -ne $lastCpu -and $null -ne $lastSampleAt) {
        $deltaSeconds = ($now - $lastSampleAt).TotalSeconds
        if ($deltaSeconds -gt 0) {
            $cpuPercent = [math]::Max(0.0, ($cpuSeconds - $lastCpu) / $deltaSeconds * 100.0)
            $cpuPctList.Add($cpuPercent)
        }
    }
    $lastCpu = $cpuSeconds
    $lastSampleAt = $now
    $elapsedMinutes = ($now - $startedAt).TotalMinutes
    $wsList.Add($ws)
    $privateList.Add($private)
    $handleList.Add($handles)
    $cpuText = ''
    if ($null -ne $cpuPercent) { $cpuText = '{0:F2}' -f $cpuPercent }
    $line = '{0:s},{1:F2},{2},{3:F2},{4:F2},{5},{6},{7:F2},{8}' -f `
        $now, $elapsedMinutes, $current.Id, $ws, $private, $handles, $threads, $cpuSeconds, $cpuText
    Add-Content -LiteralPath $csvPath -Value $line -Encoding ASCII
    $samples++
    Write-Host ('  {0:HH:mm:ss}  {1,7:F1} min  WS {2,6:F2} MiB  private {3,5:F2} MiB  handles {4,4}  threads {5,2}  cpu {6}%' -f `
        $now, $elapsedMinutes, $ws, $private, $handles, $threads, $(if ($cpuText) { $cpuText } else { '--' }))

    if ($now -ge $deadline) { break }
    $nextSample = $nextSample.AddSeconds($IntervalSeconds)
    if ($nextSample -le $now) { $nextSample = $now.AddSeconds($IntervalSeconds) }
    $target = $nextSample
    if ($target -gt $deadline) { $target = $deadline }
    $sleepMs = [int][math]::Max(0, ($target - (Get-Date)).TotalMilliseconds)
    if ($sleepMs -gt 0) { Start-Sleep -Milliseconds $sleepMs }
}

$endedAt = Get-Date
if (-not $unexpectedExit) {
    if ($KeepRunning) {
        Write-Host "Leaving PID $($process.Id) running (-KeepRunning)."
    } else {
        $current = Get-Process -Id $process.Id -ErrorAction SilentlyContinue
        if (-not $current) {
            Write-Host "FAIL: process exited before the graceful-close step." -ForegroundColor Red
            $failed = $true
            $closedGracefully = $false
        } elseif (-not [KelvSoak.Native]::RequestClose()) {
            $closeError = [KelvSoak.Native]::LastError
            $hint = ''
            if ($closeError -eq 5) {
                $hint = ' (access denied: the tray is elevated; run this script from an elevated PowerShell)'
            }
            Write-Host "FAIL: could not request a graceful close (Win32 error $closeError$hint)." -ForegroundColor Red
            $failed = $true
            $closedGracefully = $false
        } else {
            $closeDeadline = (Get-Date).AddSeconds(15)
            while ((Get-Date) -lt $closeDeadline) {
                if (-not (Get-Process -Id $process.Id -ErrorAction SilentlyContinue)) { break }
                Start-Sleep -Milliseconds 200
            }
            if (Get-Process -Id $process.Id -ErrorAction SilentlyContinue) {
                Write-Host "FAIL: process did not exit within 15 s of WM_CLOSE; worker join/clean shutdown may not have completed." -ForegroundColor Red
                $failed = $true
                $closedGracefully = $false
            } else {
                $closedGracefully = $true
                try {
                    [void]$process.WaitForExit(1000)
                    $process.Refresh()
                    $exitCode = $process.ExitCode
                } catch {
                    $exitCode = $null
                }
                if ($null -ne $exitCode -and $exitCode -ne 0) {
                    Write-Host "FAIL: process exited with code $exitCode." -ForegroundColor Red
                    $failed = $true
                }
            }
        }
    }
}

$newCrashLines = @()
if (Test-Path -LiteralPath $crashLog) {
    $allCrashLines = @(Get-Content -Path $crashLog -ErrorAction SilentlyContinue)
    if ($allCrashLines.Count -gt $crashCountBefore) {
        $newCrashLines = @($allCrashLines | Select-Object -Skip $crashCountBefore)
    }
}
if ($newCrashLines.Count -gt 0) {
    Write-Host "FAIL: crash.log gained entries during the soak:" -ForegroundColor Red
    $newCrashLines | ForEach-Object { Write-Host "  $_" }
    $failed = $true
}

function Get-Stats($Values) {
    if ($Values.Count -eq 0) {
        return [pscustomobject]@{ Min = $null; Max = $null; Avg = $null }
    }
    $sum = 0.0
    $min = [double]::PositiveInfinity
    $max = [double]::NegativeInfinity
    foreach ($value in $Values) {
        $sum += $value
        if ($value -lt $min) { $min = $value }
        if ($value -gt $max) { $max = $value }
    }
    return [pscustomobject]@{ Min = $min; Max = $max; Avg = $sum / $Values.Count }
}

$wsStats = Get-Stats $wsList
$privateStats = Get-Stats $privateList
$handleStats = Get-Stats $handleList
$cpuStats = Get-Stats $cpuPctList
$status = if ($failed) { 'FAIL' } else { 'PASS' }

function Format-Stat($Stat, [string]$Format) {
    if ($null -eq $Stat.Avg) { return 'n/a' }
    return ("min {0} / avg {1} / max {2}" -f ($Format -f $Stat.Min), ($Format -f $Stat.Avg), ($Format -f $Stat.Max))
}

$summaryLines = @(
    "KELV LM360 soak: $status",
    "exe:            $(if ($NoLaunch) { '(monitored existing process)' } else { $Exe })",
    "pid:            $($process.Id)",
    "started:        $($startedAt.ToString('yyyy-MM-dd HH:mm:ss'))",
    "ended:          $($endedAt.ToString('yyyy-MM-dd HH:mm:ss'))",
    "duration:       $([math]::Round(($endedAt - $startedAt).TotalMinutes, 2)) min",
    "samples:        $samples",
    "working set:    $(Format-Stat $wsStats '{0:F2}') MiB",
    "private memory: $(Format-Stat $privateStats '{0:F2}') MiB",
    "handles:        $(Format-Stat $handleStats '{0:F0}')",
    "cpu percent:    $(Format-Stat $cpuStats '{0:F2}') % of one core (sample deltas)",
    "graceful close: $(if ($null -eq $closedGracefully) { 'not attempted' } else { $closedGracefully })",
    "exit code:      $(if ($null -eq $exitCode) { 'unknown' } else { $exitCode })",
    "crash.log new:  $($newCrashLines.Count) line(s)",
    "csv:            $csvPath"
)
Set-Content -LiteralPath $summaryPath -Value $summaryLines -Encoding ASCII
if (-not $NoLaunch) {
    Remove-Item -LiteralPath $launchOut, $launchErr -ErrorAction SilentlyContinue
    if ((Test-Path -LiteralPath $launchDir) -and
        (@(Get-ChildItem -LiteralPath $launchDir -Force -ErrorAction SilentlyContinue).Count -eq 0)) {
        Remove-Item -LiteralPath $launchDir -Force -ErrorAction SilentlyContinue
    }
}
Write-Host ""
$summaryLines | ForEach-Object { Write-Host $_ }
Write-Host "summary:       $summaryPath"
if ($failed) { exit 1 }
exit 0
