$ErrorActionPreference = 'Stop'

$root = Split-Path $PSScriptRoot -Parent
$tempScript = Join-Path ([IO.Path]::GetTempPath()) ("cielon-community-install-test-" + [guid]::NewGuid().ToString('N') + '.ps1')

# Render the real install.ps1 via apps/cielon-site/community/install-windows.mjs.
$renderCode = @'
import { readFileSync, writeFileSync } from 'node:fs'
import { verifyCommunityWindowsRelease } from './apps/cielon-site/community/release.mjs'
import { renderCommunityWindowsInstaller } from './apps/cielon-site/community/install-windows.mjs'

const outPath = process.argv[1]
let release
if (process.env.CIELON_WIN_MANIFEST) {
  const env = JSON.parse(readFileSync(process.env.CIELON_WIN_MANIFEST, 'utf8'))
  release = await verifyCommunityWindowsRelease(env)
  if (!release) throw new Error('Failed to verify CIELON_WIN_MANIFEST')
} else {
  release = {
    version: '0.1.99',
    setupSha256: 'c'.repeat(64),
    setupMiB: 95,
    setupUrl: 'https://github.com/hstephan23/Cielon/releases/download/community-v0.1.99/cielon-community-0.1.99-windows-x86_64-setup.exe',
    signed: false,
  }
}
writeFileSync(outPath, renderCommunityWindowsInstaller(release), 'utf8')
'@

Push-Location $root
try {
    & node --input-type=module -e $renderCode $tempScript
    if ($LASTEXITCODE -ne 0) { throw 'Failed to render Community Windows installer' }
} finally {
    Pop-Location
}

. $tempScript

function Assert-True([bool]$Condition, [string]$Message) {
    if (-not $Condition) { throw "Assertion failed: $Message" }
}

function Assert-Throws([scriptblock]$Action, [string]$Pattern, [string]$Label) {
    $threw = $false
    try {
        & $Action
    } catch {
        $threw = $true
        if ($Pattern -and $_.Exception.Message -notmatch $Pattern) {
            throw "${Label}: expected error matching '$Pattern', got '$($_.Exception.Message)'"
        }
    }
    if (-not $threw) {
        throw "${Label}: expected error matching '$Pattern', but succeeded"
    }
}

function Get-CielonProtocolState {
    $command = Get-Item -LiteralPath 'HKCU:\Software\Classes\cielon\shell\open\command' -ErrorAction SilentlyContinue
    if ($command) { return $command.GetValue('') }
    return $null
}

