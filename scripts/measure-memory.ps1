<#
.SYNOPSIS
Measures how much memory Aktar uses in the tray, with its whole WebView2
process tree, in a few fixed states (docs/memory-usage.md).

.DESCRIPTION
Each run starts the given aktar.exe with --autostart (the sign-in launch:
nothing opens), then samples:

  idle            -StartSettle seconds after launch, nothing opened
  panel           the tray panel opened once (`aktar.exe --panel`, a second
                  launch handing over to the running copy) and closed with
                  WM_CLOSE (Alt+F4, which hides it), -Settle seconds later
  panel-late      the same, -LateSettle seconds after closing (0 skips it)
  windows         Settings and then the Library opened (aktar://settings,
                  aktar://library) and closed, -Settle seconds later
  windows-late    the same, -LateSettle seconds after closing

and the time from asking for each window until it's visible. Memory is
summed over aktar.exe and every process under it (WebView2's browser,
GPU, utility and renderer processes): private bytes (commit), working set
(shared pages counted in each process) and private working set (what Task
Manager shows as Memory).

Run it in the signed-in user's desktop session (not over SSH: session 0
has no desktop). Don't run another copy of the same build meanwhile. A
build with its own identifier (--config with "identifier" set) keeps the
installed app's data and single-instance lock out of it.

.EXAMPLE
pwsh scripts/measure-memory.ps1 -Exe .\src-tauri\target\release\aktar.exe -Label main -Runs 3 -Out mem.csv

