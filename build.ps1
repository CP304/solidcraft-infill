# Builds, checks, tests and packages the Infill plugin: infill.zip (English) and infill-de.zip (German).
# -NoTest skips the plugin tests (they take about half an hour).
param([switch]$NoTest)
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
$cli = if ($env:SOLIDCRAFT_CLI) { $env:SOLIDCRAFT_CLI } elseif (Get-Command solidcraft-cli -ErrorAction SilentlyContinue) { 'solidcraft-cli' } else { Join-Path $env:ProgramFiles 'SolidCraft\solidcraft-cli.exe' }

Push-Location infill-src
$env:RUSTFLAGS = "--remap-path-prefix=$env:USERPROFILE=~ --remap-path-prefix=$PSScriptRoot=."  # no local paths in the wasm
cargo build --release --target wasm32-unknown-unknown
if ($LASTEXITCODE) { throw 'cargo build failed' }
Pop-Location
wasm-tools component new infill-src/target/wasm32-unknown-unknown/release/infill_src.wasm -o infill/infill.wasm
if ($LASTEXITCODE) { throw 'wasm-tools failed' }

& $cli plugin check infill
if ($LASTEXITCODE) { throw 'plugin check failed' }
if (-not $NoTest) {
    & $cli plugin test infill --require-cases
    if ($LASTEXITCODE) { throw 'plugin test failed' }
}

Remove-Item infill.zip -ErrorAction SilentlyContinue
Push-Location infill
# tar writes forward slashes; Windows PowerShell's Compress-Archive writes backslashes, which the installer refuses
& "$env:SystemRoot\System32\tar.exe" -a -c -f ../infill.zip plugin.json infill.wasm icons pictures
Pop-Location
# the German package: the same plugin with lang/de/plugin.json as its manifest
$de = Join-Path ([IO.Path]::GetTempPath()) 'infill-de/infill'
Remove-Item $de -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory $de | Out-Null
Push-Location infill-src
$env:INFILL_LANG = 'de'   # German feature names, compiled in
cargo build --release --target wasm32-unknown-unknown --target-dir target/de
if ($LASTEXITCODE) { throw 'cargo build (de) failed' }
Remove-Item Env:INFILL_LANG
Pop-Location
Copy-Item infill/icons, infill/pictures -Destination $de -Recurse
wasm-tools component new infill-src/target/de/wasm32-unknown-unknown/release/infill_src.wasm -o (Join-Path $de 'infill.wasm')
if ($LASTEXITCODE) { throw 'wasm-tools (de) failed' }
Copy-Item lang/de/plugin.json $de
& $cli plugin check $de
if ($LASTEXITCODE) { throw 'plugin check (de) failed' }
Remove-Item infill-de.zip -ErrorAction SilentlyContinue
Push-Location $de
& "$env:SystemRoot\System32\tar.exe" -a -c -f "$PSScriptRoot/infill-de.zip" plugin.json infill.wasm icons pictures
Pop-Location
Write-Host 'infill.zip and infill-de.zip ready'
