# HaloBattery elevated deployment - MUST run in an ADMIN PowerShell.
#
# Legion ACPI WMI (root\WMI -> LENOVO_OTHER_METHOD) is only visible to
# elevated processes, so the sensor cards require halo-battery.exe to run
# with highest privileges. Same approach as Voltide: a scheduled task
# (logon trigger / highest run level) auto-starts it elevated, no UAC
# prompt at logon.
#
# What this script does:
#   1. Probe the WbemLocator COM class and run --sensors verification
#      (CPU/GPU temp + fan RPM, plus a per-step HRESULT trace)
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

Write-Host "=== 1a. Probe WbemLocator COM class (CLSID registration check) ==="
$clsid = [Guid]"4590F811-1D3B-11D2-895B-00C04FB984FB"
$type = [Type]::GetTypeFromCLSID($clsid)
if ($null -eq $type) {
    Write-Host "PROBE: CLSID not registered (GetTypeFromCLSID returned null)"
} else {
    try {
        $obj = [Activator]::CreateInstance($type)
        Write-Host "PROBE: CLSID OK - WbemLocator created"
        [System.Runtime.InteropServices.Marshal]::ReleaseComObject($obj) | Out-Null
    } catch {
        Write-Host ("PROBE: CLSID create FAILED: " + $_.Exception.Message)
    }
}

Write-Host "=== 1b. Verify WMI channel (--sensors) ==="
Remove-Item $traceFile -ErrorAction SilentlyContinue
& $exe --sensors
$sensorFile = Join-Path $env:APPDATA "HaloBattery\sensors.txt"
$traceFile = Join-Path $env:APPDATA "HaloBattery\sensors-trace.txt"
if (Test-Path $sensorFile) { Get-Content $sensorFile } else { Write-Host "WARN: sensor output not created: $sensorFile" }
if (Test-Path $traceFile) { Write-Host "--- trace ---"; Get-Content $traceFile }

Write-Host "=== 2. Stop existing halo-battery process ==="
Get-Process -Name "halo-battery" -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Seconds 1

Write-Host "=== 3. Remove HKCU Run auto-start (scheduled task takes over) ==="
Remove-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "HaloBattery" -ErrorAction SilentlyContinue

Write-Host "=== 4. Register scheduled task HaloBattery (logon trigger, highest) ==="
$action = New-ScheduledTaskAction -Execute $exe
$trigger = New-ScheduledTaskTrigger -AtLogOn -User $user
$principal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Highest
$settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit 0
Register-ScheduledTask -TaskName "HaloBattery" -Action $action -Trigger $trigger -Principal $principal -Settings $settings -Force | Out-Null
if ($LASTEXITCODE -ne 0 -and $LASTEXITCODE -ne $null) {
    Write-Host "ERROR: Register-ScheduledTask failed, exit code $LASTEXITCODE"
    exit 1
}

Write-Host "=== 5. Start via scheduled task ==="
Start-ScheduledTask -TaskName "HaloBattery"

Start-Sleep -Seconds 5
$p = Get-Process -Name "halo-battery" -ErrorAction SilentlyContinue
if ($p) {
    Write-Host ("OK: halo-battery running, pid=" + $p.Id)
    Write-Host "DONE: click the tray icon - CPU / GPU temp cards (with fan RPM) should appear in the popup."
} else {
    $info = Get-ScheduledTaskInfo -TaskName "HaloBattery"
    Write-Host "WARN: process not started. LastTaskResult=" $info.LastTaskResult
    Write-Host "Retry with: Start-ScheduledTask -TaskName HaloBattery"
}
