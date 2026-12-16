# Golden scenario baseline for the engine/gameplay separation (docs/plans/engine-separation).
# Runs every committed example scenario against its content pack in a fresh isolated database
# and records ok / ticks / state_hash / observed gameplay summary. Compare two runs with
# scripts/engine-sep-golden-diff.cjs. Never touches data/ (the user's default world and saves).
#   . .\scripts\env.ps1; .\scripts\engine-sep-golden.ps1 -Exe target\debug\axiom.exe -Out target\engine-sep\m0\golden
param(
    [string]$Exe = 'target\debug\axiom.exe',
    [Parameter(Mandatory = $true)][string]$Out
)
$ErrorActionPreference = 'Stop'
# skirmish-defeat is excluded: it is the expected result of a benchmark task edit
# (docs/benchmark-ai-tasks.md), not of the stored pack.
# Cases whose scenario needs an authoring edit first: the ACL file applied before the run.
$prepare = @{ 'town-ui-effects' = 'examples/town-ui-effects.acl' }
$cases = [ordered]@{
    'action-functional' = 'content/action'
    'action-gamepad'    = 'content/action'
    'adv-departure'     = 'content/adv'
    'adv-english'       = 'content/adv'
    'adv-rescue'        = 'content/adv'
    'adv-stranded'      = 'content/adv'
    'behavior-chase'    = 'content/behavior-lab'
    'duet-lab'          = 'content/duet-lab'
    'fps-gamepad'       = 'content/fps'
    'fps-regression'    = 'content/fps'
    'joint-lab'         = 'content/joint-lab'
    'love-no-war'       = 'content/love-no-war'
    'm4-joint'          = 'content/m4'
    'm4-support'        = 'content/m4'
    'physics-lab'       = 'content/physics-lab'
    'rig-lab'           = 'content/rig-lab'
    'rts-functional'    = 'content/rts-bench'
    'skirmish-victory'  = 'content/skirmish'
    'street'            = 'content/street'
    'town-dance'        = 'content/axiom-town'
    'town-ui-effects'   = 'content/axiom-town'
}
New-Item -ItemType Directory -Force -Path $Out | Out-Null
$exePath = (Resolve-Path $Exe).Path
$summary = [ordered]@{ exe_sha256 = (Get-FileHash $exePath -Algorithm SHA256).Hash; cases = [ordered]@{} }
foreach ($name in $cases.Keys) {
    $dir = Join-Path $Out $name
    if (Test-Path $dir) { Remove-Item -Recurse -Force $dir }
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $db = Join-Path $dir 'qa.sqlite'
    $json = Join-Path $dir 'result.json'
    $started = Get-Date
    $ErrorActionPreference = 'Continue'
    if ($prepare.Contains($name)) {
        & $exePath --db $db --pack $cases[$name] acl $prepare[$name] > (Join-Path $dir 'prepare.json') 2> (Join-Path $dir 'prepare-stderr.txt')
        $raw = & $exePath --db $db scenario "examples/$name.scenario.json" 2> (Join-Path $dir 'stderr.txt')
    } else {
    $raw = & $exePath --db $db --pack $cases[$name] scenario "examples/$name.scenario.json" 2> (Join-Path $dir 'stderr.txt')
    }
    $code = $LASTEXITCODE
    $ErrorActionPreference = 'Stop'
    $ms = [int]((Get-Date) - $started).TotalMilliseconds
    [IO.File]::WriteAllText($json, ($raw -join "`n"))
    $entry = [ordered]@{ pack = $cases[$name]; exit = $code; wall_ms = $ms }
    try {
        $r = ($raw -join "`n") | ConvertFrom-Json
        $entry.ok = $r.ok
        $entry.ticks = $r.ticks
        $entry.state_hash = $r.state_hash
        $entry.failures = @($r.failures).Count
    } catch { $entry.parse_error = $_.Exception.Message }
    $summary.cases[$name] = $entry
    Write-Host ("{0,-20} exit={1} ok={2} hash={3} {4}ms" -f $name, $code, $entry.ok, $entry.state_hash, $ms)
}
[IO.File]::WriteAllText((Join-Path $Out 'summary.json'), ($summary | ConvertTo-Json -Depth 6))