.EXAMPLE
# With environment variables for the app (and so for WebView2):
pwsh scripts/measure-memory.ps1 -Exe aktar.exe -Label args -AppEnv 'WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--in-process-gpu'
#>
param(
    [Parameter(Mandatory = $true)][string]$Exe,
    [string]$Label = 'aktar',
    [int]$Runs = 3,
    [int]$StartSettle = 30,
    [int]$Settle = 20,
    [int]$LateSettle = 315,
    [int]$OpenFor = 3,
    # NAME=VALUE pairs separated by ';', set for the app only.
    [string]$AppEnv = '',
    [string]$Out = ''
)
$ErrorActionPreference = 'Stop'
$Exe = (Resolve-Path $Exe).Path
# Decimal points in the output and the CSV whatever the system's format.
[Threading.Thread]::CurrentThread.CurrentCulture = [Globalization.CultureInfo]::InvariantCulture

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
public static class AktarWindows {
    delegate bool EnumProc(IntPtr hwnd, IntPtr param);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc proc, IntPtr param);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr hwnd, StringBuilder text, int max);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hwnd, uint msg, IntPtr w, IntPtr l);
    // Visible top-level windows of one process, as "hwnd|title".
    public static List<string> Visible(uint pid) {
        var found = new List<string>();
        EnumWindows((hwnd, _) => {
            uint owner;
            GetWindowThreadProcessId(hwnd, out owner);
            if (owner == pid && IsWindowVisible(hwnd)) {
                var text = new StringBuilder(256);
                GetWindowText(hwnd, text, 256);
                if (text.Length > 0) found.Add(hwnd.ToInt64() + "|" + text);
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }
}
'@

function Tree([int]$root) {
    $all = Get-CimInstance Win32_Process -Property ProcessId, ParentProcessId
    $ids = New-Object System.Collections.Generic.List[int]
    $ids.Add($root)
    for ($i = 0; $i -lt $ids.Count; $i++) {
        foreach ($p in $all) {
            if ($p.ParentProcessId -eq $ids[$i] -and $ids -notcontains [int]$p.ProcessId) { $ids.Add([int]$p.ProcessId) }
        }
    }
    # As one list, also when it's only aktar.exe.
    , $ids.ToArray()
}

function Sample([int]$root) {
    $ids = Tree $root
    $private = 0; $ws = 0; $n = 0
    foreach ($id in $ids) {
        $p = Get-Process -Id $id -ErrorAction SilentlyContinue
        if ($p) { $private += $p.PrivateMemorySize64; $ws += $p.WorkingSet64; $n++ }
    }
    $wsPrivate = 0
    $perf = Get-CimInstance Win32_PerfRawData_PerfProc_Process -Property IDProcess, WorkingSetPrivate
    foreach ($row in $perf) { if ($ids -contains [int]$row.IDProcess) { $wsPrivate += [double]$row.WorkingSetPrivate } }
    [pscustomobject]@{ n = $n; private = $private / 1MB; ws = $ws / 1MB; wsPrivate = $wsPrivate / 1MB }
}

function StopTree([int]$root) {
    $ids = Tree $root
    foreach ($id in $ids) { Stop-Process -Id $id -Force -ErrorAction SilentlyContinue }
    # WebView2 children go when their browser process does.
    for ($t = 0; $t -lt 50; $t++) {
        if (-not ($ids | Where-Object { Get-Process -Id $_ -ErrorAction SilentlyContinue })) { break }
        Start-Sleep -Milliseconds 200
    }
}

# Starts `aktar.exe <argument>` and waits until a new visible window of the
# running copy appears; returns @(milliseconds, hwnd) or @(-1, 0).
function OpenWindow([int]$root, [string]$argument, [int]$timeout = 15000) {
    $before = [AktarWindows]::Visible($root)
    $clock = [Diagnostics.Stopwatch]::StartNew()
    Start-Process -FilePath $Exe -ArgumentList $argument | Out-Null
    while ($clock.ElapsedMilliseconds -lt $timeout) {
        $new = [AktarWindows]::Visible($root) | Where-Object { $before -notcontains $_ }
        if ($new) { return @($clock.ElapsedMilliseconds, [int64](@($new)[0].Split('|')[0])) }
        Start-Sleep -Milliseconds 10
    }
    @(-1, 0)
}

function CloseWindow([int64]$hwnd) {
    # WM_CLOSE, like Alt+F4: Settings and the Library close, the panel hides.
    [void][AktarWindows]::PostMessage([IntPtr]$hwnd, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)
}

$rows = New-Object System.Collections.Generic.List[object]
function Record($run, $state, $sample, $latency) {
    $row = [pscustomobject]@{
        label = $Label; run = $run; state = $state; processes = $sample.n
        private_mb = [math]::Round($sample.private, 1); ws_mb = [math]::Round($sample.ws, 1)
        ws_private_mb = [math]::Round($sample.wsPrivate, 1); latency_ms = $latency
    }
    $rows.Add($row)
    Write-Host ('{0} run {1} {2,-13} procs={3} private={4} MB ws={5} MB wsPrivate={6} MB {7}' -f $Label, $run, $state, $row.processes, $row.private_mb, $row.ws_mb, $row.ws_private_mb, $(if ($latency -ne '') { "latency=$latency ms" }))
}

# Set for the app's launches, put back at the end.
$saved = @{}
foreach ($pair in ($AppEnv -split ';' | Where-Object { $_ })) {
    $name, $value = $pair -split '=', 2
    $saved[$name] = [Environment]::GetEnvironmentVariable($name)
    Set-Item -Path "Env:$name" -Value $value
}

# Nothing of this build may be running.
Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $Exe } | ForEach-Object { StopTree $_.Id }

for ($run = 1; $run -le $Runs; $run++) {
    # Stopped at the end of each run, even when sampling failed.
    trap { if ($root) { StopTree $root }; break }
    $process = Start-Process -FilePath $Exe -ArgumentList '--autostart' -PassThru
    $root = $process.Id
    Start-Sleep -Seconds $StartSettle
    Record $run 'idle' (Sample $root) ''

    $latency, $hwnd = OpenWindow $root '--panel'
    Start-Sleep -Seconds $OpenFor
    if ($hwnd) { CloseWindow $hwnd }
    Start-Sleep -Seconds $Settle
    Record $run 'panel' (Sample $root) $latency
    if ($LateSettle -gt $Settle) {
        Start-Sleep -Seconds ($LateSettle - $Settle)
        Record $run 'panel-late' (Sample $root) ''
        # Opening it again after that (after its window was released, if
        # the build does that).
        $latency, $hwnd = OpenWindow $root '--panel'
        Start-Sleep -Seconds $OpenFor
        if ($hwnd) { CloseWindow $hwnd }
        Record $run 'panel-reopen' (Sample $root) $latency
    }

    $settingsLatency, $hwnd = OpenWindow $root 'aktar://settings'
    Start-Sleep -Seconds $OpenFor
    if ($hwnd) { CloseWindow $hwnd }
    Start-Sleep -Seconds 1
    $libraryLatency, $hwnd = OpenWindow $root 'aktar://library'
    Start-Sleep -Seconds $OpenFor
    if ($hwnd) { CloseWindow $hwnd }
    Start-Sleep -Seconds $Settle
    Record $run 'windows' (Sample $root) "$settingsLatency/$libraryLatency"
    if ($LateSettle -gt $Settle) {
        Start-Sleep -Seconds ($LateSettle - $Settle)
        Record $run 'windows-late' (Sample $root) ''
    }
    StopTree $root
    Start-Sleep -Seconds 3
}

foreach ($name in $saved.Keys) {
    if ($null -eq $saved[$name]) { Remove-Item -Path "Env:$name" -ErrorAction SilentlyContinue } else { Set-Item -Path "Env:$name" -Value $saved[$name] }
}

# Medians per state.
Write-Host ''
Write-Host "median of $Runs runs, $Label"
foreach ($group in ($rows | Group-Object state)) {
    $median = { param($values) $sorted = @($values | Sort-Object); $sorted[[int][math]::Floor(($sorted.Count - 1) / 2)] }
    Write-Host ('  {0,-13} procs={1} private={2} MB ws={3} MB wsPrivate={4} MB' -f $group.Name,
        (& $median ($group.Group | ForEach-Object processes)), (& $median ($group.Group | ForEach-Object private_mb)),
        (& $median ($group.Group | ForEach-Object ws_mb)), (& $median ($group.Group | ForEach-Object ws_private_mb)))
}
if ($Out) {
    $exists = Test-Path $Out
    $rows | Export-Csv -Path $Out -NoTypeInformation -Append:$exists
}
