# Installs the old version the way a user does, leaves it alone in the tray, and waits until it has
# found, checked and installed the new one from a server on this machine and started again.
$ErrorActionPreference = 'Stop'
$app = Join-Path $env:LOCALAPPDATA 'Remote Play\remote-play.exe'
$data = Join-Path $env:APPDATA 'RemotePlay'
$log = Join-Path $data 'remote-play.log'
function AppVersion { (Get-Item $app).VersionInfo.ProductVersion }
function Running { Get-Process remote-play -ErrorAction SilentlyContinue }
function Logged($text) { Select-String -Path $log -Pattern $text -SimpleMatch -Quiet -ErrorAction SilentlyContinue }

$server = Start-Process python -ArgumentList '-m', 'http.server', '8123', '--bind', '127.0.0.1', '--directory', "$env:RUNNER_TEMP\site" -PassThru -WindowStyle Hidden
try {
    Start-Process "$env:RUNNER_TEMP\old-setup.exe" -ArgumentList '/S' -Wait
    $old = AppVersion
    if ($old -like '99*') { throw "the old installer is already $old" }

    # Without a paired phone the app shows its pairing code at the start, and it never updates meanwhile.
    New-Item -ItemType Directory -Force $data | Out-Null
    Set-Content (Join-Path $data 'paired.txt') (('ab' * 32) + ' Test phone')

    # A file changed after signing must be refused.
    $new = "$env:RUNNER_TEMP\site\new-setup.exe"
    Copy-Item $new "$env:RUNNER_TEMP\good.exe"
    $bytes = [IO.File]::ReadAllBytes($new)
    $bytes[$bytes.Length - 1] = $bytes[$bytes.Length - 1] -bxor 1
    [IO.File]::WriteAllBytes($new, $bytes)
    Start-Process $app -ArgumentList '--minimized'
    $until = (Get-Date).AddSeconds(90)
    while (-not (Logged 'update to 99.0.0 failed')) {
        if ((Get-Date) -gt $until) { throw 'the changed installer was not refused' }
        Start-Sleep 1
    }
    if ((AppVersion) -ne $old) { throw 'the changed installer was installed' }
    Get-Content $log
    Running | Stop-Process -Force
    Start-Sleep 1

    Copy-Item "$env:RUNNER_TEMP\good.exe" $new -Force
    $first = Start-Process $app -ArgumentList '--minimized' -PassThru
    $until = (Get-Date).AddMinutes(4)
    while (-not (Logged 'updated to version 99.0.0')) {
        if ((Get-Date) -gt $until) { throw "no update: still $(AppVersion), running: $((Running).Id)" }
        Start-Sleep 1
    }
    $now = Running
    if (-not $now -or $now.Id -contains $first.Id) { throw 'the app did not start again' }
    if ((AppVersion) -notlike '99*') { throw "the program is still $(AppVersion)" }
    if (Test-Path (Join-Path $data 'update.json')) { throw 'the attempt is still on file' }
    "::notice title=update test::$old refused a changed installer, then updated itself to $(AppVersion) and started again"
}
finally {
    if (Test-Path $log) { Get-Content $log }
    Running | Stop-Process -Force
    Stop-Process -Id $server.Id
}
