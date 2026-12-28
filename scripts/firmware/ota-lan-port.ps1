# Lets Nodes on the local network reach the Hub's firmware download listener
# (port 8091), the same way the broker on 1883 is reached: a Windows port proxy
# from the computer's LAN address to the WSL2 Docker port, and an inbound
# firewall rule for the local subnet only. Run once, in an elevated PowerShell:
#
#   pwsh -File scripts/firmware/ota-lan-port.ps1 -Address 192.168.178.83
#   pwsh -File scripts/firmware/ota-lan-port.ps1 -Address 192.168.178.83 -Remove
#
# Plain HTTP on the trusted bench network until MQTT/HTTP TLS (M14-011); every
# download needs the token of its update command and every Node checks the
# signatures. The Hub also refuses addresses outside private networks.
param(
    [Parameter(Mandatory = $true)][string]$Address,
    [int]$Port = 8091,
    [switch]$Remove
)
$ErrorActionPreference = 'Stop'
$identity = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
if (-not $identity.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Error 'Run this in an elevated PowerShell (Run as administrator).'
}
$rule = "Rhizo-OTA-LAN-$Port"
netsh interface portproxy delete v4tov4 listenaddress=$Address listenport=$Port 2>$null | Out-Null
netsh advfirewall firewall delete rule name=$rule 2>$null | Out-Null
if ($Remove) {
    Write-Output "removed the port proxy and the firewall rule $rule"
    exit 0
}
netsh interface portproxy add v4tov4 listenaddress=$Address listenport=$Port connectaddress=127.0.0.1 connectport=$Port | Out-Null
netsh advfirewall firewall add rule name=$rule dir=in action=allow protocol=TCP localip=$Address localport=$Port remoteip=LocalSubnet | Out-Null
Write-Output "port proxy ${Address}:$Port -> 127.0.0.1:$Port and firewall rule $rule (local subnet only) added"
