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
    $folder = Join-Path $env:LOCALAPPDATA 'Programs\Brazap'
    # A previous installer may have left the default directory read-only.
    if (Test-Path -LiteralPath $folder) {
        $probe = Join-Path $folder ([guid]::NewGuid().ToString('N'))
        try {
            [IO.File]::Create($probe).Dispose()
            [IO.File]::Delete($probe)
        } catch {
            $folder = Join-Path $env:LOCALAPPDATA 'Programs\Brazap-User'
        }
    }
    try {
        Write-Host "Brazap $($release.tag_name)"
        $ProgressPreference = 'SilentlyContinue'
        $sums = Invoke-RestMethod "$base/$manifest"
        if ($sums -notmatch '(?m)^([a-fA-F0-9]{64})\s+brazap-windows-x86_64-setup\.exe\s*$') {
            throw 'Missing installer checksum.'
        }
        $expected = $Matches[1]
        Invoke-WebRequest -UseBasicParsing -Uri "$base/$installer" -OutFile $path
        if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $expected) {
            throw 'Invalid installer checksum.'
        }
        $result = Start-Process -FilePath $path -ArgumentList @('/SILENT', '/NORESTART', '/NOCLOSEAPPLICATIONS', ('/DIR="' + $folder + '"')) -Wait -PassThru
        if ($result.ExitCode -ne 0) { throw ('Installation failed: ' + $result.ExitCode) }
        Start-Process -FilePath (Join-Path $folder 'brazap.exe')
    } finally {
        Remove-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
    }
}
