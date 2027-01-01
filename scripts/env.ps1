$env:CARGO_HOME = Join-Path $PSScriptRoot '..\.tools\cargo'
$env:RUSTUP_HOME = Join-Path $PSScriptRoot '..\.tools\rustup'
$env:TEMP = Join-Path $PSScriptRoot '..\.tools\tmp'
$env:TMP = $env:TEMP
New-Item -ItemType Directory -Force -Path $env:TEMP | Out-Null
$axiomLinker = Join-Path $PSScriptRoot '..\.tools\mingw64\bin'
if (-not (Test-Path (Join-Path $axiomLinker 'gcc.exe'))) { $axiomLinker = 'D:\w64devkit\bin' }
$env:PATH = "$env:CARGO_HOME\bin;$axiomLinker;$env:PATH"

# The tools write UTF-8; without this, captured JSON is read in the console's code page.
# There is nothing to set when the process has no console.
try { [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false) } catch {}
