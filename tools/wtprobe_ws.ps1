<#
 Real Windows Terminal verification of workspace launching through AgentTerm's PRODUCTION path (opt-in, harmless).
 What runs for real: `launch_with_spawner` + `SystemSpawner` (terminal commands and the registry handshake, driven by
 examples/wtws.rs or by the TUI in examples/wtws_tui.rs) and, in every pane, the real `agentterm __run` wrapper from
 target\release\agentterm.exe. Two things are stand-ins: the agent (examples/standin.rs, copied as standin_codex.exe /
 standin_claude.exe and configured as `[agents.<id>] executable`) and a tiny wrapper.cmd that only sets isolating
 environment variables (AGENTTERM_HOME, CODEX_HOME, CLAUDE_CONFIG_DIR, STANDIN_*) before calling agentterm.exe, because
 a Windows Terminal pane does not inherit the caller's environment. No agent, account, prompt, history or real
 configuration is touched; everything lives in a temporary directory.
 Pane geometry is read from Windows Terminal's UI Automation tree (TermControl bounds). That only OBSERVES results; it is
 never used to make a launch correct. Only top-level windows this script created are closed (WM_CLOSE).
 Usage: cargo build --release; cargo build --example wtws --example wtws_tui --example standin
        powershell -File tools\wtprobe_ws.ps1 [-Exe path\to\agentterm.exe]      (WTWS_ONLY=<regex> runs a subset)
