# Screenshot regression report (engine separation M6, REG-02). Compares every PNG of a
# baseline smoke run with the PNG of the same name in a new run (same backend, scene, camera
# and frame count: both produced by the same smoke scripts). Reports per image: size match,
# mean absolute channel difference (0-255) and the share of pixels whose largest channel
# difference exceeds -Tolerance. Fails when a pair exceeds -MaxMean or -MaxShare, or when an
# image is missing on either side. Differences still need a human look (open both images).
#   .\scripts\visual-diff.ps1 -Pairs @{ 'artifacts\m1-OLD'='artifacts\m1-NEW'; ... } -Out report.json
param(
    [Parameter(Mandatory = $true)][hashtable]$Pairs,
    [Parameter(Mandatory = $true)][string]$Out,
    [int]$Tolerance = 16,
    [double]$MaxMean = 2.0,
    [double]$MaxShare = 0.01
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

function Compare-Png([string]$a, [string]$b) {
    $x = [System.Drawing.Bitmap]::FromFile((Resolve-Path $a).Path)
    $y = [System.Drawing.Bitmap]::FromFile((Resolve-Path $b).Path)
    try {
        if ($x.Width -ne $y.Width -or $x.Height -ne $y.Height) {
            return [ordered]@{ size_match = $false; a = "$($x.Width)x$($x.Height)"; b = "$($y.Width)x$($y.Height)" }
        }
        $rect = New-Object System.Drawing.Rectangle 0, 0, $x.Width, $x.Height
        $fmt = [System.Drawing.Imaging.PixelFormat]::Format32bppArgb
        $dx = $x.LockBits($rect, [System.Drawing.Imaging.ImageLockMode]::ReadOnly, $fmt)
        $dy = $y.LockBits($rect, [System.Drawing.Imaging.ImageLockMode]::ReadOnly, $fmt)
        $n = $dx.Stride * $x.Height
        $bx = New-Object byte[] $n
        $by = New-Object byte[] $n
        [Runtime.InteropServices.Marshal]::Copy($dx.Scan0, $bx, 0, $n)
        [Runtime.InteropServices.Marshal]::Copy($dy.Scan0, $by, 0, $n)
        $x.UnlockBits($dx); $y.UnlockBits($dy)
        $sum = [double]0; $over = 0; $pixels = $x.Width * $x.Height
        for ($i = 0; $i -lt $n; $i += 4) {
            $d0 = [Math]::Abs([int]$bx[$i] - [int]$by[$i])
            $d1 = [Math]::Abs([int]$bx[$i + 1] - [int]$by[$i + 1])
            $d2 = [Math]::Abs([int]$bx[$i + 2] - [int]$by[$i + 2])
            $sum += $d0 + $d1 + $d2
            if ([Math]::Max($d0, [Math]::Max($d1, $d2)) -gt $Tolerance) { $over++ }
        }
        [ordered]@{
            size_match = $true; size = "$($x.Width)x$($x.Height)"
            mean_abs = [Math]::Round($sum / ($pixels * 3), 4)
            share_over_tolerance = [Math]::Round($over / $pixels, 6)
        }
    } finally { $x.Dispose(); $y.Dispose() }
}

$rows = @(); $failed = 0
foreach ($base in $Pairs.Keys) {
    $new = $Pairs[$base]
    $names = @(Get-ChildItem $base -Filter *.png | ForEach-Object Name) + @(Get-ChildItem $new -Filter *.png | ForEach-Object Name) | Sort-Object -Unique
    foreach ($name in $names) {
        $a = Join-Path $base $name; $b = Join-Path $new $name
        if (-not (Test-Path $a) -or -not (Test-Path $b)) {
            $rows += [ordered]@{ image = $name; base = $a; new = $b; ok = $false; reason = 'missing' }; $failed++; continue
        }
        $r = Compare-Png $a $b
        $ok = $r.size_match -and $r.mean_abs -le $MaxMean -and $r.share_over_tolerance -le $MaxShare
        if (-not $ok) { $failed++ }
        $rows += [ordered]@{ image = $name; base = $a; new = $b; ok = $ok } + $r
    }
}
$report = [ordered]@{ ok = ($failed -eq 0); tolerance = $Tolerance; max_mean = $MaxMean; max_share = $MaxShare; images = $rows }
[IO.File]::WriteAllText($Out, ($report | ConvertTo-Json -Depth 5))
$rows | ForEach-Object { '{0,-22} ok={1} mean={2} share={3} {4}' -f $_.image, $_.ok, $_.mean_abs, $_.share_over_tolerance, $_.reason }
if ($failed) { Write-Output "FAIL: $failed image(s) over the thresholds or missing. Report: $Out"; exit 1 }
Write-Output "PASS: $($rows.Count) images within tolerance. Report: $Out"
