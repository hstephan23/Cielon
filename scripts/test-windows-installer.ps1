param(
    [string]$Setup,
    [switch]$Force
)
$ErrorActionPreference = 'Stop'
if (-not $env:CI -and -not $Force) {
    throw 'This test installs and uninstalls Cielon for the current user; pass -Force to run it outside CI'
}
if (-not $Setup) {
    $Setup = Get-ChildItem (Join-Path $PSScriptRoot '../target/package') -Filter 'cielon-*-windows-*-setup.exe' |
        Select-Object -First 1 -ExpandProperty FullName
}
if (-not $Setup) { throw 'No cielon-*-setup.exe under target/package' }
$Setup = (Resolve-Path -LiteralPath $Setup).Path
$match = [regex]::Match((Split-Path $Setup -Leaf), '\Acielon-(\d+\.\d+\.\d+)-windows-[a-z0-9_]+-setup\.exe\z')
if (-not $match.Success) { throw "Unexpected installer name: $Setup" }
$version = $match.Groups[1].Value
$uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{4EC26754-27DF-454B-A848-09E6CB167FAB}_is1'
$protocolKey = 'HKCU:\Software\Classes\cielon'
$aumidKey = 'HKCU:\Software\Classes\AppUserModelId\dev.cielon.app'
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'Cielon.lnk'
$root = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { [IO.Path]::GetTempPath() }
$dir = Join-Path $root "cielon installer test $([guid]::NewGuid().ToString('N'))"

function Invoke-Checked([string]$File, [string[]]$Arguments, [string]$What) {
    $process = Start-Process -FilePath $File -ArgumentList $Arguments -Wait -PassThru
    if ($process.ExitCode -ne 0) { throw "$What exited with $($process.ExitCode)" }
}

function Wait-Until([scriptblock]$Condition, [string]$What) {
    $deadline = (Get-Date).AddSeconds(90)
    while (-not (& $Condition)) {
        if ((Get-Date) -gt $deadline) { throw "Timed out waiting for $What" }
        Start-Sleep -Milliseconds 250
    }
}

# Snapshot any neighboring installation without writing to its registry keys.
function Get-ZeronRegistration {
    $oldEntry = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{AD5DEC34-E254-467B-8F24-8127EBAF4DA6}_is1'
    $oldProtocol = 'HKCU:\Software\Classes\zeron\shell\open\command'
    $entry = Get-ItemProperty -LiteralPath $oldEntry -ErrorAction SilentlyContinue
    $command = Get-Item -LiteralPath $oldProtocol -ErrorAction SilentlyContinue
    return ([ordered]@{
        Present = $null -ne $entry
        Directory = $entry.InstallLocation
        Uninstaller = $entry.UninstallString
        Handler = if ($command) { $command.GetValue('') } else { $null }
    } | ConvertTo-Json -Compress)
}

$neighbor = Get-ZeronRegistration
$log = Join-Path $root 'cielon-setup.log'
Invoke-Checked $Setup @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/DIR=`"$dir`"", "/LOG=`"$log`"") 'Setup'
if ((Get-ZeronRegistration) -ne $neighbor) { throw "Setup changed Zeron's registration" }
$exe = Join-Path $dir 'cielon.exe'
foreach ($file in @('cielon.exe', 'cielon.ico', 'cielon-update.json', 'LICENSE', 'THIRD_PARTY_NOTICES.md', 'licenses/fonts', 'unins000.exe')) {
    if (-not (Test-Path -LiteralPath (Join-Path $dir $file))) { throw "Installed file missing: $file" }
}
Write-Output 'PASS: installed files'

$config = Get-Content -Raw -LiteralPath (Join-Path $dir 'cielon-update.json') | ConvertFrom-Json
if (-not $config.releases_url.StartsWith('https://')) { throw "Unexpected update feed: $($config.releases_url)" }
Write-Output 'PASS: update-managed install'

$info = New-Object Diagnostics.ProcessStartInfo
$info.FileName = $exe
$info.Arguments = '--version'
$info.UseShellExecute = $false
$info.CreateNoWindow = $true
$info.RedirectStandardOutput = $true
$info.RedirectStandardError = $true
$process = [Diagnostics.Process]::Start($info)
try {
    $stdout = $process.StandardOutput.ReadToEndAsync()
    $null = $process.StandardError.ReadToEndAsync()
    if (-not $process.WaitForExit(10000)) { $process.Kill(); throw 'Installed version probe timed out' }
    if ($process.ExitCode -ne 0 -or $stdout.Result.Trim() -ne "cielon $version") {
        throw "Installed executable reports '$($stdout.Result.Trim())', expected 'cielon $version'"
    }
} finally { $process.Dispose() }
Write-Output "PASS: installed executable is $version"

$entry = Get-ItemProperty -LiteralPath $uninstallKey
if ($entry.DisplayVersion -ne $version) { throw "DisplayVersion is '$($entry.DisplayVersion)', expected '$version'" }
if ($entry.DisplayName -ne 'Cielon') { throw "DisplayName is '$($entry.DisplayName)'" }
$installed = [IO.Path]::GetFullPath($entry.InstallLocation).TrimEnd('\')
if ($installed -ne [IO.Path]::GetFullPath($dir).TrimEnd('\')) { throw "InstallLocation is '$installed'" }
$command = (Get-ItemProperty -LiteralPath "$protocolKey\shell\open\command").'(default)'
if ($command -ne "`"$exe`" `"%1`"") { throw "cielon:// handler is '$command'" }
$aumid = Get-ItemProperty -LiteralPath $aumidKey
if ($aumid.DisplayName -ne 'Cielon') { throw "AUMID DisplayName is '$($aumid.DisplayName)'" }
$expectedIcon = Join-Path $dir 'cielon.ico'
if ($aumid.IconUri -ne $expectedIcon) { throw "AUMID IconUri is '$($aumid.IconUri)', expected '$expectedIcon'" }
if (-not (Test-Path -LiteralPath $shortcut)) { throw "Start menu shortcut missing: $shortcut" }
Write-Output 'PASS: uninstall entry, cielon:// handler, AUMID registration, Start menu shortcut'

Set-Content -LiteralPath (Join-Path $dir 'cielon.exe.old') -Value 'previous image'
New-Item -ItemType Directory -Path (Join-Path $dir '.cielon-update-test') | Out-Null
Set-Content -LiteralPath (Join-Path $dir '.cielon-update-test/cielon.exe') -Value 'staged'

Invoke-Checked (Join-Path $dir 'unins000.exe') @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART') 'Uninstall'
Wait-Until { -not (Test-Path -LiteralPath $uninstallKey) } 'the uninstall entry to disappear'
Wait-Until { -not (Test-Path -LiteralPath $exe) } 'cielon.exe to be removed'
foreach ($leftover in @('cielon.exe.old', '.cielon-update-test', 'cielon-update.json', 'licenses')) {
    Wait-Until { -not (Test-Path -LiteralPath (Join-Path $dir $leftover)) } "$leftover to be removed"
}
if (Test-Path -LiteralPath $protocolKey) { throw 'cielon:// handler survived uninstall' }
if (Test-Path -LiteralPath $aumidKey) { throw 'AUMID registration survived uninstall' }
if (Test-Path -LiteralPath $shortcut) { throw 'Start menu shortcut survived uninstall' }
Write-Output 'PASS: uninstall removes the install, update leftovers, and registrations'
if ((Get-ZeronRegistration) -ne $neighbor) { throw "Uninstall changed Zeron's registration" }
