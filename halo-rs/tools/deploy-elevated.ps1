# HaloBattery 传感器提权部署 - 必须在【管理员】PowerShell 中运行。
#
# Legion 的 ACPI WMI (root\WMI -> LENOVO_OTHER_METHOD) 只对提权进程可见，
# 所以传感器卡片要求 halo-battery.exe 以最高权限运行。与 Voltide 相同的
# 方案：计划任务 ONLOGON + RL HIGHEST 登录自启，无 UAC 弹窗。
#
# 做了什么：
#   1. 先用 --sensors 模式验证 WMI 通道（打印 CPU/GPU 温度与风扇 RPM）
#   2. 停掉正在运行的 halo-battery
#   3. 删除 HKCU Run 里的 HaloBattery 自启（避免登录时非提权实例抢占单实例互斥体）
#   4. 创建计划任务 "HaloBattery"（ONLOGON / RL HIGHEST）
#   5. 立即通过计划任务启动
#
# 回滚：schtasks /Delete /TN "HaloBattery" /F 然后正常启动 exe，或用托盘菜单
#       重新打开"开机自启"（HKCU Run）。

$ErrorActionPreference = "Stop"
$exe = Join-Path $PSScriptRoot "..\target\release\halo-battery.exe"
$exe = [System.IO.Path]::GetFullPath($exe)

if (-not (Test-Path $exe)) {
    Write-Host "ERROR: not found: $exe"
    exit 1
}
if (-not ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Host "ERROR: 请以管理员身份运行本脚本（右键 PowerShell -> 以管理员身份运行）"
    exit 1
}

Write-Host "=== 1. WMI 通道验证 ==="
& $exe --sensors
$sensorFile = Join-Path $env:APPDATA "HaloBattery\sensors.txt"
if (Test-Path $sensorFile) { Get-Content $sensorFile } else { Write-Host "WARN: 未生成 $sensorFile" }

Write-Host "=== 2. 停止现有进程 ==="
Get-Process -Name "halo-battery" -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Seconds 1

Write-Host "=== 3. 清理 HKCU Run 自启（改由计划任务接管） ==="
Remove-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "HaloBattery" -ErrorAction SilentlyContinue

Write-Host "=== 4. 创建计划任务 HaloBattery (ONLOGON, RL HIGHEST) ==="
schtasks /Create /TN "HaloBattery" /TR "`"$exe`"" /SC ONLOGON /RL HIGHEST /F
if ($LASTEXITCODE -ne 0) {
    Write-Host "ERROR: schtasks /Create 失败，退出码 $LASTEXITCODE"
    exit 1
}

Write-Host "=== 5. 通过计划任务启动 ==="
schtasks /Run /TN "HaloBattery"
if ($LASTEXITCODE -ne 0) {
    Write-Host "ERROR: schtasks /Run 失败，退出码 $LASTEXITCODE"
    exit 1
}

Start-Sleep -Seconds 3
$p = Get-Process -Name "halo-battery" -ErrorAction SilentlyContinue
if ($p) {
    Write-Host ("OK: halo-battery 运行中 pid=" + $p.Id)
    Write-Host "完成：左键点托盘图标，弹窗里应出现 CPU / GPU 温度卡片（含风扇 RPM）。"
} else {
    Write-Host "WARN: 进程未起来，请手动 schtasks /Run /TN HaloBattery 再试。"
}
