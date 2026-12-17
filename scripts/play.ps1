param([switch]$Release)
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')
. "$PSScriptRoot\env.ps1"
# The engine default is a neutral empty world: a NEW data/world.sqlite starts from the FPS demo.
# --seed-pack never changes an existing database (decided when the database is opened, not here).
if ($Release) { cargo run --release -p axiom -- --seed-pack content/fps play } else { cargo run -p axiom -- --seed-pack content/fps play }
exit $LASTEXITCODE
