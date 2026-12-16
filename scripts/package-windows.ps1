$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
$release = Join-Path $root 'target/release'
$executable = Join-Path $release 'sync2steam.exe'
$license = Join-Path $root 'LICENSE'
$archive = Join-Path $root 'target/sync2steam-windows-x64.zip'

if (!(Test-Path -LiteralPath $executable -PathType Leaf)) {
    throw 'Build the Windows release with cargo build --release --locked -p sync2steam-app first.'
}

Compress-Archive -LiteralPath $executable, $license -DestinationPath $archive -Force
Get-Item -LiteralPath $archive
