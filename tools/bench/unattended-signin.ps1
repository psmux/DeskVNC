# Sign in to connectable, and every prompt, on Windows, from DeskVNC
# Support's own logs.
#
# Run it as the person who set up unattended access, in a normal (not
# elevated) PowerShell, after signing in. It reads the logs beside the
# machine ID and prints, for the last sign in:
#
#   * when the person reached their desktop (the copy at the sign in screen
#     notes it the moment it sees it),
#   * when the service started the app in the tray,
#   * when the copy at the sign in screen stepped aside,
#   * when the app in the tray was listening,
#   * the gap in between, when nobody answered as the machine ID.
#
# With -Prompts it also counts UAC prompts (consent.exe starts) since the
# last boot from the Security log's process creation events, which needs
# "Audit Process Creation" switched on and an elevated shell. Without it,
# count them by hand as docs/unattended-setup.md says.
param(
    [switch]$Prompts
)

$dir = Join-Path $env:LOCALAPPDATA 'Boundary'
$screen = Join-Path $dir 'sign-in-screen.log'
$tray = Join-Path $dir 'unattended.log'

function Times($file, $pattern) {
    if (-not (Test-Path $file)) { return @() }
    Get-Content $file | ForEach-Object {
        if ($_ -match $pattern) { [int64]$Matches[1] }
    }
}

$desktop = Times $screen 'at their desktop, at (\d+) ms' | Select-Object -Last 1
$started = Times $screen 'started the app for the person signed in, at (\d+) ms' | Select-Object -Last 1
$aside = Times $screen 'stepped aside for the app in the tray, at (\d+) ms' | Select-Object -Last 1
$listening = Times $tray 'listening, at (\d+) ms' | Select-Object -Last 1

function Show($label, $at) {
    if ($null -eq $at) { "{0,-40} not in the logs" -f $label; return }
    if ($null -eq $desktop) { "{0,-40} {1} ms" -f $label, $at; return }
    "{0,-40} +{1} ms" -f $label, ($at - $desktop)
}

"Last sign in, measured from the moment the person reached their desktop:"
Show 'person at their desktop' $desktop
Show 'service started the app in the tray' $started
Show 'sign in screen copy stepped aside' $aside
Show 'app in the tray listening' $listening
if ($aside -and $listening) {
    "{0,-40} {1} ms" -f 'nobody answering as the machine ID', [math]::Max(0, $listening - $aside)
}

if ($Prompts) {
    $boot = (Get-CimInstance Win32_OperatingSystem).LastBootUpTime
    $consent = Get-WinEvent -FilterHashtable @{ LogName = 'Security'; Id = 4688; StartTime = $boot } -ErrorAction SilentlyContinue |
        Where-Object { $_.Message -match 'consent\.exe' }
    "UAC prompts since boot ({0}): {1}" -f $boot, @($consent).Count
}
