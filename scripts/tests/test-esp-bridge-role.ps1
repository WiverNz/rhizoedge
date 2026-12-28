# Get-BridgeRole: 10c4:ea60 alone never makes a bridge an ESP32 board.
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot '../firmware/esp-wsl-common.ps1')
$n = 'CP2102N USB to UART Bridge Controller'
$cases = @(
    @('0001', 'CP2102 USB to UART Bridge Controller', @(), 'excluded'),
    @('0001', $n, @('0001'), 'excluded'),
    @('F470D2EADBBEF011B713C17948E9DE0F', $n, @(), 'esp'),
    @('ABCD', 'CP2102 USB to UART Bridge Controller', @(), 'unknown'),
    @('ABCD', $null, @(), 'unknown'),
    @('abcd', 'CP2102 USB to UART Bridge Controller', @('ABCD'), 'esp'),
    @('F470D2EADBBEF011B713C17948E9DE0F', $n, @('ABCD'), 'excluded')
)
$failed = 0
foreach ($c in $cases) {
    $r = Get-BridgeRole $c[0] $c[1] $c[2]
    if ($r.Role -ne $c[3]) { Write-Host "FAIL $($c[0]) '$($c[1])' [$($c[2] -join ',')]: $($r.Role), expected $($c[3])"; $failed++ }
}
if ($failed) { exit 1 }
Write-Host "OK - $($cases.Count) bridge role cases"
