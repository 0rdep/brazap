# Run by the Windows desktop after it has verified the staged release.
$ErrorActionPreference = 'Stop'
$old = $env:BRAZAP_UPDATE_TARGET -replace '^\\\\\?\\UNC\\', '\\' -replace '^\\\\\?\\', ''
$source = $env:BRAZAP_UPDATE_SOURCE -replace '^\\\\\?\\UNC\\', '\\' -replace '^\\\\\?\\', ''
$expected = $env:BRAZAP_UPDATE_HASH
$installedHash = $env:BRAZAP_UPDATE_INSTALLED_HASH
$version = $env:BRAZAP_UPDATE_VERSION
$setup = $env:BRAZAP_UPDATE_SETUP -eq '1'
$parentId = [int]$env:BRAZAP_UPDATE_PARENT
$log = $env:BRAZAP_UPDATE_LOG
$repair = Join-Path ([IO.Path]::GetDirectoryName($source)) 'repair'
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{85DF23AD-C3D8-448E-B9A6-D3F30AAF4D43}_is1'
# Start-Process joins arguments with spaces. Quote every argument, doubling
# trailing backslashes before the closing quote for Windows command parsing.
$arguments = foreach ($value in (ConvertFrom-Json $env:BRAZAP_UPDATE_ARGS)) {
    '"' + ($value -replace '(\\+)$', '$1$1') + '"'
}
Get-ChildItem Env:BRAZAP_UPDATE_* | ForEach-Object { Remove-Item -LiteralPath ('Env:' + $_.Name) }

