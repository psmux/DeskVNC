# Time Windows UAC prompts through Boundary with remote-bench watch.
# See docs/benchmarks/boundary-secure-desktop.md.
param([string]$Mode = "fix", [int]$Rounds = 10, [string]$Exe = "", [switch]$Fresh)
# Time UAC prompts through Boundary. Mode "main": host only (session ends at
# each prompt, so -Fresh restarts it every round). Mode "fix": host plus the
# SYSTEM secure desktop helper.
$ErrorActionPreference = 'Continue'
# Every way out of a prompt (the helper that types Escape, the kill that
# backs it up) runs as SYSTEM through a scheduled task, which only an
# administrator can make. Without one, a prompt could be left on screen.
$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) { "Run this from an elevated shell: it needs SYSTEM tasks to dismiss prompts"; exit 2 }
$D = Join-Path $env:USERPROFILE "bsbench"; New-Item -ItemType Directory -Force $D | Out-Null
$X = if ($Exe) { $Exe } else { "$D\remote-bench-$Mode.exe" }
function Now { [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds() }
function Log($m) { $l = "$(Now) $m"; $l; Add-Content "$D\events-$Mode.log" $l }
'CreateObject("WScript.Shell").Run """" & WScript.Arguments(0) & """", 0, False' | Out-File -Encoding ascii "$D\run.vbs"
function Task($name, $cmdfile, $system) {
  $a = New-ScheduledTaskAction -Execute "wscript.exe" -Argument "`"$D\run.vbs`" `"$cmdfile`""
  if ($system) { $p = New-ScheduledTaskPrincipal -UserId "SYSTEM" -LogonType ServiceAccount -RunLevel Highest }
  else { $p = New-ScheduledTaskPrincipal -UserId "$env:USERDOMAIN\$env:USERNAME" -LogonType Interactive }
  Register-ScheduledTask -TaskName $name -Action $a -Principal $p -Force | Out-Null
}
function SysKill($what) { "@taskkill /f $what > nul 2>&1" | Out-File -Encoding ascii "$D\kill.cmd"; Start-ScheduledTask "bsbench-kill"; Start-Sleep 2 }
Remove-Item "$D\events-$Mode.log","$D\host-$Mode.err","$D\watch-$Mode.log","$D\watch-$Mode-all.log","$D\helper.err","$D\cmd.txt" -ErrorAction SilentlyContinue
"@echo" | Out-File -Encoding ascii "$D\kill.cmd"; Task "bsbench-kill" "$D\kill.cmd" $true
"@`"$X`" host --secs 1800 > `"$D\host-$Mode.out`" 2> `"$D\host-$Mode.err`"" | Out-File -Encoding ascii "$D\host.cmd"
Task "bsbench-host" "$D\host.cmd" $false
if ($Mode -match "fix") {
  "@`"$X`" secure-helper 2> `"$D\helper.err`"" | Out-File -Encoding ascii "$D\helper-run.cmd"
  "@`"$X`" system-spawn --session 1 --exe C:\Windows\System32\cmd.exe --args `"/c $D\helper-run.cmd`" > `"$D\spawn.out`" 2>&1" | Out-File -Encoding ascii "$D\helper.cmd"
  Task "bsbench-helper" "$D\helper.cmd" $true
  Start-ScheduledTask "bsbench-helper"; Start-Sleep 3; Log "helper started: $(Get-Content $D\spawn.out -Raw)"
  if (-not (Get-ChildItem \\.\pipe\ | ? Name -like "DeskVNCSupport.secure-desktop.*")) {
    Log "the secure desktop helper is not serving; stopping before any prompt"
    SysKill "/im remote-bench.exe"
    foreach ($t in "bsbench-host","bsbench-helper","bsbench-kill") { Unregister-ScheduledTask $t -Confirm:$false -ErrorAction SilentlyContinue }
    exit 3
  }
}
"@powershell -NoProfile -WindowStyle Hidden -Command `"Start-Process notepad -Verb RunAs`"" | Out-File -Encoding ascii "$D\uac.cmd"
Task "bsbench-uac" "$D\uac.cmd" $false
function StartSession {
  Remove-Item "$D\host-$Mode.out","$D\watch-$Mode.log" -ErrorAction SilentlyContinue
  Start-ScheduledTask "bsbench-host"; Log "host started ($Mode)"
  $inv = $null; $lim = (Now) + 30000
  while (-not $inv -and (Now) -lt $lim) { Start-Sleep -Milliseconds 300; if (Test-Path "$D\host-$Mode.out") { $t = Get-Content "$D\host-$Mode.out" -Raw; if ($t -match 'INVITATION (\S+)') { $inv = $Matches[1] } } }
  if (-not $inv) { Log "no invitation"; return $false }
  "INVITATION $inv" | Out-File -Encoding ascii "$D\ticket-$Mode.txt"
  $script:w = Start-Process $X -ArgumentList "watch --target @$D\ticket-$Mode.txt --secs 1700 --cmd $D\cmd.txt" -RedirectStandardOutput "$D\watch-$Mode.log" -RedirectStandardError "$D\watch-$Mode.err" -PassThru -WindowStyle Hidden
  Start-Sleep 8; return $true
}
function StopSession {
  "quit" | Out-File -Encoding ascii "$D\cmd.txt"; Start-Sleep 2
  Get-Process remote-bench -ErrorAction SilentlyContinue | ? { $_.SessionId -ne 0 -or $true } | % { Stop-Process $_ -Force -ErrorAction SilentlyContinue }
  Start-Sleep 1
}
$ok = StartSession
if (-not $ok) { Log "abort" } else {
for ($i = 1; $i -le $Rounds; $i++) {
  if ($Fresh -and $i -gt 1) {
    Get-Content "$D\watch-$Mode.log" | Add-Content "$D\watch-$Mode-all.log"; Add-Content "$D\watch-$Mode-all.log" "ROUND-END"
    "quit" | Out-File -Encoding ascii "$D\cmd.txt"; Start-Sleep 2
    Get-Process remote-bench -ErrorAction SilentlyContinue | ? { $_.Id -ne $PID } | % { Stop-Process $_ -Force -ErrorAction SilentlyContinue }
    SysKill "/im remote-bench.exe"
    if (-not (StartSession)) { Log "round $i no session"; continue }
  }
  $t0 = Now; Start-ScheduledTask "bsbench-uac"; Log "round $i trigger"
  $c = $null; $lim = (Now) + 15000
  while (-not $c -and (Now) -lt $lim) { $c = Get-Process consent -ErrorAction SilentlyContinue; if (-not $c) { Start-Sleep -Milliseconds 10 } }
  if (-not $c) { Log "round $i no consent"; continue }
  $cs = ([DateTimeOffset]$c.StartTime).ToUnixTimeMilliseconds(); Log "round $i consent_start $cs seen_at $(Now)"
  Start-Sleep 5
  "png $D\uac$i-$Mode.png" | Out-File -Encoding ascii "$D\cmd.txt"; Start-Sleep 1
  "key escape" | Out-File -Encoding ascii "$D\cmd.txt"; Log "round $i escape_sent"
  $lim = (Now) + 4000
  while ((Get-Process consent -ErrorAction SilentlyContinue) -and (Now) -lt $lim) { Start-Sleep -Milliseconds 5 }
  if (Get-Process consent -ErrorAction SilentlyContinue) {
    Log "round $i escape_did_not_close"; SysKill "/im consent.exe"
    $lim = (Now) + 8000
    while ((Get-Process consent -ErrorAction SilentlyContinue) -and (Now) -lt $lim) { Start-Sleep -Milliseconds 15 }
  }
  if (Get-Process consent -ErrorAction SilentlyContinue) { Log "round $i CONSENT STILL OPEN" } else { Log "round $i consent_gone" }
  Start-Sleep 5
  "png $D\after$i-$Mode.png" | Out-File -Encoding ascii "$D\cmd.txt"; Start-Sleep 1
  $late = Get-Process notepad -ErrorAction SilentlyContinue | ? { $_.StartTime -gt [DateTimeOffset]::FromUnixTimeMilliseconds($t0).LocalDateTime }
  foreach ($n in $late) { Log "ELEVATED NOTEPAD $($n.Id), killing"; SysKill "/pid $($n.Id)" }
}
}
Get-Content "$D\watch-$Mode.log" -ErrorAction SilentlyContinue | Add-Content "$D\watch-$Mode-all.log"
"quit" | Out-File -Encoding ascii "$D\cmd.txt"; Start-Sleep 3
Get-Process remote-bench -ErrorAction SilentlyContinue | % { Stop-Process $_ -Force -ErrorAction SilentlyContinue }
Start-Sleep 1
if (Get-Process remote-bench -ErrorAction SilentlyContinue) { SysKill "/im remote-bench.exe" }
if (Get-Process consent -ErrorAction SilentlyContinue) { SysKill "/im consent.exe" }
foreach ($t in "bsbench-host","bsbench-helper","bsbench-uac","bsbench-kill") { Unregister-ScheduledTask $t -Confirm:$false -ErrorAction SilentlyContinue }
Log "done; remote-bench left: $((Get-Process remote-bench -ErrorAction SilentlyContinue).Count) consent: $((Get-Process consent -ErrorAction SilentlyContinue).Count)"
