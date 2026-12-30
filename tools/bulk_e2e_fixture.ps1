<#
 Disposable fixture for the release-binary bulk-deletion end-to-end check (docs/BULK_DELETE.md).
 Creates ONLY synthetic files under -Root (default: a new directory in %TEMP%). Never reads or touches real histories.
 -Check <stage> verifies the expected file state after each manual step of the runbook.
 Run it only where no real Codex/Claude process is running (a VM, Windows Sandbox, or a machine with every agent
 closed by their owner): the production guard must NOT be bypassed and the release binary has no override.
#>
param([string]$Root = '', [ValidateSet('', 'after-wrong-phrase', 'after-project-a', 'after-agent-codex', 'after-restore')][string]$Check = '',
      [switch]$Agents, [switch]$Guard, [switch]$Cleanup)
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
if (-not $Root) { $Root = Join-Path $env:TEMP 'agentterm-bulk-e2e' }
$Root = [IO.Path]::GetFullPath($Root)
function Inside([string]$p, [string]$base) { $p = [IO.Path]::GetFullPath($p).TrimEnd('\'); $base = $base.TrimEnd('\'); $p.Equals($base, 'OrdinalIgnoreCase') -or $p.StartsWith($base + '\', 'OrdinalIgnoreCase') }
# Isolation: the fixture must be a marked directory directly inside %TEMP%, and this shell's three variables must point inside it.
function Assert-Isolated {
  $marker = Join-Path $Root '.agentterm-e2e-fixture'
  $bad = @()
  if (-not (Test-Path $marker)) { $bad += "no fixture marker in $Root" }
  if (-not (Inside $Root $env:TEMP) -or (Split-Path $Root -Parent) -ne [IO.Path]::GetFullPath($env:TEMP).TrimEnd('\')) { $bad += 'fixture is not a direct child of %TEMP%' }
  foreach ($v in 'AGENTTERM_HOME', 'CODEX_HOME', 'CLAUDE_CONFIG_DIR') {
    $val = [Environment]::GetEnvironmentVariable($v, 'Process')
    if (-not $val) { $bad += "$v is not set in this shell" } elseif (-not (Inside $val $Root)) { $bad += "$v resolves outside the fixture: $val" }
  }
  if ($bad) { $bad | ForEach-Object { "ABORT: $_" }; exit 2 }
  'ISOLATION OK: all three variables point inside the disposable fixture.'
}
if ($Agents) {
  # Names and ids only; nothing is stopped. Codex and Claude can also run inside node or bun: those are only listed as a hint.
  $all = @(Get-Process | Where-Object { $_.Name -match '^(codex|claude|node|bun)' } | Select-Object Id, Name)
  $must = @($all | Where-Object { $_.Name -match '^(codex|claude)' }); $hint = @($all | Where-Object { $_.Name -match '^(node|bun)' })
  if ($must) { ($must | Sort-Object Name | Format-Table -AutoSize | Out-String); "STILL RUNNING: $($must.Count) codex/claude process(es). Close them yourself, then run -Agents again."; exit 1 }
  'NONE: no codex or claude process is running.'
  if ($hint) { "Note: $($hint.Count) node/bun process(es) exist. Usually harmless; if step 3 later says an agent 'may be running' or state is 'uncertain', close the terminal windows/editors that run node tools and retry." }
  exit 0
}
if ($Guard) { Assert-Isolated; exit 0 }
if ($Cleanup) {
  Assert-Isolated | Out-Null
  Remove-Item -LiteralPath $Root -Recurse -Force; "Removed $Root"; exit 0
}
$zstSrc = Join-Path $repo 'tests\fixtures\rollout-synthetic.jsonl.zst'
$files = @{
  a1 = "$Root\codex\sessions\2026\12\rollout-x-22222222-0000-4000-8000-000000000001.jsonl"
  a2 = "$Root\codex\sessions\2026\12\rollout-x-22222222-0000-4000-8000-000000000002.jsonl"
  b1 = "$Root\codex\sessions\2026\12\rollout-x-22222222-0000-4000-8000-000000000003.jsonl"
  z  = "$Root\codex\sessions\2026\01\01\rollout-2026-01-01T00-00-00-01a00000-0000-7000-8000-0000000000d1.jsonl.zst"
  c  = "$Root\claude\projects\c\33333333-0000-4000-8000-000000000001.jsonl"
}
function Ok([string]$what, [bool]$v) { if ($v) { "PASS $what" } else { "FAIL $what"; $script:bad = $true } }
if ($Check) {
  Assert-Isolated | Out-Null
  $e = @{}; foreach ($k in $files.Keys) { $e[$k] = Test-Path $files[$k] }
  switch ($Check) {
    'after-wrong-phrase' { Ok 'a wrong or missing phrase deleted nothing' ($e.Values -notcontains $false) }
    'after-project-a'    { Ok 'project A removed, everything else intact' (-not $e.a1 -and -not $e.a2 -and $e.b1 -and $e.z -and $e.c) }
    'after-agent-codex'  { Ok 'all Codex (incl. compressed) removed, Claude intact' (-not $e.a1 -and -not $e.a2 -and -not $e.b1 -and -not $e.z -and $e.c)
                           Ok 'quarantine holds the compressed file' ([bool](Get-ChildItem "$Root\home\data\trash" -Recurse -Filter '*.jsonl.zst' -ErrorAction SilentlyContinue)) }
    'after-restore'      { Ok 'a1, a2 and the compressed file are back' ($e.a1 -and $e.a2 -and $e.z)
                           Ok 'b1 kept the newer content you placed (no overwrite)' ((Get-Content $files.b1 -Raw) -match 'newer conversation')
                           Ok 'compressed file identical to the fixture' ((Get-FileHash $files.z).Hash -eq (Get-FileHash $zstSrc).Hash) }
  }
  if ($script:bad) { exit 1 } else { exit 0 }
}
if (Test-Path $Root) { throw "$Root already exists; choose a new -Root (nothing is deleted by this script)" }
$old = (Get-Date).AddHours(-2)
New-Item -ItemType Directory -Path $Root -Force | Out-Null; Set-Content -LiteralPath "$Root\.agentterm-e2e-fixture" -Value 'disposable AgentTerm bulk-delete E2E fixture'
foreach ($d in 'home', 'proj_a', 'proj_b', 'claude\projects\c', 'codex\sessions\2026\12', 'codex\sessions\2026\01\01') { New-Item -ItemType Directory -Path "$Root\$d" -Force | Out-Null }
function J([string]$p) { $p.Replace('\', '/') }
foreach ($n in 1, 2, 3) {
  $k = @{ 1 = 'a1'; 2 = 'a2'; 3 = 'b1' }[$n]; $proj = if ($n -le 2) { "$Root\proj_a" } else { "$Root\proj_b" }
  $id = '22222222-0000-4000-8000-{0:D12}' -f $n
  $t = "{`"type`":`"session_meta`",`"payload`":{`"id`":`"$id`",`"cwd`":`"$(J $proj)`",`"timestamp`":`"2026-12-01T10:00:00Z`"}}`n{`"type`":`"response_item`",`"payload`":{`"type`":`"message`",`"role`":`"user`",`"content`":[{`"type`":`"input_text`",`"text`":`"disposable $n`"}]}}`n"
  [IO.File]::WriteAllText($files[$k], $t); (Get-Item $files[$k]).LastWriteTime = $old
}
Copy-Item $zstSrc $files.z; (Get-Item $files.z).LastWriteTime = $old
$ct = "{`"type`":`"user`",`"sessionId`":`"33333333-0000-4000-8000-000000000001`",`"cwd`":`"$(J "$Root\proj_b")`",`"timestamp`":`"2026-12-01T10:00:00Z`",`"message`":{`"role`":`"user`",`"content`":`"claude disposable`"}}`n"
[IO.File]::WriteAllText($files.c, $ct); (Get-Item $files.c).LastWriteTime = $old
"Fixture ready under $Root."
"  `$env:AGENTTERM_HOME='$Root\home'; `$env:CODEX_HOME='$Root\codex'; `$env:CLAUDE_CONFIG_DIR='$Root\claude'"
"  `$e=`"$repo\target\release\agentterm.exe`""
"Then follow docs/BULK_DELETE.md. Project A = $Root\proj_a"
