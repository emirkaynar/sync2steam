$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
$metadata = cargo metadata --manifest-path "$root/Cargo.toml" --locked --offline --no-deps --format-version 1 | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { throw 'Could not read Cargo metadata.' }
$versions = @($metadata.packages.version | Sort-Object -Unique)
if ($versions.Count -ne 1) { throw 'Workspace package versions disagree.' }
$version = $versions[0]
$executable = Join-Path $metadata.target_directory 'release/sync2steam.exe'
$license = Join-Path $root 'LICENSE'
$name = "sync2steam-$version-windows-x64.zip"

if (!(Test-Path -LiteralPath $executable -PathType Leaf)) {
    throw 'Build the Windows release with cargo build --release --locked -p sync2steam-app first.'
}

$stagingDir = Join-Path $metadata.target_directory ("package-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $stagingDir | Out-Null
$notices = Join-Path $stagingDir 'THIRD-PARTY-NOTICES.txt'
$archive = Join-Path $stagingDir $name
try {
    & "$PSScriptRoot/write-third-party-notices.ps1" -OutputPath $notices
    Compress-Archive -LiteralPath $executable, $license, $notices -DestinationPath $archive
    $digest = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
    & "$PSScriptRoot/test-windows-package.ps1" -Archive $archive -Version $version -Sha256 $digest -Original $executable
    $destination = Join-Path $metadata.target_directory $name
    Move-Item -LiteralPath $archive -Destination $destination -Force
    [System.IO.File]::WriteAllText((Join-Path $metadata.target_directory 'SHA256SUMS'), "$digest  $name`n")
    Get-Item -LiteralPath $destination
} finally {
    foreach ($file in $notices, $archive) {
        if (Test-Path -LiteralPath $file) { Remove-Item -LiteralPath $file }
    }
    [System.IO.Directory]::Delete($stagingDir)
}
