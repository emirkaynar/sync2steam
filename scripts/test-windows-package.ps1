param(
    [Parameter(Mandatory)] [string]$Archive,
    [Parameter(Mandatory)] [string]$Version,
    [Parameter(Mandatory)] [string]$Sha256,
    [string]$Original
)

$ErrorActionPreference = 'Stop'

# PowerShell can return from a GUI-subsystem executable before it writes to stdout.
function Invoke-PackagedCommand([string]$Executable, [string]$Flag) {
    $start = [System.Diagnostics.ProcessStartInfo]::new($Executable, $Flag)
    $start.UseShellExecute = $false
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $process = [System.Diagnostics.Process]::Start($start)
    try {
        $output = $process.StandardOutput.ReadToEndAsync()
        $errors = $process.StandardError.ReadToEndAsync()
        if (!$process.WaitForExit(30000)) {
            $process.Kill()
            $process.WaitForExit()
            throw "Packaged $Flag timed out."
        }
        if ($process.ExitCode -ne 0 -or $errors.Result) { throw "Packaged $Flag failed. $($errors.Result)" }
        return $output.Result.TrimEnd()
    } finally {
        $process.Dispose()
    }
}

$Archive = (Resolve-Path -LiteralPath $Archive).Path
if ((Get-FileHash -LiteralPath $Archive -Algorithm SHA256).Hash -ne $Sha256) {
    throw 'Archive checksum mismatch.'
}

$files = @('LICENSE', 'THIRD-PARTY-NOTICES.txt', 'sync2steam.exe')
$temp = [System.IO.Directory]::CreateTempSubdirectory('sync2steam-check-').FullName
try {
    $zip = [System.IO.Compression.ZipFile]::OpenRead($Archive)
    try {
        if ($zip.Entries.Count -ne $files.Count -or (Compare-Object $files $zip.Entries.FullName -CaseSensitive)) {
            throw 'Unexpected ZIP contents.'
        }
        foreach ($entry in $zip.Entries) {
            if (!$entry.Length) { throw "Empty file in package: $($entry.FullName)" }
            [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $temp $entry.FullName))
        }
    } finally {
        $zip.Dispose()
    }

    $exe = Join-Path $temp 'sync2steam.exe'
    if ($Original -and (Get-FileHash -LiteralPath $exe).Hash -ne (Get-FileHash -LiteralPath $Original).Hash) {
        throw 'Packaged executable differs from the release build.'
    }
    # A headless build can have the same version and output path as the desktop build.
    $reader = [System.Reflection.PortableExecutable.PEReader]::new([System.IO.File]::OpenRead($exe))
    try {
        if ($reader.PEHeaders.CoffHeader.Machine -ne 'Amd64' -or $reader.PEHeaders.PEHeader.Subsystem -ne 'WindowsGui') {
            throw 'Expected the Windows x64 desktop build.'
        }
    } finally {
        $reader.Dispose()
    }
    $info = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($exe)
    foreach ($field in 'File', 'Product') {
        $numeric = ('Major', 'Minor', 'Build', 'Private' | ForEach-Object { $info."${field}${_}Part" }) -join '.'
        if ($info."${field}Version" -cne $Version -or $numeric -cne "$Version.0") {
            throw "Unexpected $field version. Rebuild Sync2Steam $Version before packaging."
        }
    }
    $reported = Invoke-PackagedCommand $exe --version
    if ($reported -cne "Sync2Steam $Version") { throw 'Unexpected CLI version.' }
    $usage = Invoke-PackagedCommand $exe --help
    if ($usage -notmatch '^Usage: sync2steam') { throw 'CLI help failed.' }
} finally {
    foreach ($file in $files) { [System.IO.File]::Delete((Join-Path $temp $file)) }
    [System.IO.Directory]::Delete($temp)
}
