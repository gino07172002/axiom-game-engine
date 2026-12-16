# Packaged player compositions (engine separation M5, PKG-03). Never touches data/ or the
# real %APPDATA%: every run uses an isolated APPDATA under artifacts\player-composition-<stamp>.
#   1. content/adv packaged with the neutral player (axiom-player-neutral.exe): starts, renders
#      a screenshot, creates its database.
#   2. content/rts packaged with a single-genre player (example rts_player: standard + stats +
#      combat + rts): starts the same way.
#   3. The neutral player swapped into the RTS package, over the saves case 2 left: refused
#      before loading (crash.log names the missing plugins), database and saves unchanged.
# Build first: cargo build -p axiom -p axiom-player-neutral; cargo build -p axiom-player-official --example rts_player
param([int]$Frames = 90, [int]$TimeoutSeconds = 300)
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')
. "$PSScriptRoot\env.ps1"
$repo = (Get-Location).Path
$cli = Join-Path $repo 'target\debug\axiom.exe'
$neutral = Join-Path $repo 'target\debug\axiom-player-neutral.exe'
$rtsPlayer = Join-Path $repo 'target\debug\examples\rts_player.exe'
foreach ($exe in $cli, $neutral, $rtsPlayer) { if (-not (Test-Path $exe)) { throw "$exe missing; see the build line at the top" } }
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$root = (New-Item -ItemType Directory -Force (Join-Path $repo "artifacts\player-composition-$stamp")).FullName
$logs = (New-Item -ItemType Directory -Force (Join-Path $root 'logs')).FullName

function Invoke-Bounded([string]$exe, [string[]]$arguments, [string]$stage) {
    $out = Join-Path $logs "$stage.out.txt"
    $err = Join-Path $logs "$stage.err.txt"
    $quoted = ($arguments | ForEach-Object { if ($_ -match '[\s"]') { '"' + $_ + '"' } else { $_ } }) -join ' '
    $proc = Start-Process -FilePath $exe -ArgumentList $quoted -WorkingDirectory $root -PassThru -NoNewWindow `
        -RedirectStandardOutput $out -RedirectStandardError $err
    $null = $proc.Handle
    if (-not $proc.WaitForExit($TimeoutSeconds * 1000)) {
        try { $proc.Kill() } catch {}
        throw "timeout after $TimeoutSeconds s: $stage"
    }
    $proc.WaitForExit()
    [pscustomobject]@{ code = $proc.ExitCode; out = $out; err = $err }
}
function Invoke-Package([string]$pack, [string]$player, [string]$stage) {
    $out = Join-Path $root "dist\$stage"
    $run = Invoke-Bounded $cli @('--pack', (Resolve-Path $pack).Path, 'package', '--out', $out, '--player', $player) "package-$stage"
    $json = @(Get-Content $run.out -Encoding UTF8) + @(Get-Content $run.err -Encoding UTF8) |
        Where-Object { "$_".StartsWith('{') } | Select-Object -Last 1
    $report = $json | ConvertFrom-Json
    if (-not $report.ok) { throw "package $stage failed: $json" }
    $report | Add-Member -NotePropertyName dir -NotePropertyValue $out
    # game.json omits an empty plugin list.
    $game = [IO.File]::ReadAllText((Join-Path $out "game.json")) | ConvertFrom-Json
    $report | Add-Member -Force -NotePropertyName plugins -NotePropertyValue @($game.plugins | Where-Object { $_ })
    $report
}
function Invoke-Player([string]$exe, [string]$appdata, [string]$stage) {
    $shot = Join-Path $root "$stage.png"
    $saved = $env:APPDATA
    $env:APPDATA = $appdata
    $env:AXIOM_PLAYER_NO_DIALOG = '1'
    try { $run = Invoke-Bounded $exe @('--smoke-frames', "$Frames", '--screenshot', $shot) "player-$stage" }
    finally { $env:APPDATA = $saved; Remove-Item Env:AXIOM_PLAYER_NO_DIALOG -ErrorAction SilentlyContinue }
    $run | Add-Member -NotePropertyName shot -NotePropertyValue $shot
    $run
}
function Get-Digest([string]$dir) {
    (Get-ChildItem -Recurse -File $dir | Sort-Object FullName | ForEach-Object {
        $_.Name + '=' + (Get-FileHash -Algorithm SHA256 $_.FullName).Hash }) -join '|'
}
$report = [ordered]@{}

# 1. Neutral player, data-only ADV.
$adv = Invoke-Package 'content\adv' $neutral 'adv-neutral'
if ($adv.plugins.Count -ne 0) { throw "adv needs plugins: $($adv.plugins -join ',')" }
$appAdv = (New-Item -ItemType Directory -Force (Join-Path $root 'appdata\adv')).FullName
$run = Invoke-Player (Join-Path $adv.dir $adv.exe) $appAdv 'adv-neutral'
if ($run.code -ne 0 -or -not (Test-Path $run.shot)) { throw "neutral ADV player failed ($($run.code)): $(Get-Content -Raw $run.err)" }
if (-not (Test-Path (Join-Path $appAdv "Axiom\$($adv.id)\world.sqlite"))) { throw 'neutral ADV player created no database' }
$report.neutral_adv = @{ code = $run.code; screenshot = $run.shot; plugins = $adv.plugins }

# 2. Single-genre RTS player.
$rts = Invoke-Package 'content\rts' $rtsPlayer 'rts-single'
$appRts = (New-Item -ItemType Directory -Force (Join-Path $root 'appdata\rts')).FullName
$run = Invoke-Player (Join-Path $rts.dir $rts.exe) $appRts 'rts-single'
if ($run.code -ne 0 -or -not (Test-Path $run.shot)) { throw "single-genre RTS player failed ($($run.code)): $(Get-Content -Raw $run.err)" }
$gameData = Join-Path $appRts "Axiom\$($rts.id)"
if (-not (Test-Path (Join-Path $gameData 'world.sqlite'))) { throw 'RTS player created no database' }
$report.single_rts = @{ code = $run.code; screenshot = $run.shot; plugins = $rts.plugins }

# 3. The neutral player in the RTS package: refused, existing data untouched.
$saves = New-Item -ItemType Directory -Force (Join-Path $gameData 'saves')
Set-Content -Path (Join-Path $saves 'slot-a.json') -Value '{"marker":"existing save"}' -Encoding ascii
Get-ChildItem $gameData -Filter 'crash*.log' | Remove-Item
$before = Get-Digest $gameData
Copy-Item -Force $neutral (Join-Path $rts.dir $rts.exe)
$run = Invoke-Player (Join-Path $rts.dir $rts.exe) $appRts 'rts-neutral'
if ($run.code -eq 0) { throw 'the neutral player ran a game that needs plugins it lacks' }
$crash = Get-ChildItem $gameData -Filter 'crash*.log' | Select-Object -First 1
if (-not $crash) { throw 'no crash.log for the refused launch' }
$message = Get-Content -Raw $crash.FullName
foreach ($plugin in $rts.plugins) { if ($message -notmatch [regex]::Escape($plugin)) { throw "crash.log does not name $plugin`: $message" } }
Remove-Item $crash.FullName
$after = Get-Digest $gameData
if ($after -ne $before) { throw "the refused launch changed the game's data: $before -> $after" }
$report.missing_plugin = @{ code = $run.code; crash_log = $message.Trim(); data_unchanged = $true }

$json = $report | ConvertTo-Json -Depth 5
[IO.File]::WriteAllText((Join-Path $root 'report.json'), $json)
Write-Output "PASS: neutral ADV, single-genre RTS, missing-plugin refusal with data unchanged. Report: $root\report.json"