function Write-UpdateLog($message) {
    try { Add-Content -LiteralPath $log -Value ((Get-Date -Format o) + ' ' + $message) } catch {}
}
function Start-Desktop($path, $params) {
    # Pass foreground permission along before the new window becomes ready.
    # A restricted PowerShell policy must never prevent the actual relaunch.
    try {
        Add-Type -Namespace Brazap -Name Activation -MemberDefinition '[System.Runtime.InteropServices.DllImport("user32.dll")] public static extern bool AllowSetForegroundWindow(uint processId);' -ErrorAction Stop
    } catch { Write-UpdateLog $_.Exception.Message }
    $desktop = Start-Process -FilePath $path -WorkingDirectory ([IO.Path]::GetDirectoryName($path)) -ArgumentList $params -PassThru
    try {
        if ($desktop -and -not [Brazap.Activation]::AllowSetForegroundWindow([uint32]$desktop.Id)) {
            Write-UpdateLog 'Foreground activation was declined by Windows.'
        }
    } catch { Write-UpdateLog $_.Exception.Message }
}
function Confirm-Download($path) {
    if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $expected) {
        throw 'Invalid update checksum'
    }
}
function Get-RepairFolder {
    $primary = Join-Path $env:LOCALAPPDATA 'Programs\Brazap'
    $fallback = Join-Path $env:LOCALAPPDATA 'Programs\Brazap-User'
    $registered = Get-ItemProperty -LiteralPath $key -ErrorAction SilentlyContinue
    $location = ([string]$registered.InstallLocation).TrimEnd('\')
    # Only reuse known per-user locations. A pinned shortcut can still run
    # a different copy after a previous repair.
    if ($location -notin @($primary, $fallback) -or
        ![IO.File]::Exists((Join-Path $location 'brazap.exe'))) {
        $location = [IO.Path]::GetDirectoryName($old)
    } elseif ($registered.DisplayVersion -match '^\d+\.\d+\.\d+-dev\.\d+$' -and
              $version -match '^\d+\.\d+\.\d+-dev\.\d+$' -and
              [version]$registered.DisplayVersion.Replace('-dev.', '.') -gt [version]$version.Replace('-dev.', '.')) {
        throw 'A newer development build is already installed'
    }
    $folders = if ($location -eq $fallback) { $fallback, $primary } else { $primary, $fallback }
    foreach ($folder in $folders) {
        $probe = Join-Path $folder ([guid]::NewGuid().ToString('N'))
        try {
            [void][IO.Directory]::CreateDirectory($folder)
            [IO.File]::Create($probe).Dispose()
            [IO.File]::Delete($probe)
            $exe = Join-Path $folder 'brazap.exe'
            if ([IO.File]::Exists($exe)) {
                [IO.File]::Open($exe, 'Open', 'ReadWrite', 'Read').Dispose()
            }
            return $folder
        } catch {
            Write-UpdateLog ("Cannot repair in " + $folder + ': ' + $_.Exception.Message)
        }
    }
    throw 'No writable per-user installation directory'
}

Wait-Process -Id $parentId -Timeout 120 -ErrorAction SilentlyContinue
if (Get-Process -Id $parentId -ErrorAction SilentlyContinue) {
    Write-UpdateLog 'Desktop did not exit. Leaving the staged update for a future launch.'
    exit 1
}
$swapped = $false
$next = $null
$previousHash = $null
try {
    Confirm-Download $source
    if ($setup) {
        # Inno runs per user. Never elevate or force another running copy to exit.
        $folder = Get-RepairFolder
        $target = Join-Path $folder 'brazap.exe'
        if ($target -eq $old) {
            $previousHash = (Get-FileHash -LiteralPath $old -Algorithm SHA256).Hash
        }
        $options = @('/SP-', '/VERYSILENT', '/NORESTART', '/NOCLOSEAPPLICATIONS', '/SUPPRESSMSGBOXES', ('/DIR="' + $folder + '"'))
        $result = Start-Process -FilePath $source -ArgumentList $options -Wait -PassThru
        if ($result.ExitCode -ne 0 -or ![IO.File]::Exists($target)) {
            throw ('Per-user installer failed with exit code ' + $result.ExitCode)
        }
        if ($installedHash -and (Get-FileHash -LiteralPath $target -Algorithm SHA256).Hash -ne $installedHash) {
            throw 'Installed executable does not match the requested release'
        }
    } else {
        $target = $old
        $backup = $target + '.previous'
        $next = $target + '.' + [guid]::NewGuid().ToString('N') + '.update'
        [IO.File]::Copy($source, $next)
        Confirm-Download $next
        # The previous process or a scanner may briefly hold the image open.
        for ($attempt = 0; ; $attempt++) {
            try {
                [IO.File]::Replace($next, $target, $backup)
                $swapped = $true
                break
            } catch {
                if ($attempt -ge 8) { throw }
                Start-Sleep -Milliseconds 500
            }
        }
    }
    Start-Desktop $target $arguments
    Remove-Item -LiteralPath $repair -Force -ErrorAction SilentlyContinue
    Write-UpdateLog ('Installed ' + $version + ' at ' + $target)
    if (!$setup) {
        try {
            if ((Get-ItemPropertyValue -LiteralPath $key -Name InstallLocation).TrimEnd('\') -eq [IO.Path]::GetDirectoryName($target)) {
                Set-ItemProperty -LiteralPath $key -Name DisplayVersion -Value $version
            }
        } catch {}
    }
} catch {
    Write-UpdateLog ('Could not install ' + $version + ' at ' + $old + ': ' + $_.Exception.Message)
    if ($swapped) {
        try { [IO.File]::Replace($backup, $old, $next) }
        catch { Write-UpdateLog $_.Exception.Message }
    }
    if (!$setup) {
        # The next check should fetch the verified per-user installer.
        try { [IO.File]::WriteAllText($repair, $version) } catch {}
    }
    # In-place setup can change the file even on failure. Do not run an
    # unverified replacement under the assumption it is the previous copy.
    if ($previousHash -and (Get-FileHash -LiteralPath $old -Algorithm SHA256).Hash -ne $previousHash) {
        Write-UpdateLog 'The previous executable has changed. Skipping automatic relaunch.'
        exit 1
    }
    Start-Desktop $old ($arguments + '--update-failed')
} finally {
    if ($next) { Remove-Item -LiteralPath $next -Force -ErrorAction SilentlyContinue }
}
