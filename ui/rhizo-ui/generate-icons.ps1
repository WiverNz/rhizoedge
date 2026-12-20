# Regenerate application assets with Windows Imaging Component.
# Run from any directory with PowerShell 7 on Windows.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName PresentationCore
$source = (Resolve-Path "$PSScriptRoot/../../icon.png").Path
$icons = Join-Path $PSScriptRoot 'src-tauri/icons'
$original = [System.Windows.Media.Imaging.BitmapFrame]::Create([Uri]::new($source))
if ($original.PixelWidth -ne $original.PixelHeight) {
    throw 'Expected the square Rhizo Edge source icon.'
}

function Export-IconFrame([int]$size) {
    $scale = $size / $original.PixelWidth
    $transform = [System.Windows.Media.ScaleTransform]::new($scale, $scale)
    $resized = [System.Windows.Media.Imaging.TransformedBitmap]::new($original, $transform)
    $encoder = [System.Windows.Media.Imaging.PngBitmapEncoder]::new()
    $encoder.Frames.Add([System.Windows.Media.Imaging.BitmapFrame]::Create($resized))
    $buffer = [System.IO.MemoryStream]::new()
    $encoder.Save($buffer)
    return ,$buffer.ToArray()
}

# PNG-backed 32-bit ICO frames cover browser tabs, Windows DPI scales and Explorer.
$sizes = 16, 20, 24, 32, 40, 48, 64, 96, 128, 256
$frames = @{}
$ico = [System.IO.MemoryStream]::new()
$writer = [System.IO.BinaryWriter]::new($ico)
$writer.Write([uint16]0)
$writer.Write([uint16]1)
$writer.Write([uint16]$sizes.Count)
$offset = 6 + 16 * $sizes.Count
foreach ($size in $sizes) {
    $frames[$size] = Export-IconFrame $size
    $dimension = [byte]($size % 256)
    $writer.Write([byte[]]@($dimension, $dimension, 0, 0))
    $writer.Write([uint16]1)
    $writer.Write([uint16]32)
    $writer.Write([uint32]$frames[$size].Length)
    $writer.Write([uint32]$offset)
    $offset += $frames[$size].Length
}
foreach ($size in $sizes) { $writer.Write([byte[]]$frames[$size]) }
[System.IO.File]::WriteAllBytes("$icons/icon.ico", $ico.ToArray())
[System.IO.File]::WriteAllBytes("$icons/icon.png", $frames[128])
