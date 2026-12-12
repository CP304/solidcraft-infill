# Builds, checks, tests and packages the Infill plugin.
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
& $cli plugin test infill --require-cases
if ($LASTEXITCODE) { throw 'plugin test failed' }

Remove-Item infill.zip -ErrorAction SilentlyContinue
Push-Location infill
# tar writes forward slashes; Windows PowerShell's Compress-Archive writes backslashes, which the installer refuses
& "$env:SystemRoot\System32\tar.exe" -a -c -f ../infill.zip plugin.json infill.wasm icons pictures
Pop-Location
Write-Host 'infill.zip ready'
