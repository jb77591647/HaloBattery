# HaloBattery elevated deployment - MUST run in an ADMIN PowerShell.
#
# Legion ACPI WMI (root\WMI -> LENOVO_OTHER_METHOD) is only visible to
# elevated processes, so the sensor cards require halo-battery.exe to run
# with highest privileges. Same approach as Voltide: a scheduled task
# (logon trigger / highest run level) auto-starts it elevated, no UAC
# prompt at logon.
#
# What this script does:
#   1. Probe the Legion WMI method via Invoke-CimMethod (the same mi.dll
#      channel the app uses - no COM CLSID dependency) and run --sensors
#      verification (CPU/GPU temp + fan RPM, plus a per-step trace)
#   2. Stop any running halo-battery process
#   3. Remove the HKCU Run auto-start entry (avoid a non-elevated instance
#      grabbing the single-instance mutex at logon)
#   4. Register scheduled task "HaloBattery" (logon trigger, highest level)
#   5. Start it immediately via the scheduled task
#
# Rollback: Unregister-ScheduledTask -TaskName "HaloBattery" -Confirm:$false,
# then start the exe normally, or re-enable "auto start" from the tray menu.

$ErrorActionPreference = "Stop"
$exe = Join-Path $PSScriptRoot "..\target\release\halo-battery.exe"
$exe = [System.IO.Path]::GetFullPath($exe)
$traceFile = Join-Path $env:APPDATA "HaloBattery\sensors-trace.txt"

if (-not (Test-Path $exe)) {
    Write-Host "ERROR: exe not found: $exe"
    exit 1
}
$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $isAdmin) {
    Write-Host "ERROR: please run this script from an ADMIN PowerShell (right-click PowerShell -> Run as Administrator)"
    exit 1
}

$user = "$env:USERDOMAIN\$env:USERNAME"

Write-Host "=== 1a. Probe via Invoke-CimMethod (instance form, same channel as the app) ==="
try {
    $insts = Get-CimInstance -Namespace "root\WMI" -ClassName LENOVO_OTHER_METHOD -ErrorAction Stop
    $inst = $insts | Select-Object -First 1
    if ($null -eq $inst) {
        Write-Host "PROBE: FAILED - LENOVO_OTHER_METHOD exposes no instances (Legion ACPI surface absent)"
    } else {
        $r = Invoke-CimMethod -InputObject $inst -MethodName GetFeatureValue -Arguments @{IDs = [uint32]0x05040000} -ErrorAction Stop
        Write-Host ("PROBE: OK - CPU temp raw value = " + $r.value)
    }
} catch {
    Write-Host ("PROBE: FAILED: " + $_.Exception.Message)
    Write-Host "  (unelevated would be denied; a failure here in ADMIN PS means the Legion ACPI surface is absent)"
}

Write-Host "=== 1b. Stop existing halo-battery process ==="
# Wait for the exe to actually be released - 1c replaces it, and a handle that
# is still open turns the copy into ERROR_SHARING_VIOLATION.
for ($i = 0; $i -lt 10; $i++) {
    $running = @(Get-Process -Name "halo-battery" -ErrorAction SilentlyContinue)
    if ($running.Count -eq 0) { break }
    $running | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 500
}
Write-Host ("stopped " + $running.Count + " instance(s)")

Write-Host "=== 1c. Deploy staged build (if present) ==="
# The release exe is locked while the app runs, so fresh builds land in
# target-rel2 first; once the old process is stopped we swap it in - so the
# verification below (1d) always exercises the NEWEST build.
$stage = Join-Path $PSScriptRoot "..\target-rel2\release\halo-battery.exe"
$stage = [System.IO.Path]::GetFullPath($stage)
if (Test-Path $stage) {
    if ((Get-Item $stage).LastWriteTime -gt (Get-Item $exe).LastWriteTime) {
        Copy-Item $stage $exe -Force
        Write-Host ("OK: deployed staged build -> " + $exe)
    } else {
        Write-Host "SKIP: staged build is not newer than the deployed exe"
    }
} else {
    Write-Host "SKIP: no staged build found (keeping current exe)"
}

