# Disposable bulk-deletion verification

This is a manual acceptance procedure for the release executable, not a command to run against your normal history.
Use a disposable Windows environment with no real Codex or Claude processes running. A separate data folder does
not bypass the production process guard. Do not terminate unrelated processes, alter authentication or weaken
permissions to complete the check.

Use one PowerShell session from the project root. Stop at the first unexpected result. The helper creates only a
marked direct child of `%TEMP%` and refuses an existing fixture directory. It never needs a real conversation.

## Prepare and verify isolation

```powershell
powershell -NoProfile -File tools/bulk_e2e_fixture.ps1 -Agents
$Root = Join-Path $env:TEMP 'agentterm-bulk-e2e'
$fx = "$PWD\tools\bulk_e2e_fixture.ps1"
powershell -NoProfile -File $fx -Root $Root
$env:AGENTTERM_HOME = "$Root\home"
$env:CODEX_HOME = "$Root\codex"
$env:CLAUDE_CONFIG_DIR = "$Root\claude"
$exe = "$PWD\target\release\agentterm.exe"
function Guard {
    powershell -NoProfile -File $fx -Root $Root -Guard
    if ($LASTEXITCODE) { throw 'Isolation failed; stop here' }
}
Guard
& $exe --version
```

Expected: no affected native processes, `ISOLATION OK`, and the intended release-candidate version. The fixture has
two Codex conversations in project A, one in project B, one compressed Codex conversation and one Claude conversation.
Run `Guard` immediately before every deletion or restoration step below.

## Preview and incorrect confirmations

```powershell
Guard
& $exe refresh
& $exe delete-history --agent codex
foreach ($phrase in 'delete 4', 'DELETE 3', 'DELETE') {
    & $exe delete-history --agent codex --yes --confirm $phrase
}
powershell -NoProfile -File $fx -Root $Root -Check after-wrong-phrase
```

Expected: the first command is preview-only; all incorrect phrases are refused; all five files remain. A running or
uncertain process warning is a stop condition, not permission to spoof the process list.

## Native TUI cancellation

Run `Guard`, then `& $exe history`. Mark one fixture row with `m`, move Down and mark a second row. Press `D`; the
preview should require the exact displayed phrase. Type a wrong phrase and Enter: nothing should be deleted.
Escape cancels. Quit the manager and run the helper's `after-wrong-phrase` check again.

For the mouse path, Ctrl+click two fixture rows and choose Delete. Inspect the same scope and cancel. Confirm that
hidden marked rows are disclosed when filters change. Never perform these steps against real histories.

## Project and integration scope

```powershell
Guard
& $exe delete-history --project "$Root\proj_a" --yes --confirm "DELETE 2"
powershell -NoProfile -File $fx -Root $Root -Check after-project-a
Guard
& $exe delete-history --agent codex --yes --confirm "DELETE 2"
powershell -NoProfile -File $fx -Root $Root -Check after-agent-codex
```

Expected: only project A is removed first. The second operation removes the remaining two Codex histories, including
the compressed file. The Claude fixture remains and recoverable copies exist in the isolated quarantine.

## Restore without overwriting

```powershell
Guard
& $exe quarantine list
$occupied = "$Root\codex\sessions\2026\12\rollout-x-22222222-0000-4000-8000-000000000003.jsonl"
Set-Content -LiteralPath $occupied -Value 'newer conversation'
$batches = (& $exe quarantine list | Select-String -Pattern 'batch (\d+)' -AllMatches).Matches |
    ForEach-Object { $_.Groups[1].Value } | Select-Object -Unique
foreach ($batch in $batches) { & $exe quarantine restore $batch }
foreach ($batch in $batches) { Guard; & $exe quarantine restore $batch --yes }
powershell -NoProfile -File $fx -Root $Root -Check after-restore
```

Expected: previews restore nothing. Confirmed restoration brings back the free destinations, keeps the occupied file
unchanged and restores the compressed file with its original hash. The blocked copy stays recoverable. Repeat the
available recovery selection and confirmation controls through the TUI when recording native mouse coverage.

## Finish

```powershell
Guard
powershell -NoProfile -File $fx -Root $Root -Cleanup
Remove-Item Env:AGENTTERM_HOME, Env:CODEX_HOME, Env:CLAUDE_CONFIG_DIR
```

Cleanup is intentionally destructive only for this marked disposable fixture and requires its isolation guard.
Record actual actions, expected/observed behavior and any skipped steps. Fixture construction or automated tests do
not establish that this native procedure was completed on a release binary.
