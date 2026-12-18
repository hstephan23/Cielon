$ErrorActionPreference = 'Stop'

$installPath = Join-Path $PSScriptRoot 'install.ps1'
$tempScript = $null
if (Test-Path -LiteralPath $installPath -PathType Leaf) {
    . $installPath
} else {
    $template = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'install.ps1.template')
    $rendered = $template.
        Replace('__VERSION__', '0.3.99').
        Replace('__SHA__', ('c' * 64)).
        Replace('__SIZE_MIB__', '95').
        Replace('__DOWNLOAD_URL__', 'https://install.example.invalid/windows').
        Replace('__WORKOS_CLIENT_ID__', 'client_test').
        Replace('__CALLBACK_PORT__', '27642')
    if ($rendered -match '__[A-Z0-9_]+__') {
        throw "Unreplaced token in rendered install.ps1: $($Matches[0])"
    }
    $tempScript = Join-Path ([IO.Path]::GetTempPath()) ("cielon-install-test-" + [guid]::NewGuid().ToString('N') + '.ps1')
    [IO.File]::WriteAllText($tempScript, $rendered, [Text.UTF8Encoding]::new($false))
    . $tempScript
}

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

try {
    # 1. Read-CielonCallback checks state, decodes code, and never echoes code.
    foreach ($case in @(
        @{ State = 'wrong'; ExpectNull = $true },
        @{ State = 'correct'; ExpectNull = $false }
    )) {
        $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
        $listener.Start()
        try {
            $port = ([Net.IPEndPoint]$listener.LocalEndpoint).Port
            $client = [Net.Sockets.TcpClient]::new()
            $connect = $client.ConnectAsync([Net.IPAddress]::Loopback, $port)
            $server = $listener.AcceptTcpClient()
            $connect.Wait()
            try {
                $reqBytes = [Text.Encoding]::ASCII.GetBytes("GET /callback?state=$($case.State)&code=abc%2B123 HTTP/1.1`r`n`r`n")
                $cStream = $client.GetStream()
                $cStream.Write($reqBytes, 0, $reqBytes.Length)
                $cStream.Flush()
                $result = Read-CielonCallback -Stream $server.GetStream() -ExpectedState 'correct'
                if ($case.ExpectNull) {
                    Assert-True ($null -eq $result) 'wrong state must be rejected'
                } else {
                    Assert-True ($result -ceq 'abc+123') "expected decoded code 'abc+123', got '$result'"
                    $buf = New-Object byte[] 4096
                    $cStream.ReadTimeout = 2000
                    $n = $cStream.Read($buf, 0, $buf.Length)
                    $resp = [Text.Encoding]::UTF8.GetString($buf, 0, $n)
                    Assert-True ($resp.Contains('200 OK')) 'expected 200 OK callback response'
                    Assert-True ($resp.Contains('Cache-Control: no-store')) 'expected no-store header'
                    Assert-True ($resp.Contains('Referrer-Policy: no-referrer')) 'expected no-referrer header'
                    Assert-True (-not $resp.Contains('abc')) 'callback response must not echo code'
                }
            } finally {
                $client.Close()
                $server.Close()
            }
        } finally {
            $listener.Stop()
        }
    }

    # 2. Invoke-CielonDownload handles 401, 403, and 200 against a local loopback server.
    $tmpDir = Join-Path ([IO.Path]::GetTempPath()) ("cielon-dl-test-" + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $tmpDir -Force | Out-Null
    try {
        foreach ($case in @(
            @{ Status = '401 Unauthorized'; Body = 'denied'; Pattern = 'Sign-in expired' },
            @{ Status = '403 Forbidden'; Body = 'denied'; Pattern = 'team membership' },
            @{ Status = '200 OK'; Body = 'setup-bytes'; Pattern = $null }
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
                        $ms = [IO.MemoryStream]::new()
                        try {
                            $reqText = ''
                            while ($ms.Length -lt 16384) {
                                $read = $s.Read($buf, 0, $buf.Length)
                                if ($read -le 0) { break }
                                $ms.Write($buf, 0, $read)
                                $reqText = [Text.Encoding]::UTF8.GetString($ms.ToArray())
                                $sep = $reqText.IndexOf("`r`n`r`n")
                                if ($sep -ge 0) {
                                    $hdrPart = $reqText.Substring(0, $sep)
                                    $bodyHave = $ms.Length - ($sep + 4)
                                    $bodyNeed = 0
                                    if ($hdrPart -match '(?im)^content-length:\s*(\d+)\s*$') {
                                        $bodyNeed = [int]$Matches[1]
                                    }
                                    if ($bodyHave -ge $bodyNeed) { break }
                                }
                            }
                        } finally {
                            $ms.Dispose()
                        }
                        $bodyBytes = [Text.Encoding]::UTF8.GetBytes($Body)
                        $hdr = "HTTP/1.1 $Status`r`nContent-Type: application/octet-stream`r`nConnection: close`r`nContent-Length: $($bodyBytes.Length)`r`n`r`n"
                        $hdrBytes = [Text.Encoding]::ASCII.GetBytes($hdr)
                        $s.Write($hdrBytes, 0, $hdrBytes.Length)
                        $s.Write($bodyBytes, 0, $bodyBytes.Length)
                        $s.Flush()
                        return $reqText
                    } finally {
                        $sock.Close()
                    }
                }).AddArgument($listener).AddArgument($case.Status).AddArgument($case.Body)
                $handle = $ps.BeginInvoke()
                $dest = Join-Path $tmpDir ("out-" + ($case.Status.Substring(0, 3)) + '.bin')
                try {
                    if ($case.Pattern) {
                        Assert-Throws { Invoke-CielonDownload -FilePath $dest -Code 'test-code' -Url "http://127.0.0.1:$port/windows" } $case.Pattern "HTTP $($case.Status)"
                    } else {
                        Invoke-CielonDownload -FilePath $dest -Code 'test-code' -Url "http://127.0.0.1:$port/windows"
                        $got = Get-Content -Raw -LiteralPath $dest
                        Assert-True ($got -ceq 'setup-bytes') "expected setup-bytes, got '$got'"
                    }
                } finally {
                    $reqCaptured = ($ps.EndInvoke($handle) | Out-String)
                    $ps.Dispose()
                    $rs.Close()
                    $rs.Dispose()
                }
                Assert-True ($reqCaptured -match '(?im)^content-type:\s*text/plain') "expected text/plain Content-Type, got: $reqCaptured"
                Assert-True ($reqCaptured.Contains('test-code')) "expected request body 'test-code', got: $reqCaptured"
            } finally {
                $listener.Stop()
            }
        }

        # 3. Checksum mismatch must fail before running setup.
        $badSetup = Join-Path $tmpDir 'bad-setup.exe'
        [IO.File]::WriteAllText($badSetup, 'invalid')
        $missingDir = Join-Path $tmpDir 'never-created'
        Assert-Throws { Install-CielonSetup -SetupPath $badSetup -InstallDir $missingDir } 'Checksum mismatch' 'checksum mismatch'
        Assert-True (-not (Test-Path -LiteralPath $missingDir)) 'checksum failure must not create install dir'
    } finally {
        Remove-Item -LiteralPath $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
    }

    # 4. Full silent install + --verify-package + --version + silent uninstall when CIELON_SETUP is set.
    if ($env:CIELON_SETUP) {
        $setup = (Resolve-Path -LiteralPath $env:CIELON_SETUP).Path
        $installDir = Join-Path $env:LOCALAPPDATA 'Programs\Cielon'
        try {
            $exe = Install-CielonSetup -SetupPath $setup -InstallDir $installDir
            Assert-True (Test-Path -LiteralPath $exe -PathType Leaf) "expected installed executable at $exe"
        } finally {
            $unins = Join-Path $installDir 'unins000.exe'
            if (Test-Path -LiteralPath $unins -PathType Leaf) {
                $proc = Start-Process -FilePath $unins -ArgumentList @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART') -Wait -PassThru
                if ($proc.ExitCode -ne 0) {
                    throw "Silent uninstall failed with exit code $($proc.ExitCode)"
                }
                $deadline = [DateTime]::UtcNow.AddSeconds(30)
                while ((Test-Path -LiteralPath $exe) -and [DateTime]::UtcNow -lt $deadline) {
                    Start-Sleep -Milliseconds 250
                }
                Assert-True (-not (Test-Path -LiteralPath $exe)) "expected $exe to be removed by uninstaller"
            }
        }
    } else {
        Write-Host 'Skipping full setup install test (set CIELON_SETUP to run).'
    }

    Write-Host 'install_test.ps1: all checks passed.'
} finally {
    if ($tempScript -and (Test-Path -LiteralPath $tempScript)) {
        Remove-Item -LiteralPath $tempScript -Force -ErrorAction SilentlyContinue
    }
}
