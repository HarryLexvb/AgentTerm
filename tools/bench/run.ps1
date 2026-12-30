<#
 Reproducible black-box resource comparison of two AgentTerm executables on synthetic Codex histories (isolated
 AGENTTERM_HOME, fictional text, nothing real is read or written). It measures AgentTerm's own process only (never
 Windows Terminal or agents): CLI timings, plus the TUI driven through ConPTY by tools/ptyprobe (--bench).
 Usage: powershell -File tools\bench\run.ps1 -Old <v0.5.6 exe> -New <v0.5.7 exe> [-Sizes 1000,10000,100000]
#>
param([string]$Old, [string]$New, [int[]]$Sizes = @(1000, 10000), [string]$Probe = '')
$ErrorActionPreference = 'Stop'
$root = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
if (-not $Probe) { $Probe = Join-Path $root 'tools\ptyprobe\target\release\ptyprobe.exe' }
function Ms($sb) { [math]::Round((Measure-Command $sb).TotalMilliseconds) }
function Median($a) { $s = @($a | Sort-Object); $s[[int][math]::Floor($s.Count / 2)] }
$cores = [Environment]::ProcessorCount
$rows = @()
foreach ($n in $Sizes) {
  $home_ = Join-Path $env:TEMP "agentterm-bench-$n"
  if (-not (Test-Path "$home_\config.toml")) {
    Remove-Item $home_ -Recurse -Force -ErrorAction SilentlyContinue
    $sw = [Diagnostics.Stopwatch]::StartNew(); python "$PSScriptRoot\gen.py" $n $home_ | Out-Null; "generated $n sessions in $([int]$sw.Elapsed.TotalSeconds) s"
  }
  foreach ($label in 'old', 'new') {
    $exe = if ($label -eq 'old') { $Old } else { $New }
    $env:AGENTTERM_HOME = $home_
    $r = [ordered]@{ sessions = $n; build = $label; exe_kb = [int]((Get-Item $exe).Length / 1KB) }
    # Same OS file-cache state for both builds: read every history file once before the timed runs.
    Get-ChildItem $home_ -Recurse -File | ForEach-Object { [void][IO.File]::ReadAllBytes($_.FullName) }
    Remove-Item "$home_\data" -Recurse -Force -ErrorAction SilentlyContinue
    $r.cli_cold_ms = Ms { & $exe codex --plain --limit 1 | Out-Null }
    $r.cli_warm_ms = Median (1..3 | ForEach-Object { Ms { & $exe codex --plain --limit 1 | Out-Null } })
    $r.search_ms = Median (1..5 | ForEach-Object { Ms { & $exe search "zebra$($n - 7)" --limit 20 | Out-Null } })
    $r.plan_ms = Ms { & $exe delete-history --all-of codex | Out-Null }
    # TUI, warm index: startup to count shown, 200-key navigation, then idle sampling of AgentTerm's own process.
    $out = "$env:TEMP\bench-out-$label.txt"; Remove-Item $out -ErrorAction SilentlyContinue
    $p = Start-Process $Probe -ArgumentList @("`"$exe`"", '--bench', "`"$home_`"", '--expect', $n, '--hold', 16) -RedirectStandardOutput $out -PassThru -WindowStyle Hidden
    $pidv = 0; $t0 = Get-Date
    while (((Get-Date) - $t0).TotalSeconds -lt 180) { $m = Select-String -Path $out -Pattern '^PID (\d+)' -ErrorAction SilentlyContinue; if ($m -and (Select-String -Path $out -Pattern 'NAV_MS' -ErrorAction SilentlyContinue)) { $pidv = [int]$m.Matches[0].Groups[1].Value; break }; Start-Sleep -Milliseconds 300 }
    if ($pidv) {
      Start-Sleep -Seconds 3
      $a = Get-Process -Id $pidv; $c0 = $a.TotalProcessorTime.TotalSeconds; Start-Sleep -Seconds 8; $b = Get-Process -Id $pidv
      $r.idle_cpu_pct = [math]::Round(($b.TotalProcessorTime.TotalSeconds - $c0) / 8 / $cores * 100, 3)
      $r.idle_ws_mb = [math]::Round($b.WorkingSet64 / 1MB, 1); $r.idle_private_mb = [math]::Round($b.PrivateMemorySize64 / 1MB, 1)
      $r.peak_ws_mb = [math]::Round($b.PeakWorkingSet64 / 1MB, 1); $r.threads = $b.Threads.Count
    }
    $p.WaitForExit(60000) | Out-Null
    $txt = Get-Content $out -Raw
    $r.tui_ready_ms = if ($txt -match 'READY_MS (\d+) ok=(\w+)') { "$($Matches[1])$(if ($Matches[2] -ne 'true') { '(!)' })" } else { '?' }
    $r.nav200_ms = if ($txt -match 'NAV_MS (\d+) ok=(\w+)') { "$($Matches[1])$(if ($Matches[2] -ne 'true') { '(!)' })" } else { '?' }
    # TUI cold start (no index): the first run builds it.
    Remove-Item "$home_\data" -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item $out -ErrorAction SilentlyContinue
    & $Probe $exe --bench $home_ --expect $n | Out-File $out -Encoding ascii
    $r.tui_cold_ready_ms = if ((Get-Content $out -Raw) -match 'READY_MS (\d+) ok=(\w+)') { "$($Matches[1])$(if ($Matches[2] -ne 'true') { '(!)' })" } else { '?' }
    $rows += [pscustomobject]$r
    $r | ConvertTo-Json -Compress
  }
}
$rows | Format-Table -AutoSize | Out-String -Width 250
