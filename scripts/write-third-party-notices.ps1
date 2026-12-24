param([Parameter(Mandatory)] [string]$OutputPath)

$ErrorActionPreference = 'Stop'
$destination = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputPath)
$target = 'x86_64-pc-windows-msvc'
$utf8 = [Text.UTF8Encoding]::new($false, $true)
$sections = [Collections.Generic.List[string]]::new()
$texts = [Collections.Generic.Dictionary[string,int]]::new([StringComparer]::Ordinal)

# Cargo tree distinguishes host-only build dependencies and proc macros from
# normal dependencies. Target-filtered metadata locates their locked sources.
function Get-AppTree([string]$Edges) {
    $lines = cargo tree --locked --offline --target $target -p sync2steam-app --edges $Edges --prefix none --format '{p}'
    if ($LASTEXITCODE) { throw 'Could not resolve the locked Windows app tree.' }
    $keys = @{}
    foreach ($line in $lines) {
        if ($line -cnotmatch '^([\w-]+) v(\S+)(?: |$)') { throw "Unexpected Cargo tree entry: $line" }
        $keys["$($Matches[1]) $($Matches[2])"] = $true
    }
    return $keys
}

function Add-Notice([string]$Label, [string]$Content) {
    $content = $Content.Replace("`r`n", "`n").Trim()
    if (!$content) { throw "Empty notice: $Label" }
    if (!$texts.ContainsKey($content)) { $texts.Add($content, $texts.Count + 1) }
    $sections.Add("  $Label [text $($texts[$content])]")
}

