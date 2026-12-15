# Run by the Windows desktop after it has verified the staged release.
$ErrorActionPreference = 'Stop'
$old = $env:BRAZAP_UPDATE_TARGET -replace '^\\\\\?\\UNC\\', '\\' -replace '^\\\\\?\\', ''
$source = $env:BRAZAP_UPDATE_SOURCE -replace '^\\\\\?\\UNC\\', '\\' -replace '^\\\\\?\\', ''
$expected = $env:BRAZAP_UPDATE_HASH
$version = $env:BRAZAP_UPDATE_VERSION
$setup = $env:BRAZAP_UPDATE_SETUP -eq '1'
$parentId = [int]$env:BRAZAP_UPDATE_PARENT
$log = $env:BRAZAP_UPDATE_LOG
$repair = Join-Path ([IO.Path]::GetDirectoryName($source)) 'repair'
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
    Start-Process -FilePath $path -WorkingDirectory ([IO.Path]::GetDirectoryName($path)) -ArgumentList $params
}
function Confirm-Download($path) {
    if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $expected) {
        throw 'Invalid update checksum'
    }
}

Wait-Process -Id $parentId -Timeout 120 -ErrorAction SilentlyContinue
if (Get-Process -Id $parentId -ErrorAction SilentlyContinue) {
    Write-UpdateLog 'Desktop did not exit. Leaving the staged update for a future launch.'
    exit 1
}
$swapped = $false
$next = $null
try {
    Confirm-Download $source
    if ($setup) {
        # Inno runs per user. Never elevate or force another running copy to exit.
        $folder = Join-Path $env:LOCALAPPDATA 'Programs\Brazap'
        if ([IO.Path]::GetDirectoryName($old) -eq $folder) {
            $folder = Join-Path $env:LOCALAPPDATA 'Programs\Brazap-User'
        }
        $target = Join-Path $folder 'brazap.exe'
        $options = @('/SP-', '/VERYSILENT', '/NORESTART', '/NOCLOSEAPPLICATIONS', '/SUPPRESSMSGBOXES', ('/DIR="' + $folder + '"'))
        $result = Start-Process -FilePath $source -ArgumentList $options -Wait -PassThru
        if ($result.ExitCode -ne 0 -or ![IO.File]::Exists($target)) {
            throw ('Per-user installer failed with exit code ' + $result.ExitCode)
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
            $key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{85DF23AD-C3D8-448E-B9A6-D3F30AAF4D43}_is1'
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
    Start-Desktop $old ($arguments + '--update-failed')
} finally {
    if ($next) { Remove-Item -LiteralPath $next -Force -ErrorAction SilentlyContinue }
}
