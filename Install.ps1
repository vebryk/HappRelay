param([string]$OwnerSid = ([Security.Principal.WindowsIdentity]::GetCurrent().User.Value), [string]$Source = "$env:USERPROFILE\Downloads\zapret-discord-youtube-main")
$ErrorActionPreference = 'Stop'
if (!([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    $child = Start-Process powershell.exe -Verb RunAs -WindowStyle Hidden -Wait -PassThru -ArgumentList "-NoProfile -ExecutionPolicy Bypass -File ""$PSCommandPath"" -OwnerSid $OwnerSid -Source ""$Source"""
    exit $child.ExitCode
}
try {
    Remove-Item "$env:TEMP\HappRelay-install-error.txt" -ErrorAction SilentlyContinue
    $root = Join-Path $env:ProgramFiles 'HappRelay'
    $profiles = Get-ChildItem -LiteralPath $Source -Filter 'general*.bat' | Sort-Object {
        if ($_.BaseName -match '^general \(ALT(\d*)\)$') { if ($Matches[1]) { [int]$Matches[1] } else { 1 } }
        elseif ($_.BaseName -eq 'general') { 999 }
        else { 100 }
    }, BaseName
    if (!($profiles.BaseName -contains 'general (ALT13)')) { throw 'ALT13 missing' }
    if (Get-Service zapret -ErrorAction SilentlyContinue) { throw 'Existing zapret service detected' }
    New-Item -ItemType Directory -Force $root | Out-Null
    Stop-Process -Name 'HappRelay' -Force -ErrorAction SilentlyContinue
    Get-Service 'HappRelay-*' -ErrorAction SilentlyContinue | Stop-Service -Force -ErrorAction SilentlyContinue
    try { Stop-Service 'WinDivert' -Force -ErrorAction SilentlyContinue } catch {}
    Start-Sleep -Milliseconds 300
    Copy-Item -LiteralPath "$PSScriptRoot\HappRelay.exe" -Destination $root -Force
    foreach ($dir in 'bin','lists') {
        New-Item -ItemType Directory -Force "$root\$dir" | Out-Null
        Get-ChildItem -LiteralPath "$Source\$dir" -File | ForEach-Object {
            $dst = Join-Path "$root\$dir" $_.Name
            try { Copy-Item -LiteralPath $_.FullName -Destination $dst -Force -ErrorAction Stop }
            catch { if (!(Test-Path $dst)) { throw } }
        }
    }
    $ranges = @{tcp='12';udp='12'}
    if (Test-Path "$Source\utils\game_filter.enabled") {
        $filter = ConvertFrom-StringData (Get-Content "$Source\utils\game_filter.enabled" -Raw)
        foreach ($proto in 'tcp','udp') { if ($filter.mode -in 'all',$proto) { $ranges[$proto]=$filter[$proto] } }
    }
    $names = foreach ($file in $profiles) {
        $label = if ($file.BaseName -eq 'general') { 'general' } elseif ($file.BaseName -match '^general \((.+)\)$') { $Matches[1] } else { $file.BaseName }
        $service = "HappRelay-$($label -replace ' ','_')"
        $body=Get-Content -LiteralPath $file.FullName -Raw
        $pos=$body.IndexOf('--wf-')
        if ($pos -lt 0) { throw "Invalid profile $label" }
        $arg=$body.Substring($pos).Trim() -replace '\^\s*\r?\n',' '
        $arg=$arg.Replace('%BIN%',"$root\bin\").Replace('%LISTS%',"$root\lists\").Replace('%GameFilterTCP%',$ranges.tcp).Replace('%GameFilterUDP%',$ranges.udp)
        if ($arg -match '[%\r\n]') {throw "Unknown profile syntax $label"}
        $path='"'+$root+'\bin\winws.exe" '+$arg
        if (!(Get-Service $service -ErrorAction SilentlyContinue)) {
            New-Service -Name $service -BinaryPathName $path -StartupType Manual -DisplayName "Happ Relay · $label" | Out-Null
        } else { Set-ItemProperty "HKLM:\SYSTEM\CurrentControlSet\Services\$service" ImagePath $path }
        $sddl=(sc.exe sdshow $service | Where-Object {$_ -match '^D:'}).Trim()
        $ace="(A;;CCLCSWRPWPLOCRRC;;;$OwnerSid)"
        if (!$sddl.Contains($ace)) {
            $sddl=$sddl -replace '(S:.*)?$', '$1'
            $idx=$sddl.IndexOf('S:')
            if ($idx -lt 0) {$sddl+=$ace} else {$sddl=$sddl.Insert($idx,$ace)}
            sc.exe sdset $service $sddl | Out-Null
            if ($LASTEXITCODE) {throw "Service permissions: $service"}
        }
        $label
    }
    $names | Set-Content -Encoding utf8 "$root\profiles.txt"
    $owner=([Security.Principal.SecurityIdentifier]$OwnerSid).Translate([Security.Principal.NTAccount]).Value
    $action=New-ScheduledTaskAction -Execute "$root\HappRelay.exe" -Argument '--tray'
    $settings=New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -MultipleInstances IgnoreNew -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1)
    Register-ScheduledTask -TaskName 'Happ Relay' -Action $action -Trigger (New-ScheduledTaskTrigger -AtLogOn -User $owner) -Settings $settings -User $owner -RunLevel Limited -Force | Out-Null
    Start-ScheduledTask -TaskName 'Happ Relay'
} catch { $_ | Out-File "$env:TEMP\HappRelay-install-error.txt"; exit 1 }