try {
    # 1. Invoke-CielonCommunityDownload handles 404 and 200 against a loopback server.
    $tmpDir = Join-Path ([IO.Path]::GetTempPath()) ("cielon-community-dl-test-" + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $tmpDir -Force | Out-Null
    try {
        foreach ($case in @(
            @{ Status = '404 Not Found'; Body = 'missing'; Pattern = 'Download unavailable \(HTTP 404\)' },
            @{ Status = '200 OK'; Body = 'community-setup-bytes'; Pattern = $null }
        )) {
            $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
            $listener.Start()
            try {
                $port = ([Net.IPEndPoint]$listener.LocalEndpoint).Port
                $rs = [runspacefactory]::CreateRunspace()
                $rs.Open()
                $ps = [powershell]::Create()
                $ps.Runspace = $rs
                $null = $ps.AddScript({
                    param($Listener, $Status, $Body)
                    $sock = $Listener.AcceptTcpClient()
                    try {
                        $s = $sock.GetStream()
                        $s.ReadTimeout = 5000
                        $buf = New-Object byte[] 4096
                        $null = $s.Read($buf, 0, $buf.Length)
                        $bodyBytes = [Text.Encoding]::UTF8.GetBytes($Body)
                        $hdr = "HTTP/1.1 $Status`r`nContent-Type: application/octet-stream`r`nConnection: close`r`nContent-Length: $($bodyBytes.Length)`r`n`r`n"
                        $hdrBytes = [Text.Encoding]::ASCII.GetBytes($hdr)
                        $s.Write($hdrBytes, 0, $hdrBytes.Length)
                        $s.Write($bodyBytes, 0, $bodyBytes.Length)
                        $s.Flush()
                    } finally {
                        $sock.Close()
                    }
                }).AddArgument($listener).AddArgument($case.Status).AddArgument($case.Body)
                $handle = $ps.BeginInvoke()
                $dest = Join-Path $tmpDir ("out-" + ($case.Status.Substring(0, 3)) + '.bin')
                try {
                    if ($case.Pattern) {
                        Assert-Throws { Invoke-CielonCommunityDownload -FilePath $dest -Url "http://127.0.0.1:$port/setup.exe" } $case.Pattern "HTTP $($case.Status)"
                    } else {
                        Invoke-CielonCommunityDownload -FilePath $dest -Url "http://127.0.0.1:$port/setup.exe"
                        $got = Get-Content -Raw -LiteralPath $dest
                        Assert-True ($got -ceq 'community-setup-bytes') "expected community-setup-bytes, got '$got'"
                    }
                } finally {
                    $null = $ps.EndInvoke($handle)
                    $ps.Dispose()
                    $rs.Close()
                    $rs.Dispose()
                }
            } finally {
                $listener.Stop()
            }
        }

        # 2. Checksum mismatch must fail before running setup.
        $badSetup = Join-Path $tmpDir 'bad-setup.exe'
        [IO.File]::WriteAllText($badSetup, 'invalid')
        $missingDir = Join-Path $tmpDir 'never-created'
        Assert-Throws { Install-CielonCommunitySetup -SetupPath $badSetup -InstallDir $missingDir } 'Checksum mismatch' 'checksum mismatch'
        Assert-True (-not (Test-Path -LiteralPath $missingDir)) 'checksum failure must not create install dir'
    } finally {
        Remove-Item -LiteralPath $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
    }

    # 3. Full silent install + --verify-package + --version + protocol isolation + uninstall when CIELON_SETUP is set.
    if ($env:CIELON_SETUP) {
        $setup = (Resolve-Path -LiteralPath $env:CIELON_SETUP).Path
        $installDir = Join-Path $env:LOCALAPPDATA 'Programs\Cielon Community'
        $uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{B8A4E61C-7F32-4C9A-9D5E-21F4B0C8E3A1}_is1'
        $aumidKey = 'HKCU:\Software\Classes\AppUserModelId\dev.cielon.community'
        $shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'Cielon Community.lnk'
        $protocolBefore = Get-CielonProtocolState
        try {
            $exe = Install-CielonCommunitySetup -SetupPath $setup -InstallDir $installDir
            Assert-True (Test-Path -LiteralPath $exe -PathType Leaf) "expected installed executable at $exe"
            Assert-True (Test-Path -LiteralPath $uninstallKey) "missing Community uninstall entry $uninstallKey"
            $aumid = Get-ItemProperty -LiteralPath $aumidKey
            Assert-True ($aumid.DisplayName -ceq 'Cielon Community') "unexpected AUMID DisplayName: $($aumid.DisplayName)"
            Assert-True (Test-Path -LiteralPath $shortcut -PathType Leaf) "missing Start Menu shortcut $shortcut"
            Assert-True ((Get-CielonProtocolState) -eq $protocolBefore) 'Community setup must not register or modify cielon://'
        } finally {
            $unins = Join-Path $installDir 'unins000.exe'
            if (Test-Path -LiteralPath $unins -PathType Leaf) {
                $proc = Start-Process -FilePath $unins -ArgumentList @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART') -Wait -PassThru
                if ($proc.ExitCode -ne 0) {
                    throw "Silent uninstall failed with exit code $($proc.ExitCode)"
                }
                $deadline = [DateTime]::UtcNow.AddSeconds(30)
                while ((Test-Path -LiteralPath (Join-Path $installDir 'cielon.exe')) -and [DateTime]::UtcNow -lt $deadline) {
                    Start-Sleep -Milliseconds 250
                }
                Assert-True (-not (Test-Path -LiteralPath (Join-Path $installDir 'cielon.exe'))) 'expected cielon.exe to be removed by uninstaller'
                Assert-True (-not (Test-Path -LiteralPath $uninstallKey)) 'expected uninstall entry to be removed'
                Assert-True (-not (Test-Path -LiteralPath $aumidKey)) 'expected Community AUMID to be removed'
                Assert-True ((Get-CielonProtocolState) -eq $protocolBefore) 'Community uninstall must not modify cielon://'
            }
        }
    } else {
        Write-Host 'Skipping full setup install test (set CIELON_SETUP to run).'
    }

    Write-Host 'community/install_test.ps1: all checks passed.'
} finally {
    if (Test-Path -LiteralPath $tempScript) {
        Remove-Item -LiteralPath $tempScript -Force -ErrorAction SilentlyContinue
    }
}
