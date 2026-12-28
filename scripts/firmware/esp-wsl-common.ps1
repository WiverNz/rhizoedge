# Shared lookup for esp-wsl-attach.ps1 and esp-wsl-detach.ps1. Dot-sourced by
# both; running it directly does nothing.
#
# For Windows hosts that develop against the ESP32-C3 board from WSL2, with
# usbipd-win (https://github.com/dorssel/usbipd-win) installed. Works on Windows
# PowerShell 5.1 and PowerShell 7 with no modules.
#
# Finds the board's USB-UART bridge, never by BUSID: the BUSID depends on which
# physical port the cable is in. VID:PID 10c4:ea60 alone is not enough: it is
# the whole Silicon Labs CP210x family, and the PeakTech P 4390 multimeter
# cable carries one too. A bridge counts as an ESP32 board only when
#   - its USB serial is listed in ESP_USB_SERIAL (environment, or a line
#     ESP_USB_SERIAL=a,b in the untracked local/esp.env), or, without that list,
#   - its USB descriptor is the CP2102N's, which the ESP32-C3 DevKitM-1 carries
#     (the meter cable is a plain CP2102),
# and it is not a known non-ESP bridge. Anything else is reported and ignored.
# A board with a different bridge (CH340, native USB-JTAG) needs ESP_USB_SERIAL
# or a different identifier here.

$EspVidPid = '10c4:ea60'
$EspDescriptor = 'CP2102N USB to UART Bridge Controller'
# USB serial -> what it is. Never opened, attached or detached by these scripts.
$NonEspBridges = @{ '0001' = 'PeakTech P 4390 multimeter cable (CP2102)' }

# Serials from ESP_USB_SERIAL or local/esp.env; empty when not configured.
function Get-EspAllowedSerials {
    $value = $env:ESP_USB_SERIAL
    if (-not $value) {
        $file = Join-Path (Split-Path (Split-Path $PSScriptRoot -Parent) -Parent) 'local/esp.env'
        if (Test-Path $file) {
            $line = Get-Content $file | Where-Object { $_ -match '^\s*ESP_USB_SERIAL\s*=' } | Select-Object -First 1
            if ($line) { $value = ($line -split '=', 2)[1].Trim().Trim('"') }
        }
    }
    if (-not $value) { return , @() }
    return , @($value -split '[,\s]+' | Where-Object { $_ } | ForEach-Object { $_.ToUpper() })
}

# Pure: decides what a CP210x bridge is. Returns @{ Role = esp|excluded|unknown; Reason }.
function Get-BridgeRole([string]$Serial, [string]$Descriptor, [string[]]$Allowed) {
    $key = "$Serial".ToUpper()
    if ($NonEspBridges.ContainsKey($key)) { return @{ Role = 'excluded'; Reason = $NonEspBridges[$key] } }
    if ($Allowed -and $Allowed.Count -gt 0) {
        if ($Allowed -contains $key) { return @{ Role = 'esp'; Reason = 'listed in ESP_USB_SERIAL' } }
        return @{ Role = 'excluded'; Reason = 'not listed in ESP_USB_SERIAL' }
    }
    if ($Descriptor -eq $EspDescriptor) { return @{ Role = 'esp'; Reason = 'CP2102N descriptor' } }
    $shown = if ($Descriptor) { $Descriptor } else { 'no descriptor' }
    return @{ Role = 'unknown'; Reason = "not a CP2102N ($shown); set ESP_USB_SERIAL to use it" }
}

# USB descriptor Windows recorded for a device instance, also while it is
# attached to WSL. $null when unknown.
function Get-UsbDescriptor([string]$InstanceId) {
    try {
        return (Get-PnpDeviceProperty -InstanceId $InstanceId -KeyName DEVPKEY_Device_BusReportedDeviceDesc -ErrorAction Stop).Data
    } catch { return $null }
}

# Every connected 10c4:ea60 bridge with BusId, Serial, Descriptor, Port, Role
# and Reason. Reads `usbipd state` (JSON, includes the serial); without usbipd
# it falls back to the Windows device list (no BusId).
function Get-Cp210xBridges {
    $allowed = Get-EspAllowedSerials
    $rows = @()
    $devices = $null
    if (Get-Command usbipd -ErrorAction SilentlyContinue) {
        $state = Invoke-Usbipd state
        if ($state.ExitCode -eq 0) {
            try {
                $devices = (($state.Output | Where-Object { $_ -notmatch '^usbipd:' }) -join "`n" | ConvertFrom-Json).Devices |
                    Where-Object { $_.BusId -and $_.InstanceId -like 'USB\VID_10C4&PID_EA60\*' } |
                    ForEach-Object { [pscustomobject]@{ BusId = $_.BusId; InstanceId = $_.InstanceId; Description = $_.Description } }
            } catch { $devices = $null }
        }
    }
    if ($null -eq $devices) {
        $devices = Get-CimInstance Win32_PnPEntity -ErrorAction SilentlyContinue |
            Where-Object { $_.PNPDeviceID -like 'USB\VID_10C4&PID_EA60\*' } |
            ForEach-Object { [pscustomobject]@{ BusId = $null; InstanceId = $_.PNPDeviceID; Description = $_.Name } }
    }
    foreach ($d in @($devices)) {
        $serial = ($d.InstanceId -split '\\')[-1]
        $descriptor = Get-UsbDescriptor $d.InstanceId
        $role = Get-BridgeRole $serial $descriptor $allowed
        $port = if ("$($d.Description)" -match '\((COM\d+)\)') { $Matches[1] } else { $null }
        $rows += [pscustomobject]@{
            BusId = $d.BusId; Serial = $serial; Descriptor = $descriptor; Port = $port
            Role = $role.Role; Reason = $role.Reason
        }
    }
    return , $rows
}

