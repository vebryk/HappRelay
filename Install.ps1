param(
    [string]$Source,
    [string]$HappPath,
    [switch]$Plan,
    [switch]$ChooseZapret,
    [switch]$ReconfigureZapret,
    [switch]$ServicePhase,
    [switch]$FromExplorer,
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
    param([string]$From, [string]$Destination, [string]$ServicePrefix)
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
                Service = "$ServicePrefix$($label -replace ' ', '_')"
                Command = '"' + "$Destination\bin\winws.exe" + '" ' + $arg
            }
        } catch {
            Write-Warning "Skipped $($file.Name) - $($_.Exception.Message)"
        }
    }
}

function Initialize-ServiceConfiguration {
    if ('PulseServiceConfiguration' -as [type]) { return }
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Principal;

public static class PulseServiceConfiguration {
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


function Get-PreviousPulseTasks {
    param([string[]]$PreviousExecutables)
    Get-ScheduledTask -TaskPath '\' -TaskName 'Pulse','Happ Relay' -ErrorAction SilentlyContinue |
        Where-Object { @($_.Actions).Count -eq 1 -and $_.Actions[0].Execute -in $PreviousExecutables }
}

function Initialize-PulseWindows {
    if ('PulseInstallWindows' -as [type]) { return }
    Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class PulseInstallWindows {
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern IntPtr FindWindow(string windowClass, string title);
    [DllImport("user32.dll")]
    public static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32.dll")]
    public static extern bool PostThreadMessage(uint thread, uint message, UIntPtr wParam, IntPtr lParam);
}
"@
}

function Get-PulseWindowProcess {
    param([bool]$Legacy)
    $window = if ($Legacy) {
        [PulseInstallWindows]::FindWindow($null, 'Happ Relay')
    } else {
        [PulseInstallWindows]::FindWindow('PulseWindow', 'Pulse')
    }
    $windowPid = [uint32]0
    $threadId = if ($window -ne [IntPtr]::Zero) {
        [PulseInstallWindows]::GetWindowThreadProcessId($window, [ref]$windowPid)
    } else { 0 }
    [pscustomobject]@{ ProcessId = $windowPid; ThreadId = $threadId }
}

function Close-PulseApplications {
    param([string[]]$Executables)
    Initialize-PulseWindows
    $instances = Get-Process -Name 'Pulse','HappRelay' -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -in $Executables }
    foreach ($instance in $instances) {
        $window = Get-PulseWindowProcess ($instance.Name -eq 'HappRelay')
        if ($window.ProcessId -ne $instance.Id -or ![PulseInstallWindows]::PostThreadMessage($window.ThreadId, 0x0012, [UIntPtr]::Zero, [IntPtr]::Zero)) {
            throw 'Close Pulse from its tray menu before installing.'
        }
        if (!$instance.WaitForExit(10000)) { throw 'Pulse did not finish shutting down.' }
    }
}

function New-PulseDesktopShortcut {
    param([string]$InstalledExe, [string[]]$PreviousExecutables)
    $desktop = [Environment]::GetFolderPath([Environment+SpecialFolder]::DesktopDirectory)
    if (!$desktop -or !(Test-Path -LiteralPath $desktop -PathType Container)) {
        throw 'The Windows desktop folder is unavailable.'
    }

    $shell = New-Object -ComObject WScript.Shell
    $path = Join-Path $desktop 'Pulse.lnk'
    $shortcut = $shell.CreateShortcut($path)
    $pulseTargets = $PreviousExecutables + $InstalledExe
    if ((Test-Path -LiteralPath $path) -and $shortcut.TargetPath -notin $pulseTargets) {
        $path = Join-Path $desktop 'Pulse VPN.lnk'
        $shortcut = $shell.CreateShortcut($path)
        if ((Test-Path -LiteralPath $path) -and $shortcut.TargetPath -notin $pulseTargets) {
            throw 'Both shortcut names are already in use.'
        }
    }

    $shortcut.TargetPath = $InstalledExe
    $shortcut.Arguments = ''
    $shortcut.WorkingDirectory = Split-Path -Parent $InstalledExe
    $shortcut.Description = 'Pulse'
    $shortcut.IconLocation = "$InstalledExe,0"
    $shortcut.Save()
}

function Install-PulseApplication {
    param([string]$SourceExe, [string]$InstalledExe, [string[]]$PreviousExecutables,
        [bool]$EnableStartup)
    Close-PulseApplications ($PreviousExecutables + $InstalledExe)

    $localData = Join-Path $env:LOCALAPPDATA 'Pulse'
    $legacyData = Join-Path $env:LOCALAPPDATA 'HappRelay'
    New-Item -ItemType Directory -Path $localData -Force | Out-Null
    foreach ($name in 'settings.txt','subs.json','hwid.txt','proxy_port.txt') {
        $old = Join-Path $legacyData $name
        $new = Join-Path $localData $name
        if ((Test-Path -LiteralPath $old -PathType Leaf) -and !(Test-Path -LiteralPath $new)) {
            Copy-Item -LiteralPath $old -Destination $new
        }
    }

    $destination = Split-Path -Parent $InstalledExe
    New-Item -ItemType Directory -Path $destination -Force | Out-Null
    $pending = "$InstalledExe.new"
    $backup = "$InstalledExe.previous"
    Copy-Item -LiteralPath $SourceExe -Destination $pending -Force
    $replacing = Test-Path -LiteralPath $InstalledExe -PathType Leaf
    if ($replacing) { [IO.File]::Replace($pending, $InstalledExe, $backup) }
    else { Move-Item -LiteralPath $pending -Destination $InstalledExe }

    $running = $null
    try {
        $running = Start-Process -FilePath $InstalledExe -ArgumentList '--tray' -PassThru
        $started = $false
        for ($i = 0; $i -lt 50; $i++) {
            Start-Sleep -Milliseconds 200
            if ($running.HasExited) { break }
            $window = Get-PulseWindowProcess $false
            if ($window.ProcessId -eq $running.Id) {
                Start-Sleep -Milliseconds 400
                $started = !$running.HasExited
                break
            }
        }
        if (!$started) { throw 'Pulse did not initialize after installation.' }

        $runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
        if ($EnableStartup) {
            if (!(Test-Path -LiteralPath $runKey)) { New-Item -Path $runKey | Out-Null }
            New-ItemProperty -LiteralPath $runKey -Name Pulse -Value ('"' + $InstalledExe + '" --tray') -PropertyType String -Force | Out-Null
        }
    } catch {
        if ($running -and !$running.HasExited) {
            Stop-Process -InputObject $running
            [void]$running.WaitForExit(5000)
        }
        if ($replacing) {
            Copy-Item -LiteralPath $backup -Destination $pending -Force
            [IO.File]::Replace($pending, $InstalledExe, "$InstalledExe.failed")
            Start-Process -FilePath $InstalledExe -ArgumentList '--tray'
        } else {
            Move-Item -LiteralPath $InstalledExe -Destination "$InstalledExe.failed" -Force
            $oldApp = $PreviousExecutables | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
            if ($oldApp) { Start-Process -FilePath $oldApp -ArgumentList '--tray' }
        }
        throw
    }
}


function Start-InstallerAsDesktopUser {
    if ($FromExplorer) {
        throw 'Explorer is running with administrator rights. Start Install.cmd in a normal Windows session.'
    }

    $shell = New-Object -ComObject Shell.Application
    $desktopWindow = 0
    # Ask the existing desktop Explorer instance to launch under its own token.
    $desktop = $shell.Windows().FindWindowSW(0, $null, 8, [ref]$desktopWindow, 1)
    if (!$desktop -or !$desktopWindow) {
        throw 'The Windows desktop is unavailable. Sign in to Windows and start Install.cmd again.'
    }

    $quotedScript = $PSCommandPath.Replace("'", "''")
    $command = "& '$quotedScript' -FromExplorer"
    if ($Source) { $command += " -Source '" + $Source.Replace("'", "''") + "'" }
    if ($HappPath) { $command += " -HappPath '" + $HappPath.Replace("'", "''") + "'" }
    if ($NonInteractive) { $command += ' -NonInteractive' }
    if ($PauseOnFailure -or !$NonInteractive) { $command += ' -PauseOnFailure' }
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($command))
    $windowsPowerShell = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
    $desktop.Document.Application.ShellExecute(
        $windowsPowerShell,
        "-NoProfile -ExecutionPolicy Bypass -EncodedCommand $encoded",
        $PSScriptRoot,
        'open',
        1
    )
}


