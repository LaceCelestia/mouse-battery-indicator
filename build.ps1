[CmdletBinding()]
param(
    [switch]$Test,
    [switch]$StageOnly
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$projectDirectory = $PSScriptRoot
$cargo = Get-Command cargo.exe -ErrorAction SilentlyContinue
if ($null -eq $cargo) {
    throw 'Rust is required. Install it from https://rustup.rs (with the Visual Studio C++ build tools), then rerun this script. This script does not download or install build tools.'
}

$outputDirectory = Join-Path $projectDirectory 'dist'
$workDirectory = Join-Path $projectDirectory '.work'
New-Item -ItemType Directory -Path $outputDirectory -Force | Out-Null
New-Item -ItemType Directory -Path $workDirectory -Force | Out-Null

$manifestPath = Join-Path $projectDirectory 'Cargo.toml'
if ($Test) {
    # Protocol, settings, history and UI rendering tests. None of them access mouse hardware.
    & $cargo.Source test --release --locked --manifest-path $manifestPath
    if ($LASTEXITCODE -ne 0) {
        throw "Tests failed (exit code $LASTEXITCODE)."
    }
}

& $cargo.Source build --release --locked --manifest-path $manifestPath
if ($LASTEXITCODE -ne 0) {
    throw "Application build failed (exit code $LASTEXITCODE)."
}

$builtExecutable = Join-Path $projectDirectory 'target\release\MouseBatteryIndicator.exe'
if (-not (Test-Path -LiteralPath $builtExecutable -PathType Leaf)) {
    throw "The build did not produce $builtExecutable"
}
$stagedExecutable = Join-Path $workDirectory 'MouseBatteryIndicator.exe'
$outputExecutable = Join-Path $outputDirectory 'MouseBatteryIndicator.exe'
Copy-Item -LiteralPath $builtExecutable -Destination $stagedExecutable -Force
if ($StageOnly) {
    Write-Host "Staged: $stagedExecutable"
}
else {
    Copy-Item -LiteralPath $stagedExecutable -Destination $outputExecutable -Force
    Write-Host "Built: $outputExecutable"
}
