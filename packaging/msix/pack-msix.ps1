<#
.SYNOPSIS
    Builds (or reuses) the Microsoft Store compliant binary (--no-default-features --features store),
    renders the required MSIX Store PNG assets matching assets/icon.svg, packages a Store-ready
    .msix via Windows SDK makeappx.exe, and immediately wipes all build caches.
.EXAMPLE
    .\packaging\msix\pack-msix.ps1 -IdentityName "VinnySantos.DockNotes" -Publisher "CN=73B1EB55-0637-4699-9B59-496D26478B09"
    .\packaging\msix\pack-msix.ps1 -ExePath ".\docknotes-store.exe"
#>
param(
    [string]$IdentityName = "VinnySantos.DockNotes",
    [string]$Publisher = "CN=73B1EB55-0637-4699-9B59-496D26478B09",
    [string]$PublisherDisplayName = "Vinny Santos",
    [ValidateSet("x64", "arm64")]
    [string]$Arch = "x64",
    [string]$Version = "",
    [string]$ExePath = ""
)

$ErrorActionPreference = "Stop"
$repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
Set-Location $repoRoot
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"

if (-not $Version) {
    $cargoToml = Get-Content (Join-Path $repoRoot "Cargo.toml") -Raw
    if ($cargoToml -match '(?m)^version\s*=\s*"(\d+\.\d+\.\d+)"') {
        $Version = "$($Matches[1]).0"
    } else {
        $Version = "1.0.0.0"
    }
}

$targetTriple = if ($Arch -eq "arm64") { "aarch64-pc-windows-msvc" } else { "x86_64-pc-windows-msvc" }
$stageDir = Join-Path $repoRoot "packaging\msix\stage-$Arch"
$outMsix = Join-Path $repoRoot "docknotes-$Arch.msix"
$builtFromCargo = $false

function Find-MakeAppx {
    $cmd = Get-Command makeappx.exe -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    $sdkBin = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
    if (Test-Path $sdkBin) {
        $found = Get-ChildItem $sdkBin -Recurse -Filter makeappx.exe -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -match '\\x64\\makeappx\.exe$' } |
            Sort-Object FullName -Descending |
            Select-Object -First 1
        if ($found) { return $found.FullName }
    }
    throw "makeappx.exe not found. Please install the Windows 10/11 SDK."
}

function Add-RoundedRect($path, [float]$x, [float]$y, [float]$w, [float]$h, [float]$r) {
    $d = [Math]::Min($r * 2, [Math]::Min($w, $h))
    $path.AddArc($x, $y, $d, $d, 180, 90)
    $path.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
    $path.AddArc($x + $w - $d, $y + $h - $d, $d, $d, 0, 90)
    $path.AddArc($x, $y + $h - $d, $d, $d, 90, 90)
    $path.CloseFigure()
}

function Fill-RoundedRect($g, [string]$hex, [float]$x, [float]$y, [float]$w, [float]$h, [float]$r, [int]$alpha = 255) {
    $c = [System.Drawing.ColorTranslator]::FromHtml($hex)
    $brush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb($alpha, $c.R, $c.G, $c.B))
    $path = New-Object System.Drawing.Drawing2D.GraphicsPath
    Add-RoundedRect $path $x $y $w $h $r
    $g.FillPath($brush, $path)
    $path.Dispose()
    $brush.Dispose()
}

