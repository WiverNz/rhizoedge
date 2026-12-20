# Dot-sourced by esp-wsl-attach.ps1 and picoscope-wsl-attach.ps1; running it
# directly does nothing.
#
# `usbipd attach --wsl` can leave its tools mounted in WSL at /run/usbipd-win.
# The unescaped space in "Program Files" gives that /proc/mounts line a seventh
# field, which makes the MicroK8s kubelet exit and restart every few seconds.
# An attached device is served by the kernel and does not need the mount.
#
# Runs umount as root inside the default WSL distribution and touches only that
# path. Plain umount on purpose: it refuses while `usbip-auto-attach` still runs
# from there. A failure is a warning, never a failed attach.
function Remove-UsbipdMount {
    $saved = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & wsl.exe -- mountpoint -q /run/usbipd-win 2>&1 | Out-Null
        if ($LASTEXITCODE -ne 0) { return }
        $out = & wsl.exe -u root -- umount /run/usbipd-win 2>&1 | ForEach-Object { "$_" }
        if ($LASTEXITCODE -eq 0) {
            Write-Host 'Unmounted the leftover /run/usbipd-win in WSL.'
        } else {
            Write-Host "WARNING: could not unmount /run/usbipd-win: $out" -ForegroundColor Yellow
            Write-Host '  In WSL, run: sudo umount /run/usbipd-win'
        }
    } finally {
        $ErrorActionPreference = $saved
    }
}
