param(
    [string]$Output = (Join-Path $PSScriptRoot 'dist')
)

$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
try {
    cargo build --release --locked
    if ($LASTEXITCODE) { throw 'Pulse build failed.' }
    $version = [regex]::Match((Get-Content Cargo.toml -Raw), '(?m)^version = "(\d+\.\d+\.\d+)"\r?$').Groups[1].Value
    if (!$version) { throw 'Cargo.toml does not contain a stable release version.' }

    if (!(Test-Path -LiteralPath $Output)) { New-Item -ItemType Directory -Path $Output | Out-Null }
    $Output = (Resolve-Path -LiteralPath $Output).ProviderPath
    $binary = Join-Path $PSScriptRoot 'target\release\pulse.exe'
    $asset = Join-Path $Output 'Pulse-update.exe'
    Copy-Item -LiteralPath $binary -Destination $asset -Force
    $metadata = @{
        version = $version
        sha256 = (Get-FileHash -LiteralPath $asset -Algorithm SHA256).Hash.ToLowerInvariant()
    } | ConvertTo-Json -Compress
    $manifest = Join-Path $Output 'Pulse-update.json'
    [IO.File]::WriteAllText($manifest, $metadata, (New-Object Text.UTF8Encoding($false)))

    $zip = Join-Path $Output "Pulse-v$version-windows-x64.zip"
    $files = @('Install.cmd','Install.ps1','README.md')
    Add-Type -AssemblyName System.IO.Compression,System.IO.Compression.FileSystem
    $bundle = [IO.Compression.ZipArchive]::new(
        [IO.File]::Open($zip, [IO.FileMode]::Create, [IO.FileAccess]::Write),
        [IO.Compression.ZipArchiveMode]::Create
    )
    try {
        [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($bundle, $binary, 'Pulse.exe')
        foreach ($file in $files) {
            [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($bundle, (Join-Path $PSScriptRoot $file), $file)
        }
    } finally { $bundle.Dispose() }
    Write-Output $Output
} finally { Pop-Location }
