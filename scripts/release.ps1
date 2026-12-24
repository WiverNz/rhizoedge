# Accept both PowerShell switches and the same arguments as release.sh.
$ErrorActionPreference = 'Stop'
$options = @{ '-DryRun' = '--dry-run'; '-Yes' = '--yes'; '-Push' = '--push'; '-Check' = '--check'; '-Firmware' = '--firmware'; '-Help' = '--help' }
$arguments = @(foreach ($arg in $args) {
    if ($options.ContainsKey("$arg")) { $options["$arg"] } else { "$arg" }
})
if (Get-Command py.exe -CommandType Application -ErrorAction SilentlyContinue) {
    & py.exe -3 "$PSScriptRoot/release.py" @arguments
} else {
    & python "$PSScriptRoot/release.py" @arguments
}
exit $LASTEXITCODE
