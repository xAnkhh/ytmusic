# Sample an existing player without changing its playback state or opening an account.
[CmdletBinding()]
param(
    [ValidateSet("Idle","Playing","Browsing","Extended","Startup")]
    [string]$Scenario = "Idle",
    [ValidateRange(1,86400)][int]$Seconds = 30,
    [int]$ProcessId = 0,
    [double]$MaxPrivateMiB = [double]::PositiveInfinity,
    [double]$MaxCpuPercent = [double]::PositiveInfinity
)
$ErrorActionPreference = "Stop"
if ($ProcessId) {
    $player = Get-Process -Id $ProcessId
} else {
    $players = @(Get-Process -Name ytmusic -ErrorAction SilentlyContinue)
    if ($players.Count -ne 1) { throw "Expected one running player. Use -ProcessId to choose an instance." }
    $player = $players[0]
}
try {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $initialCpu = $player.TotalProcessorTime.TotalSeconds
    $initialBytes = $player.PrivateMemorySize64
    $maxBytes = $initialBytes
    $maxWorking = $player.WorkingSet64
    $ready = $null
    do {
        $player.Refresh()
        if ($player.HasExited) { throw "The process exited during the sample." }
        if ($Scenario -eq "Startup" -and $null -eq $ready -and $player.MainWindowHandle -ne 0) {
            $ready = [math]::Round(((Get-Date) - $player.StartTime).TotalMilliseconds)
        }
        $maxBytes = [math]::Max($maxBytes, $player.PrivateMemorySize64)
        $maxWorking = [math]::Max($maxWorking, $player.WorkingSet64)
        if ($timer.Elapsed.TotalSeconds -ge $Seconds) { break }
        Start-Sleep -Milliseconds $(if ($Scenario -eq "Startup") { 100 } else { 500 })
    } while ($true)
    $cpu = 100 * ($player.TotalProcessorTime.TotalSeconds - $initialCpu) / $timer.Elapsed.TotalSeconds
    $peak = $maxBytes / 1MB
    [pscustomobject]@{
        Scenario = $Scenario
        Seconds = [math]::Round($timer.Elapsed.TotalSeconds,2)
        WindowFirstObservedMs = $ready
        PeakPrivateMiB = [math]::Round($peak,2)
        PeakWorkingSetMiB = [math]::Round($maxWorking / 1MB,2)
        PrivateChangeMiB = [math]::Round(($player.PrivateMemorySize64 - $initialBytes) / 1MB,2)
        CpuPercentOfOneCore = [math]::Round($cpu,2)
    }
    if ($peak -gt $MaxPrivateMiB -or $cpu -gt $MaxCpuPercent) { throw "Performance baseline exceeded for $Scenario." }
} finally {
    $player.Dispose()
}