function Write-StorePngs([string]$assetsOut) {
    Add-Type -AssemblyName System.Drawing
    New-Item -ItemType Directory -Force -Path $assetsOut | Out-Null

    $specs = @(
        @{ Name = "StoreLogo.png"; Size = 50 },
        @{ Name = "Square44x44Logo.png"; Size = 44 },
        @{ Name = "Square150x150Logo.png"; Size = 150 }
    )

    foreach ($spec in $specs) {
        $sz = $spec.Size
        $s = [float]($sz / 256.0)
        $bmp = New-Object System.Drawing.Bitmap($sz, $sz, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
        $g = [System.Drawing.Graphics]::FromImage($bmp)
        $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
        $g.Clear([System.Drawing.Color]::Transparent)

        # Carbon sheet outer frame
        Fill-RoundedRect $g "#181817" (16 * $s) (16 * $s) (224 * $s) (224 * $s) (44 * $s)
        $strokePen = New-Object System.Drawing.Pen([System.Drawing.ColorTranslator]::FromHtml("#3A3833"), [Math]::Max(1.0, 5 * $s))
        $framePath = New-Object System.Drawing.Drawing2D.GraphicsPath
        Add-RoundedRect $framePath (16 * $s) (16 * $s) (224 * $s) (224 * $s) (44 * $s)
        $g.DrawPath($strokePen, $framePath)
        $framePath.Dispose()
        $strokePen.Dispose()

        # Archival paper card
        Fill-RoundedRect $g "#F7F6F2" (48 * $s) (48 * $s) (136 * $s) (160 * $s) (14 * $s)

        # Ochre top pigment rule
        Fill-RoundedRect $g "#C8963E" (48 * $s) (48 * $s) (136 * $s) (12 * $s) (6 * $s)
        $ochreBrush = New-Object System.Drawing.SolidBrush([System.Drawing.ColorTranslator]::FromHtml("#C8963E"))
        $g.FillRectangle($ochreBrush, (48 * $s), (54 * $s), (136 * $s), (6 * $s))
        $ochreBrush.Dispose()

        # Ruled lines on paper
        Fill-RoundedRect $g "#1D1C1A" (68 * $s) (84 * $s) (76 * $s) (10 * $s) (2 * $s)
        Fill-RoundedRect $g "#777269" (68 * $s) (110 * $s) (96 * $s) (5 * $s) (1 * $s) 166
        Fill-RoundedRect $g "#777269" (68 * $s) (130 * $s) (84 * $s) (5 * $s) (1 * $s) 166
        Fill-RoundedRect $g "#777269" (68 * $s) (150 * $s) (92 * $s) (5 * $s) (1 * $s) 166
        Fill-RoundedRect $g "#777269" (68 * $s) (170 * $s) (60 * $s) (5 * $s) (1 * $s) 166

        # Slim archival pigment index ticks on the right
        Fill-RoundedRect $g "#C8963E" (200 * $s) (60 * $s) (12 * $s) (28 * $s) (4 * $s)
        Fill-RoundedRect $g "#B8534B" (200 * $s) (96 * $s) (12 * $s) (28 * $s) (4 * $s)
        Fill-RoundedRect $g "#4A7C9B" (200 * $s) (132 * $s) (12 * $s) (28 * $s) (4 * $s)
        Fill-RoundedRect $g "#4E8268" (200 * $s) (168 * $s) (12 * $s) (28 * $s) (4 * $s)

        $outPath = Join-Path $assetsOut $spec.Name
        $bmp.Save($outPath, [System.Drawing.Imaging.ImageFormat]::Png)
        $g.Dispose()
        $bmp.Dispose()
    }
}

try {
    $makeAppx = Find-MakeAppx

    if ($ExePath) {
        $resolvedExe = (Resolve-Path $ExePath).Path
        Write-Host "[msix] Reusing prebuilt Store binary: $resolvedExe" -ForegroundColor Cyan
    } else {
        Write-Host "[msix] Building Microsoft Store compliant binary ($targetTriple)..." -ForegroundColor Cyan
        & cargo build --release --target $targetTriple --no-default-features --features store
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed for $targetTriple" }
        $builtFromCargo = $true
        $resolvedExe = Join-Path $repoRoot "target\$targetTriple\release\docknotes.exe"
    }

    if (Test-Path $stageDir) { Remove-Item -Recurse -Force $stageDir }
    New-Item -ItemType Directory -Force -Path $stageDir | Out-Null

    Copy-Item $resolvedExe (Join-Path $stageDir "docknotes.exe") -Force
    Write-StorePngs (Join-Path $stageDir "assets")

    $manifest = Get-Content (Join-Path $repoRoot "packaging\msix\AppxManifest.xml") -Raw
    $manifest = $manifest `
        -replace '(<Identity[\s\S]*?Name=")[^"]+(")', "`${1}$IdentityName`${2}" `
        -replace '(<Identity[\s\S]*?Publisher=")[^"]+(")', "`${1}$Publisher`${2}" `
        -replace '(<Identity[\s\S]*?Version=")[^"]+(")', "`${1}$Version`${2}" `
        -replace '(<Identity[\s\S]*?ProcessorArchitecture=")[^"]+(")', "`${1}$Arch`${2}" `
        -replace '(<PublisherDisplayName>)[^<]+(</PublisherDisplayName>)', "`${1}$PublisherDisplayName`${2}"
    Set-Content -Path (Join-Path $stageDir "AppxManifest.xml") -Value $manifest -Encoding utf8

    if (Test-Path $outMsix) { Remove-Item -Force $outMsix }
    Write-Host "[msix] Packing $outMsix..." -ForegroundColor Cyan
    & $makeAppx pack /d $stageDir /p $outMsix /o
    if ($LASTEXITCODE -ne 0) { throw "makeappx pack failed" }

    $sizeMb = [math]::Round((Get-Item $outMsix).Length / 1MB, 2)
    Write-Host "[msix] Created $outMsix ($sizeMb MB)" -ForegroundColor Green
}
finally {
    if (Test-Path $stageDir) { Remove-Item -Recurse -Force $stageDir -ErrorAction SilentlyContinue }
    if ($builtFromCargo) {
        cargo clean
        if (Test-Path (Join-Path $repoRoot "target")) {
            Remove-Item -Recurse -Force (Join-Path $repoRoot "target") -ErrorAction SilentlyContinue
        }
    }
}
