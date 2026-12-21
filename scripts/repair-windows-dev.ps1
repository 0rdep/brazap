# One-time repair for older dev desktops that only offer a GitHub link.
# Run as your regular Windows user after exiting Brazap from the tray.
& {
    $ErrorActionPreference = 'Stop'
    if ($env:OS -ne 'Windows_NT') { throw 'Run this on Windows.' }
    if (Get-Process -Name 'brazap','brazap-windows-x86_64' -ErrorAction SilentlyContinue) {
        throw 'Exit Brazap from the system tray before repairing it.'
    }
    $repo = '0rdep/brazap'
    $installer = 'brazap-windows-x86_64-setup.exe'
    $manifest = 'checksums-windows-x86_64.sha256'
    $releases = Invoke-RestMethod "https://api.github.com/repos/$repo/releases?per_page=100"
    $release = $releases | Where-Object {
        $_.prerelease -and !$_.draft -and $_.tag_name -match '^v\d+\.\d+\.\d+-dev\.\d+$' -and
        $_.assets.name -contains $installer -and $_.assets.name -contains $manifest
    } | Sort-Object { [version]($_.tag_name.Substring(1).Replace('-dev.', '.')) } -Descending | Select-Object -First 1
    if (!$release) { throw 'No published Windows development build found.' }
    $base = "https://github.com/$repo/releases/download/$($release.tag_name)"
    $path = Join-Path $env:TEMP ('brazap-' + [guid]::NewGuid().ToString('N') + '.exe')
    $primary = Join-Path $env:LOCALAPPDATA 'Programs\Brazap'
    $fallback = Join-Path $env:LOCALAPPDATA 'Programs\Brazap-User'
    $key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{85DF23AD-C3D8-448E-B9A6-D3F30AAF4D43}_is1'
    $registered = Get-ItemProperty -LiteralPath $key -ErrorAction SilentlyContinue
    $location = ([string]$registered.InstallLocation).TrimEnd('\')
    $folders = if ($location -eq $fallback) { $fallback, $primary } else { $primary, $fallback }
    if ($location -in $folders -and [IO.File]::Exists((Join-Path $location 'brazap.exe')) -and
        $registered.DisplayVersion -match '^\d+\.\d+\.\d+-dev\.\d+$' -and
        [version]$registered.DisplayVersion.Replace('-dev.', '.') -gt [version]$release.tag_name.Substring(1).Replace('-dev.', '.')) {
        throw 'A newer development build is already installed.'
    }
    try {
        Write-Host "Brazap $($release.tag_name)"
        $ProgressPreference = 'SilentlyContinue'
        $sums = Invoke-RestMethod "$base/$manifest"
        if ($sums -notmatch '(?m)^([a-fA-F0-9]{64})\s+brazap-windows-x86_64-setup\.exe\s*$') {
            throw 'Missing installer checksum.'
        }
        $expected = $Matches[1]
        if ($sums -notmatch '(?m)^([a-fA-F0-9]{64})\s+brazap-windows-x86_64\.exe\s*$') {
            throw 'Missing executable checksum.'
        }
        $installedHash = $Matches[1]
        # A stale pin may have opened an older copy. Reuse the correct one
        # when present, without downloading or reinstalling anything.
        foreach ($candidate in $folders) {
            $exe = Join-Path $candidate 'brazap.exe'
            if ([IO.File]::Exists($exe) -and (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash -eq $installedHash) {
                Write-Host "Opening verified copy at $exe. Re-pin this copy if necessary."
                Start-Process -FilePath $exe
                return
            }
        }
        $folder = $null
        foreach ($candidate in $folders) {
            $exe = Join-Path $candidate 'brazap.exe'
            $probe = Join-Path $candidate ([guid]::NewGuid().ToString('N'))
            try {
                [void][IO.Directory]::CreateDirectory($candidate)
                [IO.File]::Create($probe).Dispose()
                [IO.File]::Delete($probe)
                if ([IO.File]::Exists($exe)) {
                    [IO.File]::Open($exe, 'Open', 'ReadWrite', 'Read').Dispose()
                }
                $folder = $candidate
                break
            } catch { Write-Verbose $_.Exception.Message }
        }
        if (!$folder) { throw 'No writable per-user installation directory.' }
        Invoke-WebRequest -UseBasicParsing -Uri "$base/$installer" -OutFile $path
        if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $expected) {
            throw 'Invalid installer checksum.'
        }
        $result = Start-Process -FilePath $path -ArgumentList @('/SILENT', '/NORESTART', '/NOCLOSEAPPLICATIONS', ('/DIR="' + $folder + '"')) -Wait -PassThru
        if ($result.ExitCode -ne 0) { throw ('Installation failed: ' + $result.ExitCode) }
        $target = Join-Path $folder 'brazap.exe'
        if ((Get-FileHash -LiteralPath $target -Algorithm SHA256).Hash -ne $installedHash) {
            throw 'Installed executable does not match the requested release.'
        }
        Write-Host "Opening verified copy at $target. Re-pin this copy if necessary."
        Start-Process -FilePath $target
    } finally {
        Remove-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
    }
}