# Runs usbipd and returns @{ Output = [string[]]; ExitCode = [int] }.
#
# usbipd writes progress ("usbipd: info: Using WSL distribution ...") to stderr.
# Windows PowerShell 5.1 turns redirected native stderr into ErrorRecords, and
# under the callers' $ErrorActionPreference = 'Stop' the first one aborts the
# script mid-attach. Success is therefore judged by the exit code alone.
function Invoke-Usbipd {
    $saved = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $output = & usbipd @args 2>&1 | ForEach-Object { "$_" }
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $saved
    }
    return @{ Output = @($output); ExitCode = $code }
}

function Assert-Usbipd {
    if (-not (Get-Command usbipd -ErrorAction SilentlyContinue)) {
        Write-Host 'ERROR: usbipd was not found on PATH. Install usbipd-win first.' -ForegroundColor Red
        exit 2
    }
}

# Runs `usbipd list` and returns the rows of ESP32 bridges only (see
# Get-BridgeRole); exits 2 if usbipd fails. Ignored bridges go to the host.
function Find-EspDevice {
    $result = Invoke-Usbipd list
    if ($result.ExitCode -ne 0) {
        Write-Host 'ERROR: `usbipd list` failed:' -ForegroundColor Red
        $result.Output | ForEach-Object { Write-Host "  $_" }
        exit 2
    }
    $bridges = Get-Cp210xBridges
    $esp = @($bridges | Where-Object { $_.Role -eq 'esp' } | ForEach-Object { $_.BusId })
    foreach ($b in $bridges | Where-Object { $_.Role -ne 'esp' }) {
        Write-Host "  ignored: BUSID $($b.BusId) $($b.Port) serial $($b.Serial): $($b.Reason)"
    }
    return , @(ConvertFrom-UsbipdList $result.Output | Where-Object { $esp -contains $_.BusId })
}

# Parses `usbipd list` output and returns every 10c4:ea60 row of its
# "Connected:" section, as objects with BusId, VidPid, Device, and State.
# Callers keep only the BusIds Get-Cp210xBridges classifies as ESP32.
# Pure, and never exits: esp-status.ps1 calls it to report rather than act.
function ConvertFrom-UsbipdList([string[]]$output) {
    $inConnected = $false
    $hits = @()
    foreach ($line in $output) {
        $text = "$line"
        if ($text -match '^\s*Connected:') { $inConnected = $true; continue }
        if ($text -match '^\s*Persisted:') { $inConnected = $false; continue }
        if (-not $inConnected) { continue }

        # BUSID  VID:PID  DEVICE...  STATE  -- columns separated by 2+ spaces.
        if ($text -match '^\s*(?<busid>\d+-[\d.]+)\s+(?<vidpid>[0-9a-fA-F]{4}:[0-9a-fA-F]{4})\s+(?<rest>.+?)\s*$') {
            if ($Matches.vidpid.ToLower() -ne $EspVidPid) { continue }

            $rest = $Matches.rest
            $busid = $Matches.busid
            $vidpid = $Matches.vidpid.ToLower()
            $parts = $rest -split '\s{2,}'
            $state = $parts[-1].Trim()
            $device = ($parts[0..([Math]::Max(0, $parts.Count - 2))] -join ' ').Trim()

            $hits += [pscustomobject]@{
                BusId  = $busid
                VidPid = $vidpid
                Device = $device
                State  = $state
            }
        }
    }
    return , $hits
}

# Exits non-zero unless exactly one matching device is connected; returns it.
#
# An absent device is polled for a few seconds before giving up: for about a
# second after a detach, Windows re-enumerates the bridge and it is missing from
# `usbipd list`, so a detach-then-attach would otherwise fail spuriously. More
# than one match is never retried - that answer will not improve by waiting.
function Get-SingleEspDevice {
    $deadline = (Get-Date).AddSeconds(5)
    $found = Find-EspDevice
    while ($found.Count -eq 0 -and (Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 500
        $found = Find-EspDevice
    }
    if ($found.Count -eq 0) {
        Write-Host "ERROR: no connected ESP32 bridge (CP2102N, or a serial in ESP_USB_SERIAL) found." -ForegroundColor Red
        Write-Host '       Check the USB cable (it must be a data cable) and run `usbipd list`.'
        exit 1
    }
    if ($found.Count -gt 1) {
        Write-Host "ERROR: $($found.Count) ESP32 bridges are connected; refusing to guess:" -ForegroundColor Red
        $found | Format-Table BusId, VidPid, Device, State -AutoSize | Out-String | Write-Host
        Write-Host '       Set ESP_USB_SERIAL (or local/esp.env) to the board you mean, or unplug the other one.'
        exit 1
    }
    return $found[0]
}
