param(
    [string]$BinDir = 'target/release',
    [string]$OutDir = 'dist/windows',
    [string]$PluginDir = '',
    [string]$RuntimeSource = ''
)
$ErrorActionPreference = 'Stop'
$scriptDir = Split-Path -Parent $PSCommandPath
$root = (Resolve-Path (Join-Path $scriptDir '../..')).Path
$BinDir = (Resolve-Path $BinDir).Path
$OutDir = [IO.Path]::GetFullPath($OutDir)
New-Item -ItemType Directory -Force $OutDir | Out-Null
$stage = Join-Path ([IO.Path]::GetTempPath()) ('RynthV-nsis-'+[guid]::NewGuid())
New-Item -ItemType Directory -Force "$stage/app" | Out-Null
try {
    foreach ($name in @('rynthv.exe','rynthv-synth.exe','rynthv-flat-inspect.exe','rynthv-daw-render.exe')) {
        Copy-Item -LiteralPath (Join-Path $BinDir $name) -Destination "$stage/app"
    }
    foreach ($name in @('README.md','LICENSE','MOZC-DICTIONARY-LICENSE.txt')) {
        Copy-Item -LiteralPath (Join-Path $root $name) -Destination "$stage/app"
    }
    if (!$RuntimeSource) { $RuntimeSource = Join-Path $stage 'runtime-source'; & "$scriptDir/prepare-portable-python.ps1" -Destination $RuntimeSource }
    Copy-Item -LiteralPath $RuntimeSource -Destination "$stage/runtime" -Recurse
    Copy-Item -LiteralPath (Join-Path $scriptDir 'install-runtime.ps1') -Destination "$stage/app"
    $cargo = Get-Content -Raw "$root/Cargo.toml"
    if ($cargo -notmatch '(?m)^version\s*=\s*"(\d+\.\d+\.\d+)"') { throw 'Missing Cargo version' }
    $version = $Matches[1]

    Add-Type -AssemblyName System.Drawing
    $logo = [Drawing.Image]::FromFile("$root/assets/branding/app-icon.png")
    try {
        $iconBitmap = [Drawing.Bitmap]::new(64,64)
        $g = [Drawing.Graphics]::FromImage($iconBitmap)
        try {
            $g.InterpolationMode = [Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
            $g.DrawImage($logo,0,0,64,64)
            $icon = [Drawing.Icon]::FromHandle($iconBitmap.GetHicon())
            $stream = [IO.File]::Create("$stage/RynthV.ico")
            try { $icon.Save($stream) } finally { $stream.Dispose(); $icon.Dispose() }
        } finally { $g.Dispose(); $iconBitmap.Dispose() }

        # Native MUI2 bitmaps, rendered from the project's existing logo.
        $header = [Drawing.Bitmap]::new(150,57,[Drawing.Imaging.PixelFormat]::Format24bppRgb)
        $g = [Drawing.Graphics]::FromImage($header)
        $font = [Drawing.Font]::new('Segoe UI Semibold',15)
        $brush = [Drawing.SolidBrush]::new([Drawing.Color]::FromArgb(30,41,59))
        try {
            $g.Clear([Drawing.Color]::White)
            $g.InterpolationMode = [Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
            $g.DrawImage($logo,8,9,39,39)
            $g.DrawString('RynthV',$font,$brush,52,15)
            $header.Save("$stage/header.bmp",[Drawing.Imaging.ImageFormat]::Bmp)
        } finally { $g.Dispose(); $header.Dispose(); $font.Dispose(); $brush.Dispose() }
        $welcome = [Drawing.Bitmap]::new(164,314,[Drawing.Imaging.PixelFormat]::Format24bppRgb)
        $g = [Drawing.Graphics]::FromImage($welcome)
        $gradient = [Drawing.Drawing2D.LinearGradientBrush]::new(
            [Drawing.Rectangle]::new(0,0,164,314),
            [Drawing.Color]::FromArgb(19,26,43),
            [Drawing.Color]::FromArgb(42,70,104),90.0)
        $titleFont = [Drawing.Font]::new('Segoe UI Semibold',21)
        $subFont = [Drawing.Font]::new('Segoe UI',9)
        try {
            $g.FillRectangle($gradient,0,0,164,314)
            $g.InterpolationMode = [Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
            $g.DrawImage($logo,42,73,80,80)
            $g.DrawString('RynthV',$titleFont,[Drawing.Brushes]::White,28,166)
            $g.DrawString('Singing voice synthesis',$subFont,[Drawing.Brushes]::White,13,205)
            $welcome.Save("$stage/welcome.bmp",[Drawing.Imaging.ImageFormat]::Bmp)
        } finally { $g.Dispose(); $welcome.Dispose(); $gradient.Dispose(); $titleFont.Dispose(); $subFont.Dispose() }
    } finally { $logo.Dispose() }

    $makensis = Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'NSIS/makensis.exe'
    if (!(Test-Path -LiteralPath $makensis)) {
        $command = Get-Command makensis.exe -ErrorAction SilentlyContinue
        if (!$command) { throw 'NSIS 3.x is required (install from nsis.sourceforge.io)' }
        $makensis = $command.Source
    }
    $output = Join-Path $OutDir 'RynthV-Setup.exe'
    $compilerArgs = @('/V3','/INPUTCHARSET','UTF8',"/DSTAGE=$stage","/DOUTPUT=$output","/DVERSION=$version")
    if ($PluginDir) {
        $bundle = Join-Path (Resolve-Path $PluginDir).Path 'RynthV.vst3'
        if (!(Test-Path "$bundle/Contents/x86_64-win/RynthV.vst3")) { throw 'VST3 bundle incomplete' }
        New-Item -ItemType Directory -Force "$stage/plugin" | Out-Null
        Copy-Item -LiteralPath $bundle -Destination "$stage/plugin" -Recurse
        $compilerArgs += '/DWITH_VST3'
    }
    & $makensis @compilerArgs (Join-Path $scriptDir 'rynthv.nsi')
    if ($LASTEXITCODE -ne 0) { throw "makensis failed ($LASTEXITCODE)" }
    if (!(Test-Path $output)) { throw 'NSIS did not produce setup executable' }
    # Unlike MSIX, NSIS does not require a locally trusted development cert.
    # Sign when a maintainer has supplied a production signing credential.
    if ($env:RYNTHV_SIGN_PFX_BASE64) {
        $sdk = Get-ChildItem "${env:ProgramFiles(x86)}/Windows Kits/10/bin" -Directory |
            Where-Object { Test-Path "$($_.FullName)/x64/signtool.exe" } |
            Sort-Object Name -Descending | Select-Object -First 1
        if (!$sdk) { throw 'Windows SDK SignTool missing' }
        $pfx = Join-Path $stage 'sign.pfx'
        [IO.File]::WriteAllBytes($pfx,[Convert]::FromBase64String($env:RYNTHV_SIGN_PFX_BASE64))
        & "$($sdk.FullName)/x64/signtool.exe" sign /fd SHA256 /f $pfx /p $env:RYNTHV_SIGN_PFX_PASSWORD $output
        if ($LASTEXITCODE -ne 0) { throw 'Setup signing failed' }
    } else { Write-Warning 'Unsigned NSIS installer. Windows SmartScreen may show a warning.' }
    Get-Item -LiteralPath $output
} finally { Remove-Item -LiteralPath $stage -Recurse -Force }
