#Requires -RunAsAdministrator
<#
.SYNOPSIS
    Registers the 64-bit Custom PreSonus AudioBox 44VSL ASIO driver (44vsl_asio.dll) on Windows 11.
#>
param(
    [string]$DllPath = (Join-Path $PSScriptRoot "..\target\release\44vsl_asio.dll")
)

$ErrorActionPreference = "Stop"
$resolved = (Resolve-Path $DllPath).Path

if (-not (Test-Path $resolved)) {
    Write-Error "DLL not found at $resolved. Run 'cargo build --workspace --release' first."
}

$clsid = "{4456534C-4153-494F-8000-0000194F0102}"
$driverName = "AudioBox 44VSL Custom"

Write-Host "Registering COM CLSID $clsid -> $resolved" -ForegroundColor Cyan
New-Item -Path "Registry::HKEY_CLASSES_ROOT\CLSID\$clsid" -Force | Out-Null
Set-ItemProperty -Path "Registry::HKEY_CLASSES_ROOT\CLSID\$clsid" -Name "(Default)" -Value $driverName

New-Item -Path "Registry::HKEY_CLASSES_ROOT\CLSID\$clsid\InprocServer32" -Force | Out-Null
Set-ItemProperty -Path "Registry::HKEY_CLASSES_ROOT\CLSID\$clsid\InprocServer32" -Name "(Default)" -Value $resolved
Set-ItemProperty -Path "Registry::HKEY_CLASSES_ROOT\CLSID\$clsid\InprocServer32" -Name "ThreadingModel" -Value "Both"

Write-Host "Registering ASIO entry HKLM:\SOFTWARE\ASIO\$driverName" -ForegroundColor Cyan
New-Item -Path "HKLM:\SOFTWARE\ASIO\$driverName" -Force | Out-Null
Set-ItemProperty -Path "HKLM:\SOFTWARE\ASIO\$driverName" -Name "CLSID" -Value $clsid
Set-ItemProperty -Path "HKLM:\SOFTWARE\ASIO\$driverName" -Name "Description" -Value $driverName

Write-Host "Done! '$driverName' is now registered for 64-bit DAWs." -ForegroundColor Green
