param(
    [string]$Output = (Join-Path $PSScriptRoot 'dist'),
    [string]$OpenSsl = 'C:\Program Files\Git\usr\bin\openssl.exe'
)

$ErrorActionPreference = 'Stop'
$publisher = Join-Path $env:ProgramData 'PulsePublisher'
$key = Join-Path $publisher 'ed25519.pem'
if (!(Test-Path -LiteralPath $key -PathType Leaf)) {
    throw 'The Pulse signing key is unavailable. Run with access to the protected publisher folder.'
}
$manifest = Join-Path $Output 'Pulse-update.json'
$artifact = Join-Path $Output 'Pulse-update.exe'
$metadata = Get-Content -LiteralPath $manifest -Raw | ConvertFrom-Json
$actualHash = (Get-FileHash -LiteralPath $artifact -Algorithm SHA256).Hash.ToLowerInvariant()
if ($metadata.version -notmatch '^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$' -or
    $metadata.sha256 -cne $actualHash) {
    throw 'The release manifest does not describe this executable.'
}
$signature = Join-Path $Output 'Pulse-update.sig'
& $OpenSsl pkeyutl -sign -inkey $key -rawin -in $manifest -out $signature
if ($LASTEXITCODE -or (Get-Item -LiteralPath $signature).Length -ne 64) { throw 'Signing failed.' }
Write-Output $signature
