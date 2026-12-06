# Draws the DroidBox icon (green rounded square, white "D" with two antennas)
# and writes droidbox.ico (16-256 px) and droidbox.png (256 px) next to this script.
#   powershell -ExecutionPolicy Bypass -File .\assets\make-icon.ps1
Add-Type -AssemblyName System.Drawing

function New-IconBitmap([int]$s) {
    $k = $s / 256.0
    $bmp = New-Object System.Drawing.Bitmap $s, $s, ([System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)

    # Background: rounded square with a green gradient.
    $m = 8 * $k; $w = $s - 2 * $m; $r = 56 * $k
    $bg = New-Object System.Drawing.Drawing2D.GraphicsPath
    $bg.AddArc($m, $m, 2 * $r, 2 * $r, 180, 90)
    $bg.AddArc($m + $w - 2 * $r, $m, 2 * $r, 2 * $r, 270, 90)
    $bg.AddArc($m + $w - 2 * $r, $m + $w - 2 * $r, 2 * $r, 2 * $r, 0, 90)
    $bg.AddArc($m, $m + $w - 2 * $r, 2 * $r, 2 * $r, 90, 90)
    $bg.CloseFigure()
    $grad = New-Object System.Drawing.Drawing2D.LinearGradientBrush (New-Object System.Drawing.PointF 0, 0), (New-Object System.Drawing.PointF $s, $s), ([System.Drawing.Color]::FromArgb(255, 0x4A, 0xE5, 0x8E)), ([System.Drawing.Color]::FromArgb(255, 0x10, 0x9A, 0x55))
    $g.FillPath($grad, $bg)

    $white = [System.Drawing.Color]::White
    $dark = [System.Drawing.Color]::FromArgb(255, 0x16, 0x8A, 0x50)

    # Antennas (behind the letter, so they start inside it).
    $pen = New-Object System.Drawing.Pen $white, ([Math]::Max(1.2, 11 * $k))
    $pen.StartCap = [System.Drawing.Drawing2D.LineCap]::Round
    $pen.EndCap = [System.Drawing.Drawing2D.LineCap]::Round
    $g.DrawLine($pen, 104 * $k, 84 * $k, 86 * $k, 50 * $k)
    $g.DrawLine($pen, 146 * $k, 84 * $k, 166 * $k, 50 * $k)
    $tip = New-Object System.Drawing.SolidBrush $white
    $tr = [Math]::Max(1.0, 9 * $k)
    $g.FillEllipse($tip, 86 * $k - $tr, 50 * $k - $tr, 2 * $tr, 2 * $tr)
    $g.FillEllipse($tip, 166 * $k - $tr, 50 * $k - $tr, 2 * $tr, 2 * $tr)

    # "D": stem + half ellipse, with a darker counter.
    function Add-D($path, $x0, $y0, $y1, $cx, $rx) {
        $ry = ($y1 - $y0) / 2
        $path.AddLine($x0, $y0, $cx, $y0)
        $path.AddArc($cx - $rx, $y0, 2 * $rx, 2 * $ry, 270, 180)
        $path.AddLine($cx, $y1, $x0, $y1)
        $path.CloseFigure()
    }
    $outer = New-Object System.Drawing.Drawing2D.GraphicsPath
    Add-D $outer (70 * $k) (78 * $k) (204 * $k) (122 * $k) (66 * $k)
    $g.FillPath((New-Object System.Drawing.SolidBrush $white), $outer)
    $inner = New-Object System.Drawing.Drawing2D.GraphicsPath
    Add-D $inner (100 * $k) (106 * $k) (176 * $k) (122 * $k) (37 * $k)
    $g.FillPath((New-Object System.Drawing.SolidBrush $dark), $inner)

    # Two eyes in the counter (skipped when too small to read).
    if ($s -ge 32) {
        $eye = New-Object System.Drawing.SolidBrush $white
        $er = 7 * $k
        $g.FillEllipse($eye, 118 * $k - $er, 141 * $k - $er, 2 * $er, 2 * $er)
        $g.FillEllipse($eye, 142 * $k - $er, 141 * $k - $er, 2 * $er, 2 * $er)
    }
    $g.Dispose()
    return $bmp
}

# Classic ICO image: 32-bit BGRA DIB (bottom-up) + empty AND mask. Every Windows
# API reads these; PNG entries are only used for 256 px.
function ConvertTo-IcoDib($bmp) {
    $s = $bmp.Width
    $ms = New-Object System.IO.MemoryStream
    $w = New-Object System.IO.BinaryWriter $ms
    $w.Write([UInt32]40); $w.Write([Int32]$s); $w.Write([Int32](2 * $s))
    $w.Write([UInt16]1); $w.Write([UInt16]32); $w.Write([UInt32]0)
    $w.Write([UInt32]0); $w.Write([Int32]0); $w.Write([Int32]0); $w.Write([UInt32]0); $w.Write([UInt32]0)
    for ($y = $s - 1; $y -ge 0; $y--) {
        for ($x = 0; $x -lt $s; $x++) {
            $c = $bmp.GetPixel($x, $y)
            $w.Write([byte]$c.B); $w.Write([byte]$c.G); $w.Write([byte]$c.R); $w.Write([byte]$c.A)
        }
    }
    $maskRow = [Math]::Ceiling($s / 32) * 4
    $w.Write((New-Object byte[] ($maskRow * $s)))
    $w.Flush()
    return , $ms.ToArray()
}

$dir = $PSScriptRoot
$sizes = 16, 24, 32, 48, 64, 128, 256
$pngs = foreach ($s in $sizes) {
    $bmp = New-IconBitmap $s
    if ($s -eq 256) {
        $ms = New-Object System.IO.MemoryStream
        $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
        $bmp.Save((Join-Path $dir "droidbox.png"), [System.Drawing.Imaging.ImageFormat]::Png)
        $data = $ms.ToArray()
    } else {
        $data = ConvertTo-IcoDib $bmp
    }
    $bmp.Dispose()
    , $data
}

# ICO container.
$out = New-Object System.IO.MemoryStream
$bw = New-Object System.IO.BinaryWriter $out
$bw.Write([UInt16]0); $bw.Write([UInt16]1); $bw.Write([UInt16]$sizes.Count)
$offset = 6 + 16 * $sizes.Count
for ($i = 0; $i -lt $sizes.Count; $i++) {
    $s = $sizes[$i]; $len = $pngs[$i].Length
    $dim = if ($s -ge 256) { 0 } else { $s }
    $bw.Write([byte]$dim); $bw.Write([byte]$dim); $bw.Write([byte]0); $bw.Write([byte]0)
    $bw.Write([UInt16]1); $bw.Write([UInt16]32); $bw.Write([UInt32]$len); $bw.Write([UInt32]$offset)
    $offset += $len
}
foreach ($p in $pngs) { $bw.Write($p) }
$bw.Flush()
[System.IO.File]::WriteAllBytes((Join-Path $dir "droidbox.ico"), $out.ToArray())
Write-Host "wrote droidbox.ico and droidbox.png"
