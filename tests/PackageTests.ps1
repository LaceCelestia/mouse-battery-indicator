[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$PackagePath,
    [string]$HashPath
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$assertionCount = 0

function Assert-Package {
    param([bool]$Condition, [string]$Message)
    if (-not $Condition) {
        throw "Package test failed: $Message"
    }
    $script:assertionCount++
}

$projectDirectory = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$PackagePath = [System.IO.Path]::GetFullPath((Resolve-Path -LiteralPath $PackagePath).ProviderPath)
if ([string]::IsNullOrWhiteSpace($HashPath)) {
    $HashPath = "$PackagePath.sha256"
}
$HashPath = [System.IO.Path]::GetFullPath((Resolve-Path -LiteralPath $HashPath).ProviderPath)
$packageName = [System.IO.Path]::GetFileName($PackagePath)
$firstStepsRelativePath = 'docs/' + (-join [char[]]@(0x306F, 0x3058, 0x3081, 0x306B)) + '.txt'
$expectedEntries = @('MouseBatteryIndicator.exe', 'README.md', $firstStepsRelativePath)

Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [System.IO.Compression.ZipFile]::OpenRead($PackagePath)
try {
    $entryNames = @($archive.Entries | ForEach-Object { $_.FullName })
    Assert-Package ($entryNames.Count -eq $expectedEntries.Count) 'The ZIP must contain only the three approved distribution files.'
    foreach ($expectedEntry in $expectedEntries) {
        Assert-Package (@($entryNames | Where-Object { $_ -ceq $expectedEntry }).Count -eq 1) "The ZIP must contain exactly one $expectedEntry entry, preserving Unicode names."
    }
    foreach ($entry in $archive.Entries) {
        Assert-Package ($entry.Length -gt 0) "The packaged file must not be empty: $($entry.FullName)"
        Assert-Package ($entry.FullName -notmatch '(^[\\/]|^[A-Za-z]:|(^|[\\/])\.\.([\\/]|$))') 'All ZIP entries must be safe relative paths.'
    }
}
finally {
    $archive.Dispose()
}

$actualHash = (Get-FileHash -LiteralPath $PackagePath -Algorithm SHA256).Hash.ToLowerInvariant()
$hashRecord = [System.IO.File]::ReadAllText($HashPath).TrimEnd([char]13, [char]10)
Assert-Package ($hashRecord -ceq "$actualHash  $packageName") 'The SHA256 sidecar must match both the archive contents and its exact file name.'

$workDirectory = Join-Path $projectDirectory '.work'
New-Item -ItemType Directory -Path $workDirectory -Force | Out-Null
$extractionDirectory = Join-Path $workDirectory ('package-test-' + [Guid]::NewGuid().ToString('N'))
try {
    [System.IO.Compression.ZipFile]::ExtractToDirectory($PackagePath, $extractionDirectory)
    Assert-Package ((Test-Path -LiteralPath $extractionDirectory -PathType Container)) 'The ZIP must extract into a separate directory.'
    $extractedFiles = @(Get-ChildItem -LiteralPath $extractionDirectory -Recurse -File)
    Assert-Package ($extractedFiles.Count -eq $expectedEntries.Count) 'Extraction must not introduce additional files.'
    foreach ($expectedEntry in $expectedEntries) {
        Assert-Package ((Test-Path -LiteralPath (Join-Path $extractionDirectory $expectedEntry) -PathType Leaf)) "The extracted file must exist: $expectedEntry"
    }

    $extractedExecutable = Join-Path $extractionDirectory 'MouseBatteryIndicator.exe'
    $fileVersionInfo = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($extractedExecutable)
    Assert-Package ($fileVersionInfo.InternalName -ceq 'MouseBatteryIndicator') 'The executable identity must be MouseBatteryIndicator; renaming a legacy executable is not sufficient.'
    $versionMatch = [regex]::Match($packageName, '^MouseBatteryIndicator-v(\d+\.\d+\.\d+(?:\.\d+)?)-windows\.zip$')
    Assert-Package $versionMatch.Success 'The ZIP name must identify the product, file version, and Windows platform.'
    $versionInName = [Version]$versionMatch.Groups[1].Value
    $normalizedRevision = [Math]::Max(0, $versionInName.Revision)
    Assert-Package ($fileVersionInfo.FileMajorPart -eq $versionInName.Major -and $fileVersionInfo.FileMinorPart -eq $versionInName.Minor -and $fileVersionInfo.FileBuildPart -eq $versionInName.Build -and $fileVersionInfo.FilePrivatePart -eq $normalizedRevision) 'The executable file version must match the package file name.'
    Assert-Package ($fileVersionInfo.OriginalFilename -ceq 'MouseBatteryIndicator.exe') 'The original executable filename in Windows file properties must use the generic product name.'
    Assert-Package (-not [string]::IsNullOrWhiteSpace($fileVersionInfo.FileDescription) -and $fileVersionInfo.FileDescription -notmatch 'Viper') 'The Windows file description must exist and must not imply Viper-only support.'
    Assert-Package (-not [string]::IsNullOrWhiteSpace($fileVersionInfo.ProductName) -and $fileVersionInfo.ProductName -notmatch 'Viper') 'The Windows product name must exist and must not imply Viper-only support.'

    # Inspect the binary without executing the application or locking the extracted file.
    $executableBytes = [System.IO.File]::ReadAllBytes($extractedExecutable)
    $peOffset = [BitConverter]::ToInt32($executableBytes, 0x3C)
    Assert-Package ([BitConverter]::ToUInt16($executableBytes, $peOffset + 4) -eq 0x8664) 'The executable must be a native x64 Windows binary.'
    $executableText = [System.Text.Encoding]::UTF8.GetString($executableBytes)
    $providerMarkers = [ordered]@{
        'Razer' = 'Local\RazerViperV3BatteryIndicator.HidQuery'
        'Logitech' = 'Local\MouseBatteryIndicator.LogitechQuery'
        'Xenics' = 'Local\MouseBatteryIndicator.XenicsBatteryProbe'
        'Windows' = 'Windows: Bluetooth mouse collections='
    }
    foreach ($provider in $providerMarkers.Keys) {
        Assert-Package ($executableText.Contains($providerMarkers[$provider])) "The distribution must include the $provider provider."
    }

    $buildExecutable = Join-Path $workDirectory 'MouseBatteryIndicator.exe'
    Assert-Package ((Get-FileHash -LiteralPath $extractedExecutable -Algorithm SHA256).Hash -eq (Get-FileHash -LiteralPath $buildExecutable -Algorithm SHA256).Hash) 'The packaged executable must equal the staged build.'
    foreach ($documentName in @('README.md', $firstStepsRelativePath)) {
        $sourceHash = (Get-FileHash -LiteralPath (Join-Path $projectDirectory $documentName) -Algorithm SHA256).Hash
        $extractedHash = (Get-FileHash -LiteralPath (Join-Path $extractionDirectory $documentName) -Algorithm SHA256).Hash
        Assert-Package ($sourceHash -eq $extractedHash) "The packaged document must equal the source document: $documentName"
    }
}
finally {
    if (Test-Path -LiteralPath $extractionDirectory) {
        $resolvedWorkDirectory = [System.IO.Path]::GetFullPath((Resolve-Path -LiteralPath $workDirectory).ProviderPath).TrimEnd('\') + '\'
        $resolvedExtractionDirectory = [System.IO.Path]::GetFullPath((Resolve-Path -LiteralPath $extractionDirectory).ProviderPath)
        if (-not $resolvedExtractionDirectory.StartsWith($resolvedWorkDirectory, [System.StringComparison]::OrdinalIgnoreCase)) {
            throw "Refusing to remove a test directory outside .work: $resolvedExtractionDirectory"
        }
        Remove-Item -LiteralPath $resolvedExtractionDirectory -Recurse -Force
    }
}

Write-Host "Package tests passed: $assertionCount assertions."