#>
param([string]$Exe = '')
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$agentterm = if ($Exe) { $Exe } else { Join-Path $root 'target\release\agentterm.exe' }
$wtws = Join-Path $root 'target\debug\examples\wtws.exe'
$tuiExe = Join-Path $root 'target\debug\examples\wtws_tui.exe'
$standinSrc = Join-Path $root 'target\debug\examples\standin.exe'
foreach ($f in $agentterm, $wtws, $tuiExe, $standinSrc) { if (-not (Test-Path $f)) { throw "missing $f (see Usage)" } }
Add-Type @'
using System; using System.Collections.Generic; using System.Text; using System.Runtime.InteropServices;
public static class Wnd {
  delegate bool P(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumWindows(P p, IntPtr l);
  [DllImport("user32.dll")] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  public static List<long> Wt() { var r = new List<long>(); EnumWindows((h, l) => { var s = new StringBuilder(256); GetClassName(h, s, 256);
    if (s.ToString() == "CASCADIA_HOSTING_WINDOW_CLASS") r.Add(h.ToInt64()); return true; }, IntPtr.Zero); return r; }
}
'@
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$UIA = [System.Windows.Automation.AutomationElement]
$Scope = [System.Windows.Automation.TreeScope]::Descendants
function Get-Panes([long]$h) {
  $el = $UIA::FromHandle([IntPtr]$h)
  $c = New-Object System.Windows.Automation.PropertyCondition($UIA::ClassNameProperty, 'TermControl')
  @($el.FindAll($Scope, $c) | ForEach-Object { $r = $_.Current.BoundingRectangle; [pscustomobject]@{ name = $_.Current.Name; x = [int]$r.X; y = [int]$r.Y; w = [int]$r.Width; h = [int]$r.Height; el = $_ } })
}
function Get-Tabs([long]$h) {
  $el = $UIA::FromHandle([IntPtr]$h)
  $c = New-Object System.Windows.Automation.PropertyCondition($UIA::ControlTypeProperty, [System.Windows.Automation.ControlType]::TabItem)
  @($el.FindAll($Scope, $c))
}
$script:pass = 0; $script:fail = 0
function Check([string]$what, [bool]$ok, [string]$detail = '') { if ($ok) { $script:pass++; "  PASS $what" } else { $script:fail++; "  FAIL $what $detail" } }
function Show($panes) { $panes | ForEach-Object { "  pane '$($_.name)' x=$($_.x) y=$($_.y) w=$($_.w) h=$($_.h)" } }
function Near([double]$a, [double]$b, [double]$tol) { [math]::Abs($a - $b) -le $tol }
function Pane-For($panes, [string]$leaf) { @($panes | Where-Object { $_.name -like "*$leaf" })[0] }
function Close-New($new) {
  # Only windows this script created. A window with several tabs asks for confirmation on WM_CLOSE, so its tabs are
  # closed through their own close buttons (UI Automation Invoke), which never prompts.
  foreach ($h in @($new)) {
    [void][Wnd]::PostMessage([IntPtr]$h, 0x10, [IntPtr]::Zero, [IntPtr]::Zero); Start-Sleep -Milliseconds 800
    for ($i = 0; $i -lt 10 -and ([Wnd]::Wt() -contains $h); $i++) {
      try {
        $el = $UIA::FromHandle([IntPtr]$h)
        $b = $el.FindFirst($Scope, (New-Object System.Windows.Automation.PropertyCondition($UIA::ControlTypeProperty, [System.Windows.Automation.ControlType]::Button)))
        $b.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
      } catch { break }
      Start-Sleep -Milliseconds 700
    }
  }
  Start-Sleep -Seconds 1
}

# ---- isolated workspace for the whole run ----
$tmp = Join-Path $env:TEMP ('wtws-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
$home_ = "$tmp\home"; $logs = "$tmp\logs"; $bin = "$tmp\bin"
New-Item -ItemType Directory -Path $home_, $logs, $bin | Out-Null
Copy-Item $standinSrc "$bin\standin_codex.exe"; Copy-Item $standinSrc "$bin\standin_claude.exe"
$utf8 = New-Object System.Text.UTF8Encoding($false)
[IO.File]::WriteAllText("$home_\config.toml", "[agents.codex]`nexecutable = '$bin\standin_codex.exe'`n[agents.claude]`nexecutable = '$bin\standin_claude.exe'`n", $utf8)
$probeText = 'h' + [char]0xE9 + 'llo w' + [char]0xF6 + 'rld ' + [char]0x65E5 + [char]0x672C
function New-Wrapper([string]$name, [int]$delay = 0, [string]$extra = '') {
  $pre = if ($delay -gt 0) { "ping -n $($delay + 1) 127.0.0.1 >nul`r`n" } else { '' }
  $t = "@echo off`r`nchcp 65001 >nul`r`nset `"AGENTTERM_HOME=$home_`"`r`nset `"CODEX_HOME=$home_\codex`"`r`nset `"CLAUDE_CONFIG_DIR=$home_\claude`"`r`nset `"STANDIN_LOG=$logs`"`r`nset `"STANDIN_PROBE=$probeText`"`r`n$extra$pre`"$agentterm`" %*`r`n"
  [IO.File]::WriteAllText("$tmp\$name.cmd", $t, $utf8); "$tmp\$name.cmd"
}
$me = New-Wrapper 'wrapper'
$odd = 'p c ' + [char]0xFC + 'n' + [char]0xEF + ' ' + [char]0x65E5 + [char]0x672C   # spaces + non-ASCII
foreach ($d in 'pa', 'pb', 'pc', 'pd', 'shortb', 'failx', $odd) { New-Item -ItemType Directory -Path "$tmp\$d" | Out-Null }
$wt = (Get-Command wt.exe).Source
$ver = (Get-AppxPackage Microsoft.WindowsTerminal).Version
"Windows Terminal: $ver ; wrapper: $agentterm"
$uuid = { param($n) '00000000-0000-4000-8000-{0:D12}' -f $n }

function Read-Logs {
  foreach ($f in Get-ChildItem $logs -ErrorAction SilentlyContinue) {
    $kv = @{}
    foreach ($l in (Get-Content $f.FullName -Encoding UTF8)) { if ($l -match '^(agent|args|cwd|probe|t|end)=(.*)$') { $kv[$Matches[1]] = $Matches[2] } }
    [pscustomobject]@{ agent = $kv.agent; args = $kv.args; cwd = $kv.cwd; probe = $kv.probe; t = [int64]($kv.t); end = $kv.end; file = $f.Name }
  }
}
function Wait-Logs([int]$n, [int]$timeout = 40) {
  $t0 = Get-Date
  while (@(Get-ChildItem $logs -ErrorAction SilentlyContinue).Count -lt $n -and ((Get-Date) - $t0).TotalSeconds -lt $timeout) { Start-Sleep -Milliseconds 300 }
  Start-Sleep -Seconds 2
}
function Reset-State { Remove-Item "$logs\*" -ErrorAction SilentlyContinue; Remove-Item "$home_\data" -Recurse -Force -ErrorAction SilentlyContinue }
function Run-Wtws([string]$dest, [string]$arr, [string]$layout, [string[]]$specs, [hashtable]$envs = @{}, [string]$wrapper = $me) {
  foreach ($k in $envs.Keys) { Set-Item "Env:$k" $envs[$k] }
  try { $full = $specs | ForEach-Object { $p = $_ -split '\|'; $p[0] + '|' + "$tmp\" + $p[1] + $(if ($p.Count -gt 2) { '|' + $p[2] } else { '' }) }
        (& $wtws $home_ $wrapper $dest $arr $layout @($full) | Out-String).Trim() }
  finally { foreach ($k in $envs.Keys) { Remove-Item "Env:$k" -ErrorAction SilentlyContinue } }
}
function Want([string]$filter) { -not $env:WTWS_ONLY -or $filter -match $env:WTWS_ONLY }
function Scenario([string]$name, [scriptblock]$body) { if (Want $name) { "`n== $name"; Reset-State; & $body } }
$S = { param($n) $uuid.Invoke($n) }
function Sid([int]$n) { '00000000-0000-4000-8000-{0:D12}' -f $n }

# ---------- one to four panes through the production wrapper, in a dedicated window ----------
Scenario 'one session (production wrapper): cwd, args, environment, registry' {
  $before = [Wnd]::Wt()
  $out = Run-Wtws 'window' 'panes' 'side' @("codex|pa|$(Sid 1)"); $out
  Wait-Logs 1
  $new = @([Wnd]::Wt() | Where-Object { $before -notcontains $_ })
  $l = @(Read-Logs)
  Check 'exactly one new window' ($new.Count -eq 1)
  Check 'the wrapper started the stand-in agent in the requested directory' ($l.Count -eq 1 -and $l[0].cwd -like '*\pa')
  Check 'arguments preserved (resume + the exact session id)' ($l[0].args -match [regex]::Escape((Sid 1)))
  Check 'environment inherited through the wrapper' ($l[0].probe -eq $probeText)
  Check 'launch state: Registered' ($out -match 'states=\[Registered\]')
  $reg = (& $wtws regdump $home_ | Out-String)
  Check 'registry record has wrapper and agent process ids' ($reg -match 'dir=pa .*wrapper_pid=true agent_pid=true')
  Start-Sleep -Seconds 24
  $reg2 = (& $wtws regdump $home_ | Out-String)
  Check 'after the agent exits the record becomes Exited with code 0' ($reg2 -match 'state=Exited' -and $reg2 -match 'exit=Some\(0\)') $reg2
  Close-New $new
}
Scenario 'two sessions of one agent side by side; spaces and Unicode directory' {
  $before = [Wnd]::Wt()
  $out = Run-Wtws 'window' 'panes' 'side' @("codex|pa|$(Sid 1)", "codex|$odd|$(Sid 2)"); $out
  Wait-Logs 2
  $new = @([Wnd]::Wt() | Where-Object { $before -notcontains $_ }); $p = @(Get-Panes $new[0]); Show $p
  $l = @(Read-Logs)
  Check 'one window, two panes' ($new.Count -eq 1 -and $p.Count -eq 2)
  Check 'first session left of second, same row' ($p[0].x -ne $p[1].x -and (Near $p[0].y $p[1].y 4))
  $lo = $l | Where-Object { $_.cwd -like "*$odd" }
  Check 'directory with spaces and Unicode preserved exactly' ($lo -and $lo.cwd -eq "$tmp\$odd") ($l | ForEach-Object { $_.cwd })
  Check 'each pane got its own session id' (@($l | Where-Object { $_.args -match (Sid 1) }).Count -eq 1 -and @($l | Where-Object { $_.args -match (Sid 2) }).Count -eq 1)
  Close-New $new
}
Scenario 'two different agents stacked' {
  $before = [Wnd]::Wt()
  $out = Run-Wtws 'window' 'panes' 'stacked' @("codex|pa|$(Sid 1)", "claude|pb|$(Sid 2)"); $out
  Wait-Logs 2
  $new = @([Wnd]::Wt() | Where-Object { $before -notcontains $_ }); $p = @(Get-Panes $new[0]); Show $p
  $l = @(Read-Logs); $a = Pane-For $p 'pa'; $b = Pane-For $p 'pb'
  Check 'first above second, same column' ($a.y -lt $b.y -and (Near $a.x $b.x 4))
  Check 'agents mapped to their directories' (($l | Where-Object { $_.agent -eq 'claude' }).cwd -like '*\pb' -and ($l | Where-Object { $_.agent -eq 'codex' }).cwd -like '*\pa')
  Close-New $new
}
Scenario 'stacked panes: previous content stays readable (viewport and native scrollback)' {
  $tw = New-Wrapper 'transcript' 0 "set `"STANDIN_TRANSCRIPT=120`"`r`nset `"STANDIN_SECS=40`"`r`n"
  $before = [Wnd]::Wt()
  $out = Run-Wtws 'window' 'panes' 'stacked' @("codex|pa|$(Sid 1)", "claude|pb|$(Sid 2)") @{} $tw; $out
  Wait-Logs 2
  $new = @([Wnd]::Wt() | Where-Object { $before -notcontains $_ }); $p = @(Get-Panes $new[0]); Show $p
  Start-Sleep -Seconds 3
  $a = Pane-For $p 'pa'; $b = Pane-For $p 'pb'
  Check 'two stacked panes, first above second' ($p.Count -eq 2 -and $a.y -lt $b.y)
  foreach ($pane in $a, $b) {
    $txt = try { $pane.el.GetCurrentPattern([System.Windows.Automation.TextPattern]::Pattern).DocumentRange.GetText(-1) } catch { '' }
    $name = if ($pane -eq $a) { 'upper' } else { 'lower' }
    Check "$name pane: the end of the previous content is visible" ($txt -match 'PRIOR-END')
    Check "$name pane: the first line of the previous content is reachable in the terminal buffer (scrollback)" ($txt -match 'prior transcript line 001') ("chars=" + $txt.Length)
  }
  Close-New $new
}
Scenario 'three panes, three columns' {
  $before = [Wnd]::Wt()
  $out = Run-Wtws 'window' 'panes' 'side' @("codex|pa|$(Sid 1)", "claude|pb|$(Sid 2)", "codex|pc|$(Sid 3)"); $out
  Wait-Logs 3
  $new = @([Wnd]::Wt() | Where-Object { $before -notcontains $_ }); $p = @(Get-Panes $new[0]); Show $p
  $a = Pane-For $p 'pa'; $b = Pane-For $p 'pb'; $c = Pane-For $p 'pc'
  Check 'three panes, left to right in order' ($p.Count -eq 3 -and $a.x -lt $b.x -and $b.x -lt $c.x -and (Near $a.y $c.y 4))
  Check 'balanced widths' ((Near $a.w $b.w 40) -and (Near $b.w $c.w 40))
  Check 'all registered' ($out -match 'states=\[Registered, Registered, Registered\]')
  Close-New $new
}
Scenario 'four panes, 2x2 grid' {
  $before = [Wnd]::Wt()
  $out = Run-Wtws 'window' 'panes' 'side' @("codex|pa|$(Sid 1)", "claude|pb|$(Sid 2)", "codex|pc|$(Sid 3)", "claude|pd|$(Sid 4)"); $out
  Wait-Logs 4
  $new = @([Wnd]::Wt() | Where-Object { $before -notcontains $_ }); $p = @(Get-Panes $new[0]); Show $p
  $a = Pane-For $p 'pa'; $b = Pane-For $p 'pb'; $c = Pane-For $p 'pc'; $d = Pane-For $p 'pd'
  Check 'four panes: top-left, top-right, bottom-left, bottom-right' ($p.Count -eq 4 -and $a.x -lt $b.x -and (Near $a.y $b.y 4) -and (Near $a.x $c.x 4) -and $c.y -gt $a.y -and (Near $b.x $d.x 4) -and $d.y -gt $b.y)
  Check 'each pane runs its own directory' ($a.name -like '*pa' -and $c.name -like '*pc')
  Check 'agents and sessions match the entries' (@(Read-Logs | Where-Object { $_.cwd -like '*\pc' -and $_.agent -eq 'codex' -and $_.args -match (Sid 3) }).Count -eq 1)
  Close-New $new
}

# ---------- independent lifetime, failure, timeout, cancellation ----------
Scenario 'closing one pane (its process exits) leaves the other running; exit code recorded' {
  $before = [Wnd]::Wt()
  $out = Run-Wtws 'window' 'panes' 'side' @("codex|pa|$(Sid 1)", "claude|failx|$(Sid 2)"); $out
  Wait-Logs 2
  $new = @([Wnd]::Wt() | Where-Object { $before -notcontains $_ }); Start-Sleep -Seconds 4
  $p = @(Get-Panes $new[0]); Show $p
  Check 'both panes remain (Windows Terminal keeps a pane open after a non-zero exit); the other agent still runs' ($p.Count -eq 2 -and @(Read-Logs | Where-Object { $_.end }).Count -eq 1)
  $reg = (& $wtws regdump $home_ | Out-String)
  Check 'registry: failing launch Exited with code 7, other still alive' ($reg -match 'dir=failx .*exit=Some\(7\)' -and $reg -match 'dir=pa .*agent_pid=true') $reg
  Close-New $new
}
Scenario 'wrapper cannot start the agent (Gemini not installed): timeout, partial layout, no record cleanup lie' {
  $before = [Wnd]::Wt()
  $sw = [Diagnostics.Stopwatch]::StartNew()
  $out = Run-Wtws 'window' 'panes' 'side' @("codex|pa|$(Sid 1)", "gemini|pb|$(Sid 2)", "claude|pc|$(Sid 3)", "codex|pd|$(Sid 4)"); $out
  $secs = $sw.Elapsed.TotalSeconds
  $new = @([Wnd]::Wt() | Where-Object { $before -notcontains $_ }); $p = @(Get-Panes $new[0]); Show $p
  Check 'entry 1 registered, entry 2 (agent missing) timed out, 3-4 never opened' ($out -match 'states=\[Registered, TimedOut, Failed\(.*Failed\(') $out
  Check 'the timeout is bounded (about 10 s)' ($secs -ge 9 -and $secs -lt 25) "took $secs s"
  Check 'two panes exist: the layout stopped after the unconfirmed one' ($p.Count -eq 2)
  Check 'the failure reason says the remaining panes were not opened' ($out -match 'remaining panes were not opened')
  $reg = (& $wtws regdump $home_ | Out-String)
  Check 'registry: no record for the never-opened entries' ($reg -match 'dir=pa' -and $reg -notmatch 'dir=pc' -and $reg -notmatch 'dir=pd') $reg
  Close-New $new
}
Scenario 'cancellation between steps: started panes keep running, the rest are not opened' {
  $before = [Wnd]::Wt()
  $out = Run-Wtws 'window' 'panes' 'side' @("codex|pa|$(Sid 1)", "claude|pb|$(Sid 2)", "codex|pc|$(Sid 3)", "claude|pd|$(Sid 4)") @{ PROBE_CANCEL_AFTER_REGISTERED = '2' }; $out
  Wait-Logs 2
  $new = @([Wnd]::Wt() | Where-Object { $before -notcontains $_ }); $p = @(Get-Panes $new[0]); Show $p
  Check 'cancelled after two: two panes exist, two entries Cancelled' ($p.Count -eq 2 -and $out -match 'states=\[Registered, Registered, Cancelled, Cancelled\]' -and $out -match 'cancelled=true') $out
  Check 'the started agents keep running (nothing was closed)' (@(Read-Logs | Where-Object { $_.end }).Count -eq 0)
  $reg = (& $wtws regdump $home_ | Out-String)
  Check 'cancelled entries left no registry record' (($reg -split "`n" | Where-Object { $_ -match '^reg ' }).Count -eq 2) $reg
  Close-New $new
}
Scenario 'delayed wrapper start (3 s) is waited for, not guessed' {
  $slow = New-Wrapper 'slow' 3
  $before = [Wnd]::Wt()
  $sw = [Diagnostics.Stopwatch]::StartNew()
  $out = Run-Wtws 'window' 'panes' 'side' @("codex|pa|$(Sid 1)", "claude|pb|$(Sid 2)", "codex|pc|$(Sid 3)") @{} $slow; $out
  Wait-Logs 3
  $new = @([Wnd]::Wt() | Where-Object { $before -notcontains $_ }); $p = @(Get-Panes $new[0])
  $a = Pane-For $p 'pa'; $b = Pane-For $p 'pb'; $c = Pane-For $p 'pc'
  Check 'three panes in order despite slow starts' ($p.Count -eq 3 -and $a.x -lt $b.x -and $b.x -lt $c.x)
  Check 'the launch took as long as the wrappers needed (3 steps x about 3 s)' ($sw.Elapsed.TotalSeconds -gt 8) "$($sw.Elapsed.TotalSeconds) s"
  Close-New $new
}
Scenario 'a wrapper slower than the limit (13 s): unconfirmed, nothing else is opened' {
  $slower = New-Wrapper 'slower' 13
  $before = [Wnd]::Wt()
  $out = Run-Wtws 'window' 'panes' 'side' @("codex|pa|$(Sid 1)", "claude|pb|$(Sid 2)", "codex|pc|$(Sid 3)") @{} $slower; $out
  $new = @([Wnd]::Wt() | Where-Object { $before -notcontains $_ }); $p = @(Get-Panes $new[0])
  Show $p; Check 'first entry TimedOut, the others not opened, one pane' ($out -match 'states=\[TimedOut, Failed\(' -and $p.Count -eq 1) "count=$($p.Count)"
  Start-Sleep -Seconds 6
  Close-New $new
}

# ---------- TUI end to end: worker, progress, double press, Esc ----------
function Run-Tui([string]$name, [string]$dest, [string]$mode, [int]$n, [hashtable]$envs, [scriptblock]$verify) {
  if (-not (Want "TUI $name")) { return }
  Reset-State
  $before = [Wnd]::Wt()
  "`n== TUI: $name"
  foreach ($k in $envs.Keys) { Set-Item "Env:$k" $envs[$k] }
  try { $out = (& $tuiExe $me $home_ $tmp $dest $mode $n | Out-String).Trim() } finally { foreach ($k in $envs.Keys) { Remove-Item "Env:$k" -ErrorAction SilentlyContinue } }
  $out
  Start-Sleep -Seconds 3
  $new = @([Wnd]::Wt() | Where-Object { $before -notcontains $_ })
  $panes = if ($new.Count -ge 1) { Get-Panes $new[0] } else { @() }
  & $verify $out $panes @(Read-Logs) $new
  Close-New $new
}
Run-Tui 'three Codex sessions as a split in a new window' 'window' 'window' 3 @{ PROBE_PRESS_L_AGAIN = '1' } {
  param($out, $p, $l, $new)
  Show $p
  $a = Pane-For $p 'pa'; $b = Pane-For $p 'pb'; $c = Pane-For $p 'pc'
  Check 'L returned at once and keys stayed responsive during the launch' ($out -match 'l_returned_ms=(\d{1,3}) ' -and $out -match 'worst_key_ms=(\d{1,3}) ') $out
  Check 'a second L while launching was refused' ($out -match 'second_l="A launch is already in progress')
  Check 'launched without error; selection cleared' ($out -match 'status_error=false' -and $out -match 'staged_left=0') $out
  Check 'three columns in staging order' ($p.Count -eq 3 -and $a.x -lt $b.x -and $b.x -lt $c.x)
  Check 'one launch only (no duplicate sessions)' ($l.Count -eq 3)
}
Run-Tui 'four sessions in a 2x2 grid in a new window' 'window' 'window' 4 @{} {
  param($out, $p, $l, $new)
  Show $p
  $a = Pane-For $p 'pa'; $b = Pane-For $p 'pb'; $c = Pane-For $p 'pc'; $d = Pane-For $p 'pd'
  Check 'grid placement in staging order' ($p.Count -eq 4 -and $a.x -lt $b.x -and $c.y -gt $a.y -and (Near $a.x $c.x 4) -and (Near $b.x $d.x 4) -and $d.y -gt $b.y)
  Check 'the fourth pane is the Claude session' (($l | Where-Object { $_.agent -eq 'claude' }).cwd -like '*\pd')
}
Run-Tui 'four sessions as separate tabs in a new window' 'window' 'tabs' 4 @{} {
  param($out, $p, $l, $new)
  $tabs = if ($new.Count -ge 1) { (Get-Tabs $new[0]).Count } else { 0 }
  Check 'one tab per session, in staging order' ($tabs -eq 4 -and $out -match 'status_error=false')
  Check 'every session ran in its own directory' ((($l | Sort-Object { Split-Path $_.cwd -Leaf } | ForEach-Object { Split-Path $_.cwd -Leaf }) -join ',') -eq 'pa,pb,pc,pd')
}
Run-Tui 'Esc cancels a four-pane launch after two panes registered' 'window' 'window' 4 @{ PROBE_ESC_AFTER_REGISTERED = '2' } {
  param($out, $p, $l, $new)
  Show $p
  Check 'cancel is honored between steps (2 or 3 panes, never all 4); selection kept for a retry' ($p.Count -ge 2 -and $p.Count -le 3 -and $out -match 'staged_left=4' -and $out -match 'status_error=true' -and $out -match '(?i)cancel') $out
  Check 'started sessions keep running' (@($l | Where-Object { $_.end }).Count -eq 0)
}

# ---------- host window: targeting, unrelated window, manager tab closed ----------
function New-Host([string]$name) {
  $base = [Wnd]::Wt()
  Start-Process $wt -ArgumentList @('-w', $name, 'new-tab', '--title', 'AgentTerm-manager', '--', 'cmd.exe', '/c', 'ping -n 200 127.0.0.1 >nul')
  Start-Sleep -Seconds 4
  @([Wnd]::Wt() | Where-Object { $base -notcontains $_ })
}
Scenario 'host window: workspace as a new tab next to an unrelated window; manager tab closed' {
  $base = [Wnd]::Wt()
  $hostH = New-Host 'probe-host'
  $base2 = [Wnd]::Wt()
  Start-Process $wt -ArgumentList @('-w', 'probe-other', 'new-tab', '--title', 'Unrelated', '--', 'cmd.exe', '/c', 'ping -n 200 127.0.0.1 >nul')
  Start-Sleep -Seconds 4
  $otherH = @([Wnd]::Wt() | Where-Object { $base2 -notcontains $_ })
  Check 'host and unrelated windows exist' ($hostH.Count -eq 1 -and $otherH.Count -eq 1)
  $hostTabs0 = (Get-Tabs $hostH[0]).Count; $otherTabs0 = (Get-Tabs $otherH[0]).Count; $wins0 = @([Wnd]::Wt()).Count
  $out = Run-Wtws 'tab' 'panes' 'side' @("codex|pa|$(Sid 1)", "claude|pb|$(Sid 2)", "codex|pc|$(Sid 3)", "claude|pd|$(Sid 4)") @{ PROBE_HOST = 'probe-host'; PROBE_HOST_SPLITS = '1' }; $out
  Wait-Logs 4
  Check 'one new tab in the host window' ((Get-Tabs $hostH[0]).Count -eq $hostTabs0 + 1)
  Check 'unrelated window untouched, no extra window' ((Get-Tabs $otherH[0]).Count -eq $otherTabs0 -and @([Wnd]::Wt()).Count -eq $wins0)
  $panes = @(Get-Panes $hostH[0]); Show $panes
  $ga = Pane-For $panes 'pa'; $gb = Pane-For $panes 'pb'; $gc = Pane-For $panes 'pc'; $gd = Pane-For $panes 'pd'
  Check 'four panes in grid order' ($panes.Count -eq 4 -and $ga.x -lt $gb.x -and $gc.y -gt $ga.y -and (Near $ga.x $gc.x 4) -and $gd.y -gt $gb.y)
  $mgr = @(Get-Tabs $hostH[0]) | Where-Object { $_.Current.Name -like '*AgentTerm-manager*' } | Select-Object -First 1
  $closed = $false
  if ($mgr) {
    $btn = $mgr.FindFirst($Scope, (New-Object System.Windows.Automation.PropertyCondition($UIA::ControlTypeProperty, [System.Windows.Automation.ControlType]::Button)))
    if ($btn) { $btn.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke(); $closed = $true }
  }
  Check 'manager tab closed through its close button' $closed
  Start-Sleep -Seconds 3
  Check 'workspace panes survive the manager tab closing' (@(Get-Panes $hostH[0]).Count -eq 4 -and @(Read-Logs | Where-Object { $_.end }).Count -eq 0)
  Close-New @([Wnd]::Wt() | Where-Object { $base -notcontains $_ })
}

# ---------- focus safety: what a user can do mid-launch, reproduced through documented wt commands ----------
Scenario 'focus (host window): switching TABS during a split launch misdirects later splits [limitation evidence]' {
  $base = [Wnd]::Wt(); $hostH = New-Host 'probe-host'
  $out = Run-Wtws 'tab' 'panes' 'side' @("codex|pa|$(Sid 1)", "claude|pb|$(Sid 2)", "codex|pc|$(Sid 3)") @{ PROBE_HOST = 'probe-host'; PROBE_HOST_SPLITS = '1'; PROBE_INTERFERE = '0:-w probe-host focus-tab -t 0' }; $out
  Wait-Logs 3
  $panes = @(Get-Panes $hostH[0]); Show $panes
  Check 'REPRODUCED: the later panes were split into the manager tab (its pane is now one of three) instead of the workspace tab' (@($panes | Where-Object { $_.name -like '*AgentTerm-manager*' }).Count -eq 1 -and ($panes | Where-Object { $_.name -like '*pb' -or $_.name -like '*pc' }).Count -eq 2 -and @($panes | Where-Object { $_.name -like '*pa' }).Count -eq 0)
  Close-New @([Wnd]::Wt() | Where-Object { $base -notcontains $_ })
}
Scenario 'focus (host window): switching PANES during a split launch misdirects later splits [limitation evidence]' {
  $base = [Wnd]::Wt(); $hostH = New-Host 'probe-host'
  $out = Run-Wtws 'tab' 'panes' 'side' @("codex|pa|$(Sid 1)", "claude|pb|$(Sid 2)", "codex|pc|$(Sid 3)") @{ PROBE_HOST = 'probe-host'; PROBE_HOST_SPLITS = '1'; PROBE_INTERFERE = '1:-w probe-host move-focus first' }; $out
  Wait-Logs 3
  $panes = @(Get-Panes $hostH[0]); Show $panes
  $a = Pane-For $panes 'pa'; $b = Pane-For $panes 'pb'; $c = Pane-For $panes 'pc'
  Check 'REPRODUCED: the third pane landed between the first two instead of after the second' ($c -and $a.x -lt $c.x -and $c.x -lt $b.x)
  Close-New @([Wnd]::Wt() | Where-Object { $base -notcontains $_ })
}
Scenario 'focus (host window): a pane closing mid-launch is detected and the layout stops' {
  $base = [Wnd]::Wt(); $hostH = New-Host 'probe-host'
  $out = Run-Wtws 'tab' 'panes' 'side' @("codex|pa|$(Sid 1)", "claude|shortb|$(Sid 2)", "codex|pc|$(Sid 3)") @{ PROBE_HOST = 'probe-host'; PROBE_HOST_SPLITS = '1'; PROBE_PAUSE_MS = '6000' }; $out
  Check 'the third split was never issued: entry 3 Failed with the closed-pane reason' ($out -match 'pane 2 closed or exited' -and $out -match 'Failed\(') $out
  $panes = @(Get-Panes $hostH[0])
  Check 'no stray pane was created' (@($panes | Where-Object { $_.name -like '*pc' }).Count -eq 0)
  Close-New @([Wnd]::Wt() | Where-Object { $base -notcontains $_ })
}
Scenario 'safe mode: a dedicated window has no other tab to mis-target (tab-switch interference cannot misdirect)' {
  $before = [Wnd]::Wt()
  $out = Run-Wtws 'window' 'panes' 'side' @("codex|pa|$(Sid 1)", "claude|pb|$(Sid 2)", "codex|pc|$(Sid 3)"); $out
  Wait-Logs 3
  $new = @([Wnd]::Wt() | Where-Object { $before -notcontains $_ }); $p = @(Get-Panes $new[0])
  Check 'one window, one tab, three panes in order' ($new.Count -eq 1 -and (Get-Tabs $new[0]).Count -eq 1 -and $p.Count -eq 3)
  Close-New $new
}
Scenario 'simultaneous launches: two three-pane workspaces into two windows at once, under CPU load' {
  $jobs = @(1..8 | ForEach-Object { Start-Job { $e = (Get-Date).AddSeconds(120); while ((Get-Date) -lt $e) { [math]::Sqrt(12345.678) | Out-Null } } })
  try {
    $before = [Wnd]::Wt()
    $full1 = @("codex|$tmp\pa|$(Sid 1)", "claude|$tmp\pb|$(Sid 2)", "codex|$tmp\pc|$(Sid 3)")
    $full2 = @("claude|$tmp\pd|$(Sid 4)", "codex|$tmp\shortb|$(Sid 5)", "claude|$tmp\failx|$(Sid 6)")
    $p1 = Start-Process $wtws -ArgumentList (@($home_, $me, 'window', 'panes', 'side') + ($full1 | ForEach-Object { "`"$_`"" })) -PassThru -RedirectStandardOutput "$tmp\o1.txt" -NoNewWindow
    $p2 = Start-Process $wtws -ArgumentList (@($home_, $me, 'window', 'panes', 'side') + ($full2 | ForEach-Object { "`"$_`"" })) -PassThru -RedirectStandardOutput "$tmp\o2.txt" -NoNewWindow
    $p1.WaitForExit(90000) | Out-Null; $p2.WaitForExit(90000) | Out-Null
    Start-Sleep -Seconds 2
    $new = @([Wnd]::Wt() | Where-Object { $before -notcontains $_ })
    Check 'two separate windows' ($new.Count -eq 2)
    $o1 = Get-Content "$tmp\o1.txt" -Raw; $o2 = Get-Content "$tmp\o2.txt" -Raw
    Check 'both launches fully registered, none interfered with the other' ($o1 -match 'states=\[Registered, Registered, Registered\]' -and $o2 -match 'states=\[Registered, Registered, Registered\]') "$o1`n$o2"
    $counts = @($new | ForEach-Object { (Get-Panes $_).Count })
    Check 'each window has exactly its own three panes' (($counts | Where-Object { $_ -eq 3 }).Count -eq 2) ($counts -join ',')
    foreach ($h in $new) { $pp = Get-Panes $h; if (Pane-For $pp 'pa') { $a = Pane-For $pp 'pa'; $b = Pane-For $pp 'pb'; $c = Pane-For $pp 'pc'; Check 'window 1 columns in order' ($a.x -lt $b.x -and $b.x -lt $c.x) } }
    Close-New $new
  } finally { $jobs | Stop-Job; $jobs | Remove-Job -Force }
}
Scenario 'high CPU load: three rounds of the 2x2 grid in a dedicated window' {
  $jobs = @(1..8 | ForEach-Object { Start-Job { $e = (Get-Date).AddSeconds(240); while ((Get-Date) -lt $e) { [math]::Sqrt(12345.678) | Out-Null } } })
  try {
    foreach ($round in 1..3) {
      Reset-State
      $before = [Wnd]::Wt()
      $out = Run-Wtws 'window' 'panes' 'side' @("codex|pa|$(Sid 1)", "claude|pb|$(Sid 2)", "codex|pc|$(Sid 3)", "claude|pd|$(Sid 4)")
      $new = @([Wnd]::Wt() | Where-Object { $before -notcontains $_ }); Start-Sleep -Seconds 2; $p = @(Get-Panes $new[0])
      $a = Pane-For $p 'pa'; $b = Pane-For $p 'pb'; $c = Pane-For $p 'pc'; $d = Pane-For $p 'pd'
      Check "round $round grid in order, all registered" ($p.Count -eq 4 -and $a.x -lt $b.x -and $c.y -gt $a.y -and (Near $a.x $c.x 4) -and $d.y -gt $b.y -and $out -match 'states=\[Registered, Registered, Registered, Registered\]') $out
      Close-New $new
    }
  } finally { $jobs | Stop-Job; $jobs | Remove-Job -Force }
}

"`nRESULT: $script:pass passed, $script:fail failed"
Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
