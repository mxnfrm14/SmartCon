<#
.SYNOPSIS
  Sample RAM and CPU of an application and ALL of its descendant processes
  (e.g. PyInstaller bootloader + Python child, or Tauri + msedgewebview2 children).

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File tools\measure-process.ps1 -Name SmartCon -Seconds 120 -Label idle-hidden
  Writes a CSV of every sample to build_desktop\measurements\ and prints a summary.
#>
param(
    [Parameter(Mandatory)] [string] $Name,      # process name of the root executable, without .exe
    [int] $Seconds = 120,
    [int] $IntervalSeconds = 2,
    [string] $Label = 'sample',
    [string] $OutDir = ''
)
$ErrorActionPreference = 'Stop'
# $PSScriptRoot is empty inside param() defaults on Windows PowerShell 5.1.
if (-not $OutDir) { $OutDir = Join-Path (Split-Path -Parent $PSScriptRoot) 'build_desktop\measurements' }

function Get-Tree([int[]] $roots) {
    $all = Get-CimInstance Win32_Process | Select-Object ProcessId, ParentProcessId
    $ids = [System.Collections.Generic.HashSet[int]]::new()
    $queue = [System.Collections.Generic.Queue[int]]::new()
    foreach ($r in $roots) { [void]$ids.Add($r); $queue.Enqueue($r) }
    while ($queue.Count) {
        $p = $queue.Dequeue()
        foreach ($c in $all | Where-Object ParentProcessId -eq $p) {
            if ($ids.Add([int]$c.ProcessId)) { $queue.Enqueue([int]$c.ProcessId) }
        }
    }
    return [int[]]$ids
}

$roots = @(Get-Process -Name $Name -ErrorAction SilentlyContinue | ForEach-Object Id)
if (-not $roots) { throw "No running process named '$Name'." }
# Keep only top-level instances (a PyInstaller onefile child has the same name as its parent).
$rootSet = @($roots | Where-Object { (Get-CimInstance Win32_Process -Filter "ProcessId=$_").ParentProcessId -notin $roots })
$cores = [Environment]::ProcessorCount
New-Item -ItemType Directory -Force $OutDir | Out-Null
$csv = Join-Path $OutDir ("{0:yyyyMMdd-HHmmss}-{1}-{2}.csv" -f (Get-Date), $Name, $Label)

$prevCpu = @{}; $prevTime = Get-Date
$rows = [System.Collections.Generic.List[object]]::new()
$end = (Get-Date).AddSeconds($Seconds)
while ((Get-Date) -lt $end) {
    $now = Get-Date
    $procs = Get-Process -Id (Get-Tree $rootSet) -ErrorAction SilentlyContinue
    $elapsed = ($now - $prevTime).TotalSeconds
    $cpuDelta = 0.0
    foreach ($p in $procs) {
        $t = $p.TotalProcessorTime.TotalSeconds
        if ($prevCpu.ContainsKey($p.Id)) { $cpuDelta += $t - $prevCpu[$p.Id] }
        $prevCpu[$p.Id] = $t
    }
    $rows.Add([pscustomobject]@{
            Time          = $now.ToString('s')
            Processes     = @($procs).Count
            WorkingSetMB  = [math]::Round(($procs | Measure-Object WorkingSet64 -Sum).Sum / 1MB, 1)
            PrivateMB     = [math]::Round(($procs | Measure-Object PrivateMemorySize64 -Sum).Sum / 1MB, 1)
            CpuPercent    = if ($elapsed -gt 0) { [math]::Round(100 * $cpuDelta / $elapsed / $cores, 2) } else { 0 }
            Threads       = ($procs | ForEach-Object { $_.Threads.Count } | Measure-Object -Sum).Sum
            Handles       = ($procs | Measure-Object HandleCount -Sum).Sum
        })
    $prevTime = $now
    Start-Sleep -Seconds $IntervalSeconds
}
$rows = $rows | Select-Object -Skip 1   # first row has no CPU delta
$rows | Export-Csv -NoTypeInformation -Encoding UTF8 $csv

function Stat($prop) {
    $m = $rows | Measure-Object $prop -Average -Minimum -Maximum
    '{0,-13} avg {1,8:N2}  min {2,8:N2}  max {3,8:N2}' -f $prop, $m.Average, $m.Minimum, $m.Maximum
}
"Label: $Label   Root: $Name ($($rootSet -join ','))   Samples: $($rows.Count) x ${IntervalSeconds}s   Cores: $cores"
"Processes in tree: " + (($rows | ForEach-Object Processes | Sort-Object -Unique) -join '/')
Stat WorkingSetMB; Stat PrivateMB; Stat CpuPercent; Stat Threads; Stat Handles
"CSV: $csv"