Write-Host "=== 1d. Full-link verification (--sensors, elevated, newest build) ==="
# The exe is a windows-subsystem binary: invoking it with '&' returns at once
# and leaves $LASTEXITCODE empty, which is how an earlier run of this script
# ended up reading a STALE sensors.txt from a previous session and reporting
# the old verdict as if it were fresh. Start-Process -Wait actually waits, and
# both output files are cleared first so any line printed below is this run's.
$sensorFile = Join-Path $env:APPDATA "HaloBattery\sensors.txt"
$traceFile = Join-Path $env:APPDATA "HaloBattery\sensors-trace.txt"
Remove-Item $sensorFile, $traceFile -ErrorAction SilentlyContinue
$stdout = Join-Path $env:TEMP "halo-sensors-stdout.txt"
$proc = Start-Process -FilePath $exe -ArgumentList "--sensors" -NoNewWindow -Wait -PassThru -RedirectStandardOutput $stdout
Write-Host ("exit code: " + $proc.ExitCode)
if (Test-Path $stdout) { Write-Host "--- stdout ---"; Get-Content $stdout }
if (Test-Path $sensorFile) { Write-Host "--- sensors.txt ---"; Get-Content $sensorFile } else { Write-Host "WARN: sensor output not created: $sensorFile" }
if (Test-Path $traceFile) { Write-Host "--- trace ---"; Get-Content $traceFile } else { Write-Host "WARN: no trace file (the probe died before writing anything)" }

Write-Host "=== 2. Remove HKCU Run auto-start (scheduled task takes over) ==="
Remove-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "HaloBattery" -ErrorAction SilentlyContinue

Write-Host "=== 3. Register scheduled task HaloBattery (logon trigger, highest) ==="
$action = New-ScheduledTaskAction -Execute $exe
# No -User here on purpose: a UserId on the logon trigger only matches that exact
# account string, and it silently fails for other logon types (RDP vs console vs
# autologon). A bare logon trigger fires for any interactive logon, which is what
# we want on a single-user machine.
$trigger = New-ScheduledTaskTrigger -AtLogOn
$principal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Highest
# StartWhenAvailable: if the logon event was missed (machine busy, task service
# still starting), run as soon as possible instead of waiting for the next logon.
$settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit 0 -StartWhenAvailable
Register-ScheduledTask -TaskName "HaloBattery" -Action $action -Trigger $trigger -Principal $principal -Settings $settings -Force | Out-Null
if ($LASTEXITCODE -ne 0 -and $LASTEXITCODE -ne $null) {
    Write-Host "ERROR: Register-ScheduledTask failed, exit code $LASTEXITCODE"
    exit 1
}
$reg = Get-ScheduledTask -TaskName "HaloBattery"
$trg = $reg.Triggers | Select-Object -First 1
Write-Host ("registered: state=" + $reg.State + " trigger-user='" + $trg.UserId + "' runlevel=" + $reg.Principal.RunLevel)

Write-Host "=== 4. Start via scheduled task ==="
Start-ScheduledTask -TaskName "HaloBattery"

Start-Sleep -Seconds 5
$p = @(Get-Process -Name "halo-battery" -ErrorAction SilentlyContinue)
if ($p.Count -gt 0) {
    Write-Host ("OK: halo-battery running, " + $p.Count + " instance(s)")
    foreach ($one in $p) {
        $started = ""
        try { $started = $one.StartTime.ToString("HH:mm:ss") } catch { $started = "?" }
        Write-Host ("   pid=" + $one.Id + " started=" + $started)
    }
    if ($p.Count -gt 1) {
        Write-Host "NOTE: more than one instance - the single-instance mutex did not catch it (report this)."
    }
    Write-Host "DONE: click the tray icon - CPU / GPU temp cards (with fan RPM) should appear in the popup."
} else {
    $info = Get-ScheduledTaskInfo -TaskName "HaloBattery"
    Write-Host "WARN: process not started. LastTaskResult=" $info.LastTaskResult
    Write-Host "Retry with: Start-ScheduledTask -TaskName HaloBattery"
}

Write-Host "=== 5. Startup log (newest first) ==="
$log = Join-Path $env:APPDATA "HaloBattery\startup.log"
if (Test-Path $log) {
    Get-Content $log -Tail 12
    Write-Host ("(full log: " + $log + ")")
} else {
    Write-Host "WARN: no startup log yet - this build predates v0.15.1"
}
