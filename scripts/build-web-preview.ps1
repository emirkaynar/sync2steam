$ErrorActionPreference = 'Stop'

$repo = Split-Path -Parent $PSScriptRoot
$preview = Join-Path $repo 'target/web-preview'
$build = Join-Path $repo 'target/web-preview-build'
$bindgen = Join-Path $repo 'target/web-preview-tools/bin/wasm-bindgen.exe'
$toolchain = 'nightly-2026-10-31'
$target = 'wasm32-unknown-unknown'

function Get-PreviewAsset($Name, $Sha256) {
    $path = Join-Path $preview $Name
    if (-not (Test-Path -LiteralPath $path)) {
        $source = "https://raw.githubusercontent.com/longbridge/gpui-kit/v0.10.0/crates/story-web/fonts/$Name"
        Invoke-WebRequest -Uri $source -OutFile $path
    }
    if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $Sha256) {
        throw "Unexpected checksum for $path. Remove it before rebuilding."
    }
}

Push-Location $repo
$previousDebug = $env:CARGO_PROFILE_DEV_DEBUG
try {
    $lockedBindgen = [regex]::Match((Get-Content Cargo.lock -Raw), '(?m)^name = "wasm-bindgen"\r?\nversion = "([^"]+)"').Groups[1].Value
    if (-not $lockedBindgen) {
        throw 'Could not find wasm-bindgen in Cargo.lock.'
    }
    if (-not (Test-Path -LiteralPath $bindgen) -or (& $bindgen --version) -ne "wasm-bindgen $lockedBindgen") {
        throw "Run cargo install --root target/web-preview-tools --locked --version '=$lockedBindgen' wasm-bindgen-cli."
    }

    $env:CARGO_PROFILE_DEV_DEBUG = '0'
    cargo "+$toolchain" rustc --locked --target-dir $build --target $target -p sync2steam-app --example web_preview --no-default-features --features web-preview -- -C link-arg=-zstack-size=8388608
    if ($LASTEXITCODE -ne 0) { throw 'WASM compilation failed.' }

    New-Item -ItemType Directory -Force $preview | Out-Null
    Get-PreviewAsset 'IBMPlexSans-Regular.ttf' '9CFF0127B191FB3A02F56DEC71AC1E7DEFFC61D2C95F81E4D5850FDB2F11313D'
    Get-PreviewAsset 'OFL.txt' '69219391C699364B1D7901DC91D8C8D1FC03A30E58AD2D30FBBA095F67D70D3D'
    & $bindgen --target web --remove-name-section --no-typescript --out-dir $preview --out-name sync2steam (Join-Path $build "$target/debug/examples/web_preview.wasm")
    if ($LASTEXITCODE -ne 0) { throw 'wasm-bindgen failed.' }

    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'web-preview.html') -Destination (Join-Path $preview 'index.html')
    Write-Output "Preview files are in $preview"
} finally {
    $env:CARGO_PROFILE_DEV_DEBUG = $previousDebug
    Pop-Location
}
