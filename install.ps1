# Installs the newest Leadpane for this user, or updates it. Needs no admin rights.
#   irm https://raw.githubusercontent.com/aarya008/leadpane/main/install.ps1 | iex
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue' # the progress bar makes downloads slow in Windows PowerShell
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    $from = 'https://github.com/aarya008/leadpane/releases/latest/download'
    $folder = Join-Path $env:LOCALAPPDATA 'Programs\Leadpane'
    $program = Join-Path $folder 'leadpane.exe'
    $new = "$program.new"

    if (-not [Environment]::Is64BitOperatingSystem) { throw 'Leadpane needs 64-bit Windows.' }
    New-Item -ItemType Directory -Force $folder | Out-Null
    try {
        Write-Host 'Downloading Leadpane'
        Invoke-WebRequest "$from/leadpane.exe" -OutFile $new -UseBasicParsing
        Invoke-WebRequest "$from/leadpane.exe.sha256" -OutFile "$new.sha256" -UseBasicParsing
        $want = (Get-Content "$new.sha256" -Raw).Split(' ')[0]
        if ((Get-FileHash $new -Algorithm SHA256).Hash -ne $want) { throw 'The download is damaged, so nothing was installed. Run this again.' }
        try { Move-Item $new $program -Force } catch { throw 'Leadpane is open. Close it, then run this again.' }
    } finally {
        Remove-Item $new, "$new.sha256" -ErrorAction SilentlyContinue
    }

    # Read and written as it is stored, so that entries such as %USERPROFILE%\bin survive.
    $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
    $path = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
    if ($path.Split(';') -notcontains $folder) {
        $key.SetValue('Path', (@($path.TrimEnd(';'), $folder) -ne '' -join ';'), 'ExpandString')
        # Removing a variable that does not exist tells open programs to read the path again.
        [Environment]::SetEnvironmentVariable('LEADPANE_INSTALL', $null, 'User')
    }
    $key.Close()
    if ($env:Path.Split(';') -notcontains $folder) { $env:Path += ";$folder" }

    Write-Host "Installed $(& $program --version) in $folder"
    Write-Host 'Type leadpane to start it. Terminals that are already open must be opened again first.'
}
