param(
    [string]$Source,
    [string]$HappPath,
    [switch]$Plan,
    [switch]$NonInteractive,
    [switch]$PauseOnFailure,
    [string]$OwnerSid = ([Security.Principal.WindowsIdentity]::GetCurrent().User.Value)
)

$ErrorActionPreference = 'Stop'

function Select-InstallPath {
    param([string]$Name, [string]$Requested, [string[]]$Candidates, [scriptblock]$Validate)
    if (!$Requested) {
        $found = $Candidates | Where-Object { $_ -and (& $Validate $_) } | Select-Object -First 1
        if ($NonInteractive) {
            $Requested = $found
        } elseif ($found) {
            Write-Host "$Name found: $found"
            $Requested = Read-Host 'Press Enter to use it or enter another folder'
            if (!$Requested) { $Requested = $found }
        } else {
            $Requested = Read-Host "Enter the folder containing $Name"
        }
    }
    if (!$Requested) { throw "$Name folder is required." }
    $path = (Resolve-Path -LiteralPath $Requested.Trim().Trim('"')).ProviderPath
    if (& $Validate $path) { return $path }
    throw "Invalid $Name folder: $path"
}

function Get-HappCandidates {
    foreach ($key in @(
        'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*',
        'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*',
        'HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*'
    )) {
        Get-ItemProperty -Path $key -ErrorAction SilentlyContinue |
            Where-Object { $_.DisplayName -match '^Happ(?:\s|$)' } |
            ForEach-Object {
                $_.InstallLocation
                if ($_.DisplayIcon -match '^\s*"?(.+?\.exe)"?(?:,-?\d+)?\s*$') {
                    Split-Path -Path $Matches[1] -Parent
                }
            }
    }
    Join-Path $env:LOCALAPPDATA 'Programs\Happ'
    Join-Path $env:LOCALAPPDATA 'Happ'
    foreach ($folder in @($env:ProgramFiles, [Environment]::GetEnvironmentVariable('ProgramFiles(x86)'))) {
        if ($folder) { Join-Path $folder 'Happ' }
    }
    foreach ($disk in [IO.DriveInfo]::GetDrives()) {
        if ($disk.DriveType -eq [IO.DriveType]::Fixed) { Join-Path $disk.Name 'Happ' }
    }
}

