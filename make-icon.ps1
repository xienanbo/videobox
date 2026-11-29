$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

$outDir = 'C:\workspace-cc\videobox\assets'
New-Item -ItemType Directory -Force -Path $outDir | Out-Null

function New-RoundedPath([float]$x, [float]$y, [float]$w, [float]$h, [float]$r) {
    $p = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = $r * 2
    $p.AddArc($x, $y, $d, $d, 180, 90)
    $p.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
    $p.AddArc($x + $w - $d, $y + $h - $d, $d, $d, 0, 90)
    $p.AddArc($x, $y + $h - $d, $d, $d, 90, 90)
    $p.CloseFigure()
    return $p
}

function Render([int]$S) {
    $bmp = New-Object System.Drawing.Bitmap($S, $S, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)

    $scale = $S / 256.0
    $pad = 6 * $scale
    $w = $S - 2 * $pad
    $h = $S - 2 * $pad
    $r = 54 * $scale
    $path = New-RoundedPath $pad $pad $w $h $r

    $rect = [System.Drawing.RectangleF]::new(0, 0, $S, $S)
    $c1 = [System.Drawing.Color]::FromArgb(255, 34, 211, 238)
    $c2 = [System.Drawing.Color]::FromArgb(255, 139, 92, 246)
    $brush = New-Object System.Drawing.Drawing2D.LinearGradientBrush($rect, $c1, $c2, 45.0)
    $g.FillPath($brush, $path)

    $hlRect = [System.Drawing.RectangleF]::new(0, 0, $S, $S * 0.62)
    $h1 = [System.Drawing.Color]::FromArgb(70, 255, 255, 255)
    $h2 = [System.Drawing.Color]::FromArgb(0, 255, 255, 255)
    $hl = New-Object System.Drawing.Drawing2D.LinearGradientBrush($hlRect, $h1, $h2, 90.0)
    $g.SetClip($path)
    $g.FillRectangle($hl, $hlRect)
    $g.ResetClip()

    $alpha = if ($S -le 32) { 90 } else { 60 }
    $pen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb($alpha, 255, 255, 255), [math]::Max(1.0, 1.4 * $scale))
    $g.DrawPath($pen, $path)

    $pts = @(
        (New-Object System.Drawing.PointF((93 * $scale), (80 * $scale))),
        (New-Object System.Drawing.PointF((93 * $scale), (176 * $scale))),
        (New-Object System.Drawing.PointF((183 * $scale), (128 * $scale)))
    )
    $tri = New-Object System.Drawing.Drawing2D.GraphicsPath
    $tri.AddPolygon($pts)
    $white = [System.Drawing.Color]::FromArgb(255, 255, 255, 255)
    $fill = New-Object System.Drawing.SolidBrush($white)
    $g.FillPath($fill, $tri)
    $stroke = New-Object System.Drawing.Pen($white, [math]::Max(1.0, 12 * $scale))
    $stroke.LineJoin = [System.Drawing.Drawing2D.LineJoin]::Round
    $g.DrawPath($stroke, $tri)

    $g.Dispose()
    return $bmp
}

$sizes = @(16, 24, 32, 48, 64, 128, 256)
$pngBytes = @()
foreach ($s in $sizes) {
    $bmp = Render $s
    $ms = New-Object System.IO.MemoryStream
    $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
    $pngBytes += , $ms.ToArray()
    if ($s -eq 256) { $bmp.Save("$outDir\preview-256.png", [System.Drawing.Imaging.ImageFormat]::Png) }
    $ms.Dispose()
    $bmp.Dispose()
}

$icoPath = "$outDir\VideoBox.ico"
$fs = [System.IO.File]::Create($icoPath)
$bw = New-Object System.IO.BinaryWriter($fs)
$bw.Write([UInt16]0)
$bw.Write([UInt16]1)
$bw.Write([UInt16]$sizes.Count)
$offset = 6 + 16 * $sizes.Count
for ($i = 0; $i -lt $sizes.Count; $i++) {
    $s = $sizes[$i]
    $wByte = if ($s -ge 256) { 0 } else { $s }
    $bw.Write([Byte]$wByte)
    $bw.Write([Byte]$wByte)
    $bw.Write([Byte]0)
    $bw.Write([Byte]0)
    $bw.Write([UInt16]1)
    $bw.Write([UInt16]32)
    $bw.Write([UInt32]$pngBytes[$i].Length)
    $bw.Write([UInt32]$offset)
    $offset += $pngBytes[$i].Length
}
foreach ($b in $pngBytes) { $bw.Write($b) }
$bw.Flush()
$bw.Dispose()
$fs.Dispose()
"icon written: $icoPath (" + (Get-Item $icoPath).Length + " bytes)"