function Select-ZapretFolder {
    $dialog = New-Object System.Windows.Forms.FolderBrowserDialog
    $dialog.Description = 'Выберите папку Zapret с bin, lists и профилями general*.bat.'
    $dialog.ShowNewFolderButton = $false
    try {
        if ($dialog.ShowDialog() -eq [Windows.Forms.DialogResult]::OK) {
            return $dialog.SelectedPath
        }
    } finally { $dialog.Dispose() }
}

function Set-PulseZapretFolder {
    param([string]$Root)
    if (!$Source) { throw 'Укажите папку Zapret.' }
    $folder = Select-InstallPath 'Zapret' $Source @() {
        param($dir)
        (Test-Path -LiteralPath (Join-Path $dir 'bin\winws.exe') -PathType Leaf) -and
            (Test-Path -LiteralPath (Join-Path $dir 'lists') -PathType Container) -and
            [bool](Get-ChildItem -LiteralPath $dir -Filter 'general*.bat' -File | Select-Object -First 1)
    }
    $prefixPath = Join-Path $Root 'zapret-service-prefix.txt'
    $prefix = if (Test-Path -LiteralPath $prefixPath -PathType Leaf) {
        (Get-Content -LiteralPath $prefixPath -Raw).Trim()
    } elseif ((Split-Path -Leaf $Root) -eq 'HappRelay') { 'HappRelay-' }
    else { 'Pulse-Zapret-' }
    if ($prefix -notin 'Pulse-Zapret-','HappRelay-') { throw 'Не удалось определить службы Zapret для Pulse.' }

    # Stage a complete copy before touching the active service configuration.
    $deployment = Join-Path $Root ('zapret-' + [guid]::NewGuid().ToString('N'))
    $profiles = @(Get-ProfilePlan $folder $deployment $prefix)
    if (!$profiles.Count -or ($profiles.Service | Group-Object | Where-Object Count -GT 1)) {
        throw 'В выбранной папке нет совместимых профилей Zapret или их имена повторяются.'
    }
    if ($Plan) {
        $profiles | Select-Object Label,Service
        return
    }

    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $admin = ([Security.Principal.WindowsPrincipal]$identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
    if (!$ServicePhase) {
        $script = $PSCommandPath.Replace("'", "''")
        $selected = $folder.Replace("'", "''")
        $owner = ([Security.Principal.SecurityIdentifier]$OwnerSid).Value
        $invoke = "& '$script' -ReconfigureZapret -ServicePhase -Source '$selected' -OwnerSid '$owner' -NonInteractive"
        $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($invoke))
        $windowsPowerShell = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
        $child = Start-Process -FilePath $windowsPowerShell -Verb RunAs -WindowStyle Hidden -Wait -PassThru -ArgumentList "-NoProfile -ExecutionPolicy Bypass -EncodedCommand $encoded"
        if ($child.ExitCode) {
            $log = Join-Path $env:TEMP 'Pulse-install-error.txt'
            if (Test-Path -LiteralPath $log) { throw (Get-Content -LiteralPath $log -Raw).Trim() }
            throw 'Не удалось переключить папку Zapret.'
        }
        return
    }
    if (!$admin) { throw 'Для изменения служб Zapret нужны права администратора.' }

    $standalone = Get-Service -Name 'zapret' -ErrorAction SilentlyContinue
    if ($standalone -and $standalone.Status -ne 'Stopped') {
        throw 'Сначала остановите отдельную службу zapret, затем повторите выбор папки в Pulse.'
    }
    Initialize-ServiceConfiguration
    if ((Test-Path -LiteralPath $Root) -and
        ((Get-Item -LiteralPath $Root).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Системная папка Pulse указывает в другое расположение.'
    }
    foreach ($dir in 'bin','lists') {
        $target = Join-Path $deployment $dir
        New-Item -ItemType Directory -Path $target -Force | Out-Null
        Get-ChildItem -LiteralPath (Join-Path $folder $dir) -File | ForEach-Object {
            if ($_.Attributes -band [IO.FileAttributes]::ReparsePoint) {
                throw "Файл Zapret является ссылкой: $($_.Name)"
            }
            [IO.File]::Copy($_.FullName, (Join-Path $target $_.Name))
        }
    }
    $pendingProfiles = Join-Path $Root ('profiles-' + [guid]::NewGuid().ToString('N') + '.tmp')
    [IO.File]::WriteAllLines($pendingProfiles, [string[]]$profiles.Label)

    $active = @(Get-Service -Name "$prefix*" -ErrorAction SilentlyContinue | Where-Object Status -NE Stopped)
    $changed = @{}
    $created = @()
    try {
        $active | Stop-Service -Force
        foreach ($profile in $profiles) {
            $name = $profile.Service
            if (Get-Service -Name $name -ErrorAction SilentlyContinue) {
                $changed[$name] = Get-ItemPropertyValue -LiteralPath "HKLM:\SYSTEM\CurrentControlSet\Services\$name" -Name ImagePath
                [PulseServiceConfiguration]::SetCommand($name, $profile.Command)
            } else {
                New-Service -Name $name -BinaryPathName $profile.Command -StartupType Manual -DisplayName "Pulse - $($profile.Label)" | Out-Null
                $created += $name
            }
            [PulseServiceConfiguration]::GrantProfileControl($name, $OwnerSid)
        }
        $profileFile = Join-Path $Root 'profiles.txt'
        if (Test-Path -LiteralPath $profileFile) {
            [IO.File]::Replace($pendingProfiles, $profileFile, (Join-Path $Root 'profiles.previous.txt'))
        } else {
            Move-Item -LiteralPath $pendingProfiles -Destination $profileFile
        }
    } catch {
        foreach ($name in $changed.Keys) {
            try { [PulseServiceConfiguration]::SetCommand($name, $changed[$name]) }
            catch { Write-Warning $_ }
        }
        foreach ($name in $created) {
            & (Join-Path $env:SystemRoot 'System32\sc.exe') delete $name | Out-Null
        }
        $active | Start-Service -ErrorAction SilentlyContinue
        throw
    }
    try { [IO.File]::WriteAllText((Join-Path $Root 'zapret-source.txt'), $folder) }
    catch { Write-Warning $_ }
}

try {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $admin = ([Security.Principal.WindowsPrincipal]$identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
    if ($ChooseZapret) {
        Add-Type -AssemblyName System.Windows.Forms
        $Source = Select-ZapretFolder
        if (!$Source) { exit 2 }
        $ReconfigureZapret = $true
    }
    if ($ReconfigureZapret) {
        $programFiles = [Environment]::GetFolderPath([Environment+SpecialFolder]::ProgramFiles)
        $roots = @((Join-Path $programFiles 'Pulse'), (Join-Path $programFiles 'HappRelay'))
        $configured = $roots | Where-Object {
            Test-Path -LiteralPath (Join-Path $_ 'profiles.txt') -PathType Leaf
        } | Select-Object -First 1
        if (!$configured) { $configured = $roots[0] }
        Set-PulseZapretFolder $configured
        return
    }
    if ($admin -and !$Plan -and !$ServicePhase) {
        Start-InstallerAsDesktopUser
        exit 10
    }

    $app = Join-Path $PSScriptRoot 'Pulse.exe'
    if (!$Plan -and !(Test-Path -LiteralPath $app -PathType Leaf)) {
        throw 'Download the Pulse Windows ZIP from https://github.com/vebryk/HappRelay/releases and extract it before running Install.cmd. The source ZIP does not contain Pulse.exe.'
    }
    $root = Join-Path $env:ProgramFiles 'Pulse'
    $legacyRoot = Join-Path $env:ProgramFiles 'HappRelay'
    $previousExes = @((Join-Path $root 'Pulse.exe'), (Join-Path $legacyRoot 'HappRelay.exe'))
    $installed = Join-Path $env:LOCALAPPDATA 'Programs\Pulse\Pulse.exe'
    $configuredRoot = @($root, $legacyRoot) | Where-Object {
        (Test-Path -LiteralPath (Join-Path $_ 'profiles.txt') -PathType Leaf) -and
        ((Test-Path -LiteralPath (Join-Path $_ 'bin\winws.exe') -PathType Leaf) -or
         (Test-Path -LiteralPath (Join-Path $_ 'zapret-source.txt') -PathType Leaf))
    } | Select-Object -First 1
    $reuseServices = !$Plan -and $configuredRoot -and !$Source -and !$HappPath
    if (!$reuseServices) {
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

        $prefixPath = Join-Path $root 'zapret-service-prefix.txt'
        $servicePrefix = if (Test-Path -LiteralPath $prefixPath -PathType Leaf) {
            (Get-Content -LiteralPath $prefixPath -Raw).Trim()
        } else {
            'Pulse-Zapret-'
        }
        $profiles = @(Get-ProfilePlan $Source $root $servicePrefix)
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
    }

    if (!$ServicePhase) {
        $tasks = @(Get-PreviousPulseTasks $previousExes)
        $run = (Get-ItemProperty -LiteralPath 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -ErrorAction SilentlyContinue).Pulse
        $knownCommands = ($previousExes + $installed) | ForEach-Object { '"' + $_ + '" --tray' }
        if ($run -and $run -notin $knownCommands) { throw 'Another startup entry is named Pulse.' }
        $wasInstalled = $configuredRoot -or (Test-Path -LiteralPath $installed)
        $enableStartup = !$wasInstalled -or [bool]$run -or [bool]($tasks | Where-Object {
            $_.State -ne 'Disabled' -and @($_.Triggers | Where-Object Enabled).Count
        })
        if (!$reuseServices -or ($tasks | Where-Object State -NE 'Disabled')) {
            $quotedScript = $PSCommandPath.Replace("'", "''")
            $owner = ([Security.Principal.SecurityIdentifier]$OwnerSid).Value
            $invoke = "& '$quotedScript' -ServicePhase -OwnerSid '$owner' -NonInteractive"
            if (!$reuseServices) {
                $quotedSource = $Source.Replace("'", "''")
                $quotedHapp = $HappPath.Replace("'", "''")
                $invoke += " -Source '$quotedSource' -HappPath '$quotedHapp'"
            }
            $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($invoke))
            $argsForAdmin = "-NoProfile -ExecutionPolicy Bypass -EncodedCommand $encoded"
            $windowsPowerShell = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
            $child = Start-Process -FilePath $windowsPowerShell -Verb RunAs -WindowStyle Hidden -Wait -PassThru -ArgumentList $argsForAdmin
            if ($child.ExitCode) { throw 'Pulse service setup failed. See Pulse-install-error.txt in the temporary folder.' }
        }
        Install-PulseApplication $app $installed $previousExes $enableStartup
        try { New-PulseDesktopShortcut $installed $previousExes }
        catch { Write-Warning ("Could not create the Pulse desktop shortcut. " + $_.Exception.Message) }
        Write-Host 'Pulse installed. Open it from the Windows notification area.'
        return
    }

    if (!$admin) { throw 'The Pulse service setup requires administrator rights.' }
    Close-PulseApplications $previousExes
    foreach ($task in (Get-PreviousPulseTasks $previousExes)) {
        if ($task.State -ne 'Disabled') { Disable-ScheduledTask -InputObject $task | Out-Null }
    }
    if ($reuseServices) { return }

    $existingZapret = Get-Service -Name 'zapret' -ErrorAction SilentlyContinue
    if ($existingZapret -and $existingZapret.Status -ne 'Stopped') {
        throw 'Stop the existing zapret service before installing Pulse.'
    }
    Initialize-ServiceConfiguration
    New-Item -ItemType Directory -Force -Path $root | Out-Null
    Get-Service -Name "$servicePrefix*" -ErrorAction SilentlyContinue |
        Where-Object Status -NE Stopped | Stop-Service -Force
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
            New-Service -Name $profile.Service -BinaryPathName $profile.Command -StartupType Manual -DisplayName "Pulse - $($profile.Label)" | Out-Null
        } else {
            Set-Service -Name $profile.Service -DisplayName "Pulse - $($profile.Label)"
            try { [PulseServiceConfiguration]::SetCommand($profile.Service, $profile.Command) }
            catch {
                $cause = $_.Exception.GetBaseException()
                throw "Could not update $($profile.Service): $($cause.Message) (Win32 $($cause.NativeErrorCode))"
            }
        }

        try { [PulseServiceConfiguration]::GrantProfileControl($profile.Service, $OwnerSid) }
        catch {
            $cause = $_.Exception.GetBaseException()
            throw "Could not configure permissions for $($profile.Service): $($cause.Message) (Win32 $($cause.NativeErrorCode))"
        }
    }
    [IO.File]::WriteAllLines((Join-Path $root 'profiles.txt'), [string[]]$profiles.Label)
    [IO.File]::WriteAllText($savedHappPath, $HappPath)

} catch {
    $message = $_.Exception.Message
    try { $message | Out-File -LiteralPath (Join-Path $env:TEMP 'Pulse-install-error.txt') -Force }
    catch { }
    if ($ChooseZapret) {
        [void][Windows.Forms.MessageBox]::Show($message, 'Папка Zapret')
    }
    [Console]::Error.WriteLine($message)
    if ($PauseOnFailure) { [void](Read-Host 'Press Enter to close this window') }
    exit 1
}
