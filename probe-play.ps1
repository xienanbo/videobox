param([int]$Root = 38944, [int]$Seconds = 240, [int]$Interval = 20)

$ErrorActionPreference = 'SilentlyContinue'
$cores = [int](Get-CimInstance Win32_ComputerSystem).NumberOfLogicalProcessors

function Get-Tree([int]$root) {
    $all = Get-CimInstance Win32_Process -Filter "Name='videobox.exe' OR Name='msedgewebview2.exe'"
    $by = @{}
    foreach ($q in $all) {
        $pp = [int]$q.ParentProcessId
        if (-not $by.ContainsKey($pp)) { $by[$pp] = @() }
        $by[$pp] += $q
    }
    $out = @()
    $queue = New-Object System.Collections.Queue
    $queue.Enqueue($root)
    while ($queue.Count -gt 0) {
        $c = [int]$queue.Dequeue()
        if ($by.ContainsKey($c)) {
            foreach ($x in $by[$c]) {
                $out += $x
                $queue.Enqueue([int]$x.ProcessId)
            }
        }
    }
    return $out
}

function Classify($name, $cl) {
    if ($name -eq 'videobox.exe') { return 'app' }
    $raw = ''
    if ($cl -match '--type=([^\s]+)') { $raw = $matches[1] }
    $sub = ''
    if ($cl -match '--utility-sub-type=([^\s]+)') { $sub = $matches[1] }
    if ($raw -eq 'gpu-process') { return 'GPU' }
    if ($raw -eq 'renderer') { return 'renderer' }
    if ($raw -eq 'utility') {
        if ($sub -match 'NetworkService') { return 'network' }
        if ($sub -match 'AudioService') { return 'audio' }
        if ($sub -match 'MediaService|media') { return 'media' }
        return 'utility'
    }
    return 'other'
}

$prevCpu = @{}
$samples = @()
$start = Get-Date
$iterations = [int]($Seconds / $Interval)

for ($i = 0; $i -le $iterations; $i++) {
    $tree = Get-Tree $Root
    $procs = @()
    $rp = Get-Process -Id $Root -ErrorAction SilentlyContinue
    if ($rp) { $procs += [pscustomobject]@{ Pid = $Root; Name = 'videobox.exe'; Cl = '' } }
    foreach ($x in $tree) { $procs += [pscustomobject]@{ Pid = [int]$x.ProcessId; Name = $x.Name; Cl = [string]$x.CommandLine } }

    $sumP = 0.0; $sumW = 0.0; $n = 0
    $byType = @{}
    $cpuNow = @{}
    foreach ($p in $procs) {
        $pr = Get-Process -Id $p.Pid -ErrorAction SilentlyContinue
        if (-not $pr) { continue }
        $t = Classify $p.Name $p.Cl
        if (-not $byType.ContainsKey($t)) { $byType[$t] = 0.0 }
        $byType[$t] += $pr.PrivateMemorySize64
        $sumP += $pr.PrivateMemorySize64
        $sumW += $pr.WorkingSet64
        $cpuNow[$p.Pid] = [double]$pr.CPU
        $n++
    }

    $cpuDelta = 0.0
    if ($i -gt 0) {
        foreach ($pid in $cpuNow.Keys) {
            $old = 0.0
            if ($prevCpu.ContainsKey($pid)) { $old = $prevCpu[$pid] }
            $d = $cpuNow[$pid] - $old
            if ($d -gt 0) { $cpuDelta += $d }
        }
    }
    $prevCpu = $cpuNow

    $freeMB = [math]::Round((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1KB)
    $row = [pscustomobject]@{
        T = $i * $Interval
        Procs = $n
        PrivMB = [math]::Round($sumP / 1MB)
        WSMB = [math]::Round($sumW / 1MB)
        FreeMB = $freeMB
        CpuPct = if ($i -gt 0) { [math]::Round($cpuDelta / $Interval / $cores * 100, 2) } else { 0 }
        MediaMB = [math]::Round(($byType['media'] + 0) / 1MB)
        GpuMB = [math]::Round(($byType['GPU'] + 0) / 1MB)
        RenderMB = [math]::Round(($byType['renderer'] + 0) / 1MB)
    }
    $samples += $row
    Write-Output ("{0,4}s procs={1,2} priv={2,5}MB ws={3,5}MB free={4,5}MB cpu={5,5}% render={6,5}MB media={7,4}MB gpu={8,4}MB" -f $row.T, $row.Procs, $row.PrivMB, $row.WSMB, $row.FreeMB, $row.CpuPct, $row.RenderMB, $row.MediaMB, $row.GpuMB)
    if ($i -lt $iterations) { Start-Sleep -Seconds $Interval }
}

$first = $samples[0]
$last = $samples[$samples.Count - 1]
$mins = ($last.T - $first.T) / 60.0
Write-Output ""
Write-Output ("growth: priv {0}MB over {1}min = {2}MB/min" -f ($last.PrivMB - $first.PrivMB), $mins, [math]::Round(($last.PrivMB - $first.PrivMB) / $mins, 1))
$avg = ($samples | Where-Object { $_.T -gt 0 } | Measure-Object CpuPct -Average).Average
Write-Output ("avg cpu: {0}% of {1} logical cores" -f [math]::Round($avg, 2), $cores)
