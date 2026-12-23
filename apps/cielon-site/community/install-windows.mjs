// Renders the verified Windows x64 PowerShell installer for Cielon Community.
const TEMPLATE = `# Cielon Community for Windows x64. Run as the intended Windows user (no Administrator required).
$ErrorActionPreference = 'Stop'

$script:Version = '__VERSION__'
$script:Sha = '__SHA__'
$script:SizeMiB = '__SIZE_MIB__'
$script:DownloadUrl = '__DOWNLOAD_URL__'
$script:Signed = __SIGNED__

function Test-CielonCommunityPlatform {
    if (-not [Environment]::Is64BitOperatingSystem) {
        throw 'Cielon Community requires 64-bit Windows 10 or later.'
    }
    $arch = $env:PROCESSOR_ARCHITEW6432
    if (-not $arch) { $arch = $env:PROCESSOR_ARCHITECTURE }
    if ($arch -ne 'AMD64') {
        throw "Cielon Community requires Windows x64 (found $arch)."
    }
    if ([Environment]::OSVersion.Version.Major -lt 10) {
        throw 'Cielon Community requires Windows 10 or later.'
    }
}

function Assert-CielonCommunityNotRunning([string]$InstallDir) {
    $prefix = ($InstallDir.TrimEnd('\\', '/') + '\\').ToLowerInvariant()
    $running = @(Get-Process -ErrorAction SilentlyContinue | Where-Object {
        try {
            $_.Path -and $_.Path.Replace('/', '\\').ToLowerInvariant().StartsWith($prefix, [StringComparison]::Ordinal)
        } catch {
            $false
        }
    })
    if ($running.Count -gt 0) {
        throw 'Quit Cielon Community first, then run the installer again.'
    }
}

function Invoke-CielonCommunityDownload {
    param(
        [Parameter(Mandatory)][string]$FilePath,
        [string]$Url = $script:DownloadUrl
    )
    Write-Host "Downloading Cielon Community $($script:Version) ($($script:SizeMiB) MiB)..."
    $ProgressPreference = 'SilentlyContinue'
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    try {
        $response = Invoke-WebRequest -UseBasicParsing -Method Get -Uri $Url \`
            -OutFile $FilePath -PassThru -TimeoutSec 600
        if ($response -and $response.StatusCode -and [int]$response.StatusCode -ne 200) {
            throw "Download unavailable (HTTP $([int]$response.StatusCode))."
        }
    } catch {
        $status = $null
        if ($_.Exception.Response -and $_.Exception.Response.StatusCode) {
            $status = [int]$_.Exception.Response.StatusCode
        }
        if ($status) {
            throw "Download unavailable (HTTP $status)."
        }
        throw "Download failed. Check your connection and retry. ($($_.Exception.Message))"
    }
}

function Invoke-CielonCommunityProbe {
    param(
        [Parameter(Mandatory)][string]$ExePath,
        [Parameter(Mandatory)][string]$Arguments,
        [int]$TimeoutMs = 30000
    )
    $info = [Diagnostics.ProcessStartInfo]::new()
    $info.FileName = $ExePath
    $info.Arguments = $Arguments
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $proc = [Diagnostics.Process]::Start($info)
    try {
        $stdout = $proc.StandardOutput.ReadToEndAsync()
        $stderr = $proc.StandardError.ReadToEndAsync()
        if (-not $proc.WaitForExit($TimeoutMs)) {
            $proc.Kill()
            throw "Timed out running $ExePath $Arguments"
        }
        return [pscustomobject]@{
            ExitCode = $proc.ExitCode
            StdOut = $stdout.Result
            StdErr = $stderr.Result
        }
    } finally {
        $proc.Dispose()
    }
}

function Install-CielonCommunitySetup {
    param(
        [Parameter(Mandatory)][string]$SetupPath,
        [string]$ExpectedSha = $script:Sha,
        [string]$ExpectedVersion = $script:Version,
        [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\\Cielon Community')
    )
    $actualSha = (Get-FileHash -LiteralPath $SetupPath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actualSha -cne $ExpectedSha) {
        throw 'Checksum mismatch. Installation stopped.'
    }
    $proc = Start-Process -FilePath $SetupPath \`
        -ArgumentList @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART') \`
        -Wait -PassThru
    if ($proc.ExitCode -ne 0) {
        throw "Setup failed (exit code $($proc.ExitCode))."
    }
    $exe = Join-Path $InstallDir 'cielon.exe'
    if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
        throw "Installed executable not found at $exe"
    }
    $verify = Invoke-CielonCommunityProbe -ExePath $exe -Arguments '--verify-package'
    if ($verify.ExitCode -ne 0) {
        throw "Package check failed: $($verify.StdErr)$($verify.StdOut)"
    }
    $ver = Invoke-CielonCommunityProbe -ExePath $exe -Arguments '--version'
    if ($ver.ExitCode -ne 0 -or $ver.StdOut.Trim() -cne "cielon $ExpectedVersion") {
        throw "Unexpected Cielon Community version: $($ver.StdOut.Trim())"
    }
    return $exe
}

function Invoke-CielonCommunityMain {
    Test-CielonCommunityPlatform
    $installDir = Join-Path $env:LOCALAPPDATA 'Programs\\Cielon Community'
    Assert-CielonCommunityNotRunning -InstallDir $installDir
    $signingNote = if ($script:Signed) { 'Authenticode signed.' } else { 'unsigned preview build.' }
    Write-Host "Installing Cielon Community $($script:Version) into $installDir ($signingNote)"
    $tempDir = Join-Path ([IO.Path]::GetTempPath()) ("cielon-community-install-" + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $tempDir -Force | Out-Null
    try {
        $setupPath = Join-Path $tempDir "Cielon-Community-$($script:Version)-x86_64-setup.exe"
        Invoke-CielonCommunityDownload -FilePath $setupPath
        $exe = Install-CielonCommunitySetup -SetupPath $setupPath -InstallDir $installDir
    } finally {
        if (Test-Path -LiteralPath $tempDir) {
            Remove-Item -LiteralPath $tempDir -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
    Write-Host "Installed $exe. Continue in local mode to connect your coding agents - no Cielon account required."
    try {
        Start-Process -FilePath $exe | Out-Null
    } catch {
        Write-Warning "Open Cielon Community from the Start Menu ($exe)."
    }
}

if ($MyInvocation.InvocationName -ne '.') {
    Invoke-CielonCommunityMain
}
`

export function renderCommunityWindowsInstaller(release) {
  const rendered = TEMPLATE
    .replaceAll('__VERSION__', release.version)
    .replaceAll('__SHA__', release.setupSha256)
    .replaceAll('__SIZE_MIB__', String(release.setupMiB))
    .replaceAll('__DOWNLOAD_URL__', release.setupUrl)
    .replaceAll('__SIGNED__', release.signed ? '$true' : '$false')
  const leftover = rendered.match(/__[A-Z0-9_]+__/g) || []
  if (leftover.length > 0) {
    throw new Error(`Unreplaced template token(s): ${leftover.join(', ')}`)
  }
  return rendered
}