Push-Location (Split-Path -Parent $PSScriptRoot)
$previousEncoding = [Console]::OutputEncoding
try {
    [Console]::OutputEncoding = $utf8
    $json = cargo metadata --locked --offline --filter-platform $target --format-version 1
    if ($LASTEXITCODE) { throw 'Could not read locked Windows metadata.' }
    $metadata = $json | ConvertFrom-Json
    $build = Get-AppTree 'normal,build'
    $normal = Get-AppTree 'normal,no-proc-macro'
    $byName = @{}
    foreach ($package in $metadata.packages) {
        $key = "$($package.name) $($package.version)"
        if (!$build.ContainsKey($key)) { continue }
        if ($byName.ContainsKey($key)) { throw "Ambiguous Cargo source for $key" }
        $byName[$key] = $package
    }
    if ($byName.Count -ne $build.Count) { throw 'The dependency tree and Cargo metadata disagree.' }

    $sysroot = rustc --print sysroot
    if ($LASTEXITCODE) { throw 'Could not locate Rust standard library notices.' }
    $rustDocs = Join-Path $sysroot 'share/doc/rust'
    $apache = [IO.File]::ReadAllText((Join-Path $rustDocs 'licenses/Apache-2.0.txt'), $utf8)
    $sections.Add('Sync2Steam third-party notices for Windows x64')
    $sections.Add('The embedded GPUI Kit SVGs include Lucide (ISC) and Feather-derived artwork (MIT). See LICENSE-LUCIDE below. The bundled SQLite engine is in the public domain (https://sqlite.org/copyright.html).')
    $sections.Add('Normal dependencies are candidates for inclusion in the executable. Build-only entries cover build scripts, procedural macros and their dependencies. Full texts follow the inventory.')

    $cueAssets = Join-Path (Split-Path -Parent $PSScriptRoot) 'crates/steam/src/cues/assets'
    $sections.Add("`nSteam artwork cue assets | SIL Open Font License 1.1")
    Add-Notice 'Inter outlines in the artwork badges' ([IO.File]::ReadAllText((Join-Path $cueAssets 'Inter-OFL.txt'), $utf8))
    Add-Notice 'Noto Sans Regular embedded in the fallback portrait renderer' ([IO.File]::ReadAllText((Join-Path $cueAssets 'NotoSans-OFL.txt'), $utf8))

    $keys = [string[]]$byName.Keys
    [Array]::Sort($keys, [StringComparer]::Ordinal)
    foreach ($key in $keys) {
        $p = $byName[$key]
        if ($p.id -in $metadata.workspace_members) { continue }
        if ($p.source -cne 'registry+https://github.com/rust-lang/crates.io-index') { throw "Review new dependency source for $key." }
        $scope = if ($normal.ContainsKey($key)) { 'normal' } else { 'build only' }
        $sections.Add("`n$key ($scope) | $($p.license) | https://crates.io/crates/$($p.name)/$($p.version)")
        if ($p.authors) { $sections.Add('  ' + ($p.authors -join ', ')) }

        $dir = Split-Path $p.manifest_path
        $files = @(Get-ChildItem -LiteralPath $dir -File | Where-Object {
            # LICENSE and COPYING contain an ASCII I, which folds differently in Turkish.
            $_.Name.ToLowerInvariant() -cmatch '^(licen[sc]e|unlicense|copying|copyright|notice|authors|contributors)([.-]|$)'
        } | ForEach-Object Name)
        if ($p.license_file) { $files += $p.license_file }
        # These upstream packages carry additional notices below the root.
        switch ($p.name) {
            'granit-parser' { $files += @(Get-ChildItem -LiteralPath "$dir/.licenses" -File | ForEach-Object { ".licenses/$($_.Name)" }) }
            'regex-syntax'  { $files += 'src/unicode_tables/LICENSE-UNICODE' }
            'rustybuzz'     { $files += 'scripts/ms-use/COPYING' }
            'tracing-core'  { $files += 'src/spin/LICENSE' }
        }
        $files = [string[]]@($files | Select-Object -Unique)
        [Array]::Sort($files, [StringComparer]::Ordinal)
        foreach ($file in $files) {
            Add-Notice $file ([IO.File]::ReadAllText((Join-Path $dir $file), $utf8))
        }
        # Some crate archives omit their project license or include only an asset license.
        if ($p.name -eq 'gpui-kit-assets' -and 'LICENSE-LUCIDE' -cnotin $files) { throw 'Review GPUI Kit asset licenses.' }
        if (!$files.Count -or $p.name -eq 'gpui-kit-assets') {
            if ($p.license -match '(^|OR |/|/ )Apache-2\.0($| OR|/)') {
                Add-Notice 'Apache License, Version 2.0' $apache
            } elseif ($key -ceq 'taffy 0.15.1') {
                # Upstream LICENSE at .cargo_vcs_info.json commit 0064bd54cbe38bf1d8bcd6ec6ab0704d45fb048a.
                Add-Notice 'LICENSE' ([IO.File]::ReadAllText("$PSScriptRoot/notices/taffy-0.15.1-LICENSE.txt", $utf8))
            } elseif ($key -ceq 'harfrust 0.5.2') {
                # Upstream LICENSE at .cargo_vcs_info.json commit efdae3142ab76a2f1524d72cff9e3dfdc5afd7ca.
                Add-Notice 'LICENSE' ([IO.File]::ReadAllText("$PSScriptRoot/notices/harfrust-0.5.2-LICENSE.txt", $utf8))
            } elseif ($key -ceq 'seahash 4.1.0' -and $p.license -ceq 'MIT') {
                $mit = [IO.File]::ReadAllText("$rustDocs/licenses/MIT.txt", $utf8)
                Add-Notice 'MIT License' ($mit.Replace('<year> <copyright holders>', ($p.authors -join ', ')))
            } elseif ($p.name -in 'rust-i18n-support','rust-i18n-macro' -and $p.license -ceq 'MIT') {
                $project = $byName["rust-i18n $($p.version)"]
                $license = Join-Path (Split-Path $project.manifest_path) 'LICENSE'
                Add-Notice 'rust-i18n project LICENSE' ([IO.File]::ReadAllText($license, $utf8))
            } else {
                throw "Review missing upstream license text for $key."
            }
        }
    }
    $sections.Add("`nLICENSE AND NOTICE TEXTS")
    foreach ($entry in ($texts.GetEnumerator() | Sort-Object Value)) {
        $sections.Add("`n[text $($entry.Value)]`n$($entry.Key)")
    }

    # rustc installs the standard library's copyright report even in the minimal profile.
    $sections.Add("`nRUST STANDARD LIBRARY")
    $html = [IO.File]::ReadAllText("$rustDocs/COPYRIGHT-library.html", $utf8)
    $body = [regex]::Replace($html, '<[^>]+>', '')
    $plainText = [Net.WebUtility]::HtmlDecode($body) -replace '(?m)^[ \t]+$','' -replace '(\r?\n){3,}',"`n`n"
    $sections.Add($plainText)
    foreach ($file in (Get-ChildItem -LiteralPath "$rustDocs/licenses" -File | Sort-Object Name)) {
        $sections.Add($file.Name + "`n" + [IO.File]::ReadAllText($file.FullName, $utf8))
    }
    [IO.File]::WriteAllText($destination, (($sections -join "`n").Replace("`r`n", "`n") + "`n"), $utf8)
} finally {
    [Console]::OutputEncoding = $previousEncoding
    Pop-Location
}
