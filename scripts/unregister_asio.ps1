#Requires -RunAsAdministrator
<#
.SYNOPSIS
    Unregisters the 64-bit Custom PreSonus AudioBox 44VSL ASIO driver from Windows 11.
#>
$ErrorActionPreference = "SilentlyContinue"
$clsid = "{4456534C-4153-494F-8000-0000194F0102}"
$driverName = "AudioBox 44VSL Custom"

Remove-Item -Path "Registry::HKEY_CLASSES_ROOT\CLSID\$clsid" -Recurse -Force
Remove-Item -Path "HKLM:\SOFTWARE\ASIO\$driverName" -Recurse -Force

Write-Host "Unregistered '$driverName' ($clsid)." -ForegroundColor Yellow
