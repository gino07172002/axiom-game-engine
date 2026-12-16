param([switch]$Release)
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')
. "$PSScriptRoot\env.ps1"
# The engine default is a neutral empty world: seed a new data/world.sqlite with the FPS demo.
$seed = if (Test-Path 'data/world.sqlite') { @() } else { @('--pack', 'content/fps') }
if ($Release) { cargo run --release -p axiom -- @seed play } else { cargo run -p axiom -- @seed play }
exit $LASTEXITCODE
