# Run only on a trusted local build in a clean, unregistered folder.
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Directory,
    [ValidateRange(1, 30)]
    [int]$Rounds = 3
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath $Directory).Path
$exe = Join-Path $root 'plume.exe'
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
    throw 'Pass the extracted PlumeVR folder containing plume.exe.'
}

& $exe verify | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'Runtime integrity check failed.' }
$status = & $exe status | ConvertFrom-Json
if ($LASTEXITCODE -ne 0 -or -not $status.installed -or $status.registered -or $status.running) {
    throw 'This measurement requires a clean unregistered package with SteamVR stopped.'
}

for ($i = 1; $i -le $Rounds; $i++) {
    $p = Start-Process -FilePath $exe -WorkingDirectory $root -ArgumentList 'check-ui' -WindowStyle Hidden -PassThru
    try {
        Start-Sleep -Milliseconds 1700
        $p.Refresh()
        if ($p.HasExited) { throw 'The hidden panel exited during warm-up.' }
        $cpu = $p.TotalProcessorTime
        $elapsed = [Diagnostics.Stopwatch]::StartNew()
        $working = $p.WorkingSet64
        $privateBytes = $p.PrivateMemorySize64
        $handles = $p.HandleCount
        Start-Sleep -Milliseconds 3950
        $p.Refresh()
        if ($p.HasExited) { throw 'The hidden panel exited before the second sample.' }
        $cpuUsed = ($p.TotalProcessorTime - $cpu).TotalMilliseconds
        $elapsed.Stop()
        $rss = ($working + $p.WorkingSet64) / 2 / 1MB
        $committed = ($privateBytes + $p.PrivateMemorySize64) / 2 / 1MB
        if (-not $p.WaitForExit(9500) -or $p.ExitCode -ne 0) { throw 'Panel diagnostic failed.' }
        [pscustomobject]@{
            round = $i
            rss_MiB = $rss
            private_MiB = $committed
            idle_cpu_ms = $cpuUsed
            wall_s = $elapsed.Elapsed.TotalSeconds
            handles = $handles
            exitcode = $p.ExitCode
        }
    } finally {
        $p.Dispose()
    }
}