function Get-ProfilePlan {
    param([string]$From, [string]$Destination)
    $ranges = @{ tcp = '12'; udp = '12' }
    $filterPath = Join-Path $From 'utils\game_filter.enabled'
    if (Test-Path -LiteralPath $filterPath -PathType Leaf) {
        $filter = @{}
        foreach ($line in Get-Content -LiteralPath $filterPath) {
            if ($line -match '^\s*(mode|tcp|udp)\s*=\s*(\S+)\s*$') {
                $filter[$Matches[1]] = $Matches[2]
            }
        }
        foreach ($proto in 'tcp', 'udp') {
            if ($filter.mode -in 'all', $proto -and $filter[$proto] -match '^\d+(?:-\d+)?(?:,\d+(?:-\d+)?)*$') {
                $ranges[$proto] = $filter[$proto]
            }
        }
    }

    Get-ChildItem -LiteralPath $From -Filter 'general*.bat' -File | Sort-Object {
        if ($_.BaseName -match '^general \(ALT(\d*)\)$') {
            if ($Matches[1]) { [int]$Matches[1] } else { 1 }
        } elseif ($_.BaseName -eq 'general') { 999 } else { 100 }
    }, BaseName | ForEach-Object {
        $file = $_
        $label = if ($file.BaseName -match '^general \((.+)\)$') { $Matches[1] } else { $file.BaseName }
        try {
            if ($label -notmatch '^[A-Za-z0-9_. -]+$') { throw 'unsupported profile name' }
            $body = Get-Content -LiteralPath $file.FullName -Raw
            $lines = $body -replace '\^[ \t]*\r?\n[ \t]*', ' '
            if ($lines -notmatch '(?im)^[^\r\n]*"%BIN%winws\.exe"[ \t]+(--wf-[^\r\n]+)\r?$') {
                throw 'winws arguments not found'
            }
            $arg = $Matches[1].Trim()
            foreach ($ref in [regex]::Matches($arg, '(?i)%(BIN|LISTS)%([^"%]+)')) {
                $dir = $ref.Groups[1].Value.ToLowerInvariant()
                $leaf = $ref.Groups[2].Value
                if ($leaf -match '[\\/:]' -or !(Test-Path -LiteralPath (Join-Path $From "$dir\$leaf") -PathType Leaf)) {
                    throw "missing or unsupported file reference: $leaf"
                }
            }
            $arg = $arg.Replace('%BIN%', "$Destination\bin\").Replace('%LISTS%', "$Destination\lists\")
            $arg = $arg.Replace('%GameFilterTCP%', $ranges.tcp).Replace('%GameFilterUDP%', $ranges.udp)
            if ($arg -match '[%\r\n]' -or ([regex]::Matches($arg, '"').Count % 2 -ne 0)) {
                throw 'unsupported variables or quotes'
            }
            [pscustomobject]@{
                Label = $label
                Service = "HappRelay-$($label -replace ' ', '_')"
                Command = '"' + "$Destination\bin\winws.exe" + '" ' + $arg
            }
        } catch {
            Write-Warning "Skipped $($file.Name) - $($_.Exception.Message)"
        }
    }
}

function Initialize-ServiceConfiguration {
    if ('HappRelayServiceConfiguration' -as [type]) { return }
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Principal;

public static class HappRelayServiceConfiguration {
    const uint Connect = 1;
    const uint ChangeConfig = 2;
    const uint ManualStart = 3;
    const uint NoChange = uint.MaxValue;
    const uint ReadControl = 0x20000;
    const uint WriteDacl = 0x40000;
    const uint DaclSecurityInformation = 4;
    const int InsufficientBuffer = 122;
    const int ProfileControlRights = 0x34; // SERVICE_QUERY_STATUS | SERVICE_START | SERVICE_STOP

    [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern IntPtr OpenSCManager(string machine, string database, uint access);

    [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern IntPtr OpenService(IntPtr manager, string name, uint access);

    [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern bool ChangeServiceConfig(IntPtr service, uint serviceType,
        uint startType, uint errorControl, string command, string loadOrderGroup,
        IntPtr tag, string dependencies, string account, string password, string displayName);

    [DllImport("advapi32.dll")]
    static extern bool CloseServiceHandle(IntPtr handle);

    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool QueryServiceObjectSecurity(IntPtr service, uint securityInformation,
        [Out] byte[] descriptor, uint size, out uint required);

    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool SetServiceObjectSecurity(IntPtr service, uint securityInformation,
        byte[] descriptor);

    public static void SetCommand(string name, string command) {
        IntPtr manager = OpenSCManager(null, null, Connect);
        if (manager == IntPtr.Zero) throw new Win32Exception(Marshal.GetLastWin32Error());
        try {
            IntPtr service = OpenService(manager, name, ChangeConfig);
            if (service == IntPtr.Zero) throw new Win32Exception(Marshal.GetLastWin32Error());
            try {
                if (!ChangeServiceConfig(service, NoChange, ManualStart, NoChange,
                    command, null, IntPtr.Zero, null, null, null, null)) {
                    throw new Win32Exception(Marshal.GetLastWin32Error());
                }
            } finally {
                CloseServiceHandle(service);
            }
        } finally {
            CloseServiceHandle(manager);
        }
    }

    static byte[] ReadDacl(IntPtr manager, string name) {
        IntPtr service = OpenService(manager, name, ReadControl);
        if (service == IntPtr.Zero) throw new Win32Exception(Marshal.GetLastWin32Error());
        try {
            uint required;
            if (!QueryServiceObjectSecurity(service, DaclSecurityInformation, null, 0, out required)) {
                int error = Marshal.GetLastWin32Error();
                if (error != InsufficientBuffer) throw new Win32Exception(error);
            }
            byte[] descriptor = new byte[required];
            if (!QueryServiceObjectSecurity(service, DaclSecurityInformation,
                descriptor, (uint)descriptor.Length, out required)) {
                throw new Win32Exception(Marshal.GetLastWin32Error());
            }
            return descriptor;
        } finally {
            CloseServiceHandle(service);
        }
    }

    public static void GrantProfileControl(string name, string ownerSid) {
        SecurityIdentifier owner = new SecurityIdentifier(ownerSid);
        IntPtr manager = OpenSCManager(null, null, Connect);
        if (manager == IntPtr.Zero) throw new Win32Exception(Marshal.GetLastWin32Error());
        try {
            RawSecurityDescriptor descriptor = new RawSecurityDescriptor(ReadDacl(manager, name), 0);
            RawAcl acl = descriptor.DiscretionaryAcl;
            if (acl == null) return;

            int granted = 0;
            int insertAt = acl.Count;
            for (int i = 0; i < acl.Count; i++) {
                GenericAce entry = acl[i];
                if (entry.IsInherited && insertAt == acl.Count) insertAt = i;
                CommonAce ace = entry as CommonAce;
                if (ace != null && ace.AceType == AceType.AccessAllowed
                    && (ace.AceFlags & AceFlags.InheritOnly) == 0 && owner.Equals(ace.SecurityIdentifier)) {
                    granted |= ace.AccessMask;
                }
            }
            int needed = ProfileControlRights & ~granted;
            if (needed == 0) return;
            acl.InsertAce(insertAt, new CommonAce(AceFlags.None, AceQualifier.AccessAllowed,
                needed, owner, false, null));
            byte[] updated = new byte[descriptor.BinaryLength];
            descriptor.GetBinaryForm(updated, 0);

            IntPtr service = OpenService(manager, name, WriteDacl);
            if (service == IntPtr.Zero) throw new Win32Exception(Marshal.GetLastWin32Error());
            try {
                if (!SetServiceObjectSecurity(service, DaclSecurityInformation, updated)) {
                    throw new Win32Exception(Marshal.GetLastWin32Error());
                }
            } finally {
                CloseServiceHandle(service);
            }
        } finally {
            CloseServiceHandle(manager);
        }
    }
}
'@
}

try {
    $app = Join-Path $PSScriptRoot 'HappRelay.exe'
    if (!$Plan -and !(Test-Path -LiteralPath $app -PathType Leaf)) {
        throw 'Download the HappRelay Windows ZIP from https://github.com/vebryk/HappRelay/releases and extract it before running Install.cmd. The source ZIP does not contain HappRelay.exe.'
    }
    $root = Join-Path $env:ProgramFiles 'HappRelay'
    $zapretCandidates = @($PSScriptRoot, (Join-Path $PSScriptRoot 'zapret'))
    if ($env:USERPROFILE) {
        foreach ($folder in 'Downloads', 'Desktop', 'Documents') {
            $search = Join-Path $env:USERPROFILE $folder
            $zapretCandidates += Get-ChildItem -LiteralPath $search -Directory -Filter '*zapret*' -ErrorAction SilentlyContinue |
                Sort-Object LastWriteTime -Descending | Select-Object -ExpandProperty FullName
        }
    }
    $Source = Select-InstallPath 'Zapret' $Source $zapretCandidates {
        param($dir)
        (Test-Path -LiteralPath (Join-Path $dir 'bin\winws.exe') -PathType Leaf) -and
            (Test-Path -LiteralPath (Join-Path $dir 'lists') -PathType Container) -and
            [bool](Get-ChildItem -LiteralPath $dir -Filter 'general*.bat' -File | Select-Object -First 1)
    }
    $savedHappPath = Join-Path $root 'happ-path.txt'
    $happCandidates = @()
    if (Test-Path -LiteralPath $savedHappPath -PathType Leaf) {
        $happCandidates += (Get-Content -LiteralPath $savedHappPath -Raw).Trim()
    }
    $happCandidates += @(Get-HappCandidates)
    $HappPath = Select-InstallPath 'Happ' $HappPath $happCandidates {
        param($dir)
        (Test-Path -LiteralPath (Join-Path $dir 'core\xray.exe') -PathType Leaf) -or
            (Test-Path -LiteralPath (Join-Path $dir 'tun\sing-box.exe') -PathType Leaf)
    }

    $profiles = @(Get-ProfilePlan $Source $root)
    if (!$profiles.Count) { throw 'No compatible Zapret profiles found.' }
    if ($profiles.Service | Group-Object | Where-Object Count -GT 1) { throw 'Duplicate profile names.' }
    Write-Host "Zapret: $Source"
    Write-Host "Happ:   $HappPath"
    Write-Host "$($profiles.Count) compatible profiles: $($profiles.Label -join ', ')"
    foreach ($core in 'core\xray.exe', 'tun\sing-box.exe') {
        if (!(Test-Path -LiteralPath (Join-Path $HappPath $core) -PathType Leaf)) {
            Write-Warning "Core missing: $core. Its server types will be unavailable."
        }
    }
    if ($Plan) { return }

    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $admin = ([Security.Principal.WindowsPrincipal]$identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
    if (!$admin) {
        $quotedScript = $PSCommandPath.Replace("'", "''")
        $quotedSource = $Source.Replace("'", "''")
        $quotedHapp = $HappPath.Replace("'", "''")
        $sid = ([Security.Principal.SecurityIdentifier]$OwnerSid).Value
        $invoke = "& '$quotedScript' -Source '$quotedSource' -HappPath '$quotedHapp' -OwnerSid '$sid' -NonInteractive"
        if (!$NonInteractive) { $invoke += ' -PauseOnFailure' }
        $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($invoke))
        $argsForAdmin = "-NoProfile -ExecutionPolicy Bypass -EncodedCommand $encoded"
        $child = Start-Process powershell.exe -Verb RunAs -Wait -PassThru -ArgumentList $argsForAdmin
        if ($child.ExitCode) {
            [Console]::Error.WriteLine("Elevated installer exited with code $($child.ExitCode). See the administrator window for the error.")
            exit $child.ExitCode
        }
        Write-Host 'Happ Relay installed.'
        return
    }

    $existingZapret = Get-Service -Name 'zapret' -ErrorAction SilentlyContinue
    if ($existingZapret -and $existingZapret.Status -ne 'Stopped') {
        throw 'Stop the existing zapret service before installing Happ Relay.'
    }
    Initialize-ServiceConfiguration
    $owner = ([Security.Principal.SecurityIdentifier]$OwnerSid).Translate([Security.Principal.NTAccount]).Value
    New-Item -ItemType Directory -Force -Path $root | Out-Null
    $installed = Join-Path $root 'HappRelay.exe'
    Get-Process -Name 'HappRelay' -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -eq $installed } | ForEach-Object {
            Stop-Process -Id $_.Id -Force
            $_.WaitForExit()
        }
    Get-Service -Name 'HappRelay-*' -ErrorAction SilentlyContinue |
        Where-Object Status -NE Stopped | Stop-Service -Force
    Copy-Item -LiteralPath $app -Destination $installed -Force
    foreach ($dir in 'bin', 'lists') {
        New-Item -ItemType Directory -Force -Path "$root\$dir" | Out-Null
        Get-ChildItem -LiteralPath "$Source\$dir" -File | ForEach-Object {
            $dst = Join-Path "$root\$dir" $_.Name
            if (!(Test-Path -LiteralPath $dst) -or (Get-FileHash -LiteralPath $dst).Hash -ne (Get-FileHash -LiteralPath $_.FullName).Hash) {
                Copy-Item -LiteralPath $_.FullName -Destination $dst -Force
            }
        }
    }

    foreach ($profile in $profiles) {
        $service = Get-Service -Name $profile.Service -ErrorAction SilentlyContinue
        if (!$service) {
            New-Service -Name $profile.Service -BinaryPathName $profile.Command -StartupType Manual -DisplayName "Happ Relay - $($profile.Label)" | Out-Null
        } else {
            try { [HappRelayServiceConfiguration]::SetCommand($profile.Service, $profile.Command) }
            catch {
                $cause = $_.Exception.GetBaseException()
                throw "Could not update $($profile.Service): $($cause.Message) (Win32 $($cause.NativeErrorCode))"
            }
        }

        try { [HappRelayServiceConfiguration]::GrantProfileControl($profile.Service, $OwnerSid) }
        catch {
            $cause = $_.Exception.GetBaseException()
            throw "Could not configure permissions for $($profile.Service): $($cause.Message) (Win32 $($cause.NativeErrorCode))"
        }
    }
    [IO.File]::WriteAllLines((Join-Path $root 'profiles.txt'), [string[]]$profiles.Label)
    [IO.File]::WriteAllText($savedHappPath, $HappPath)

    $action = New-ScheduledTaskAction -Execute $installed -Argument '--tray'
    $settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -MultipleInstances IgnoreNew -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1)
    Register-ScheduledTask -TaskName 'Happ Relay' -Action $action -Trigger (New-ScheduledTaskTrigger -AtLogOn -User $owner) -Settings $settings -User $owner -RunLevel Limited -Force | Out-Null
    Start-ScheduledTask -TaskName 'Happ Relay'
    Write-Host 'Happ Relay installed. Open it from the Windows notification area.'
} catch {
    $message = $_.Exception.Message
    try { $message | Out-File -LiteralPath (Join-Path $env:TEMP 'HappRelay-install-error.txt') -Force }
    catch { }
    [Console]::Error.WriteLine($message)
    if ($PauseOnFailure) { [void](Read-Host 'Press Enter to close this window') }
    exit 1
}
