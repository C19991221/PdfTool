param(
    [Parameter(Mandatory=$true)][string]$Exe,
    [int]$Runs = 8,
    [string]$Label = 'app',
    [string]$OutFile = '',
    [switch]$UseMarker
)
$marker = Join-Path $env:TEMP "pdftool_startup_marker.txt"
$results = @()
for ($i = -1; $i -lt $Runs; $i++) {
    if ($UseMarker) {
        $env:PDFTOOL_STARTUP_FILE = $marker
        if (Test-Path $marker) { Remove-Item $marker -Force }
    }
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $p = Start-Process -FilePath $Exe -PassThru
    $handleMs = $null; $titleMs = $null; $ok = $false
    while ($sw.ElapsedMilliseconds -lt 30000) {
        $p.Refresh()
        if ($p.HasExited) { break }
        if ($p.MainWindowHandle -ne 0) {
            if ($null -eq $handleMs) { $handleMs = [math]::Round($sw.Elapsed.TotalMilliseconds, 1) }
            if ($p.MainWindowTitle -ne '') { $titleMs = [math]::Round($sw.Elapsed.TotalMilliseconds, 1); $ok = $true; break }
        }
        [System.Threading.Thread]::SpinWait(500)
    }
    $sw.Stop()
    $markerMs = $null
    if ($UseMarker -and (Test-Path $marker)) {
        $txt = (Get-Content $marker -Raw).Trim()
        if ($txt -match 'first_frame_ms=([0-9.]+)') { $markerMs = [double]$Matches[1] }
    }
    $ws = 0; $priv = 0; $threads = 0; $ws2 = 0; $priv2 = 0; $threads2 = 0
    $title = ''
    try {
        $p.Refresh()
        $ws = [math]::Round($p.WorkingSet64 / 1MB, 1)
        $priv = [math]::Round($p.PrivateMemorySize64 / 1MB, 1)
        $threads = $p.Threads.Count
        $title = $p.MainWindowTitle
        Start-Sleep -Milliseconds 800
        $p.Refresh()
        $ws2 = [math]::Round($p.WorkingSet64 / 1MB, 1)
        $priv2 = [math]::Round($p.PrivateMemorySize64 / 1MB, 1)
        $threads2 = $p.Threads.Count
    } catch {}
    if (-not $p.HasExited) {
        $null = $p.CloseMainWindow()
        if (-not $p.WaitForExit(5000)) { try { $p.Kill() } catch {}; $p.WaitForExit(3000) | Out-Null }
    }
    if ($i -ge 0) {
        $results += [pscustomobject]@{ run = $i + 1; handle_ms = $handleMs; title_ms = $titleMs; ok = $ok; marker_ms = $markerMs; ws_mb = $ws; private_mb = $priv; threads = $threads; ws_mb_settled = $ws2; private_mb_settled = $priv2; threads_settled = $threads2; title = $title }
    }
    Start-Sleep -Milliseconds 700
}
"=== $Label ==="
$results | ForEach-Object { "run=$($_.run) handle_ms=$($_.handle_ms) title_ms=$($_.title_ms) ok=$($_.ok) marker_ms=$($_.marker_ms) ws=$($_.ws_mb)->$($_.ws_mb_settled)MB private=$($_.private_mb)->$($_.private_mb_settled)MB threads=$($_.threads)->$($_.threads_settled) title=[$($_.title)]" }
$good = @($results | Where-Object { $_.ok })
$sorted = @($good | Sort-Object title_ms)
$n = $sorted.Count
if ($n -gt 0) {
    $median = $sorted[[math]::Floor($n / 2)].title_ms
    $mean = [math]::Round(($sorted | Measure-Object title_ms -Average).Average, 1)
    "summary $Label n=$n title_median_ms=$median title_mean_ms=$mean title_min_ms=$($sorted[0].title_ms) title_max_ms=$($sorted[-1].title_ms)"
    $sortedH = @($good | Sort-Object handle_ms)
    "summary $Label handle_median_ms=$($sortedH[[math]::Floor($n / 2)].handle_ms)"
}
if ($OutFile) { $results | ConvertTo-Json -Depth 3 | Set-Content -Path $OutFile -Encoding UTF8 }
