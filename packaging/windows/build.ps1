param([string]$BinDir = "target/release", [string]$OutDir = "dist/windows", [string]$PluginDir = "")
$ErrorActionPreference = "Stop"
$root = (Resolve-Path "$PSScriptRoot/../..").Path
$BinDir = (Resolve-Path $BinDir).Path
$OutDir = [IO.Path]::GetFullPath($OutDir)
New-Item -ItemType Directory -Force $OutDir | Out-Null
$stage = Join-Path ([IO.Path]::GetTempPath()) ("RynthV-msix-" + [guid]::NewGuid())
New-Item -ItemType Directory "$stage/Assets" -Force | Out-Null
function Check([string]$Name) { if ($LASTEXITCODE -ne 0) { throw "$Name failed ($LASTEXITCODE)" } }
try {
  foreach ($name in @("rynthv.exe","rynthv-synth.exe","rynthv-flat-inspect.exe")) {
    Copy-Item -LiteralPath (Join-Path $BinDir $name) -Destination $stage
  }
  foreach ($name in @("README.md","LICENSE","MOZC-DICTIONARY-LICENSE.txt")) { Copy-Item "$root/$name" $stage }
  [xml]$manifest = Get-Content -Raw "$PSScriptRoot/AppxManifest.xml"
  $cargo = Get-Content -Raw "$root/Cargo.toml"
  if ($cargo -notmatch '(?m)^version\s*=\s*"(\d+\.\d+\.\d+)"') { throw "No Cargo version" }
  $version = $Matches[1]
  $revision = if ($env:GITHUB_RUN_NUMBER) { [int]$env:GITHUB_RUN_NUMBER } else { 0 }
  if ($revision -gt 65535) { throw "MSIX revision out of range" }
  $manifest.Package.Identity.Version = "$version.$revision"
  if ($env:RYNTHV_MSIX_PUBLISHER) { $manifest.Package.Identity.Publisher = $env:RYNTHV_MSIX_PUBLISHER }
  $manifest.Save("$stage/AppxManifest.xml")
  Add-Type -AssemblyName System.Drawing
  $icon = [Drawing.Image]::FromFile("$root/assets/branding/app-icon.png")
  try {
    foreach ($entry in @(@("StoreLogo",50),@("Square150",150),@("Square44",44))) {
      $bmp = New-Object Drawing.Bitmap ([int]$entry[1]),([int]$entry[1])
      $g = [Drawing.Graphics]::FromImage($bmp)
      try { $g.InterpolationMode = [Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
        $g.DrawImage($icon,0,0,$bmp.Width,$bmp.Height)
        $bmp.Save("$stage/Assets/$($entry[0]).png",[Drawing.Imaging.ImageFormat]::Png)
      } finally { $g.Dispose(); $bmp.Dispose() }
    }
  } finally { $icon.Dispose() }
  $sdk = Get-ChildItem "${env:ProgramFiles(x86)}/Windows Kits/10/bin" -Directory |
    Where-Object { Test-Path "$($_.FullName)/x64/makeappx.exe" } | Sort-Object Name -Descending | Select-Object -First 1
  if (!$sdk) { throw "Windows SDK with MakeAppx not found" }
  $msix = "$OutDir/RynthV-Windows-x64.msix"
  & "$($sdk.FullName)/x64/makeappx.exe" pack /d $stage /p $msix /o
  Check MakeAppx
  if ($env:RYNTHV_SIGN_PFX_BASE64) {
    $pfx = Join-Path $stage "signing.pfx"
    [IO.File]::WriteAllBytes($pfx,[Convert]::FromBase64String($env:RYNTHV_SIGN_PFX_BASE64))
    & "$($sdk.FullName)/x64/signtool.exe" sign /fd SHA256 /f $pfx /p $env:RYNTHV_SIGN_PFX_PASSWORD $msix
    Check SignTool
    Remove-Item $pfx -Force
  } else {
    Write-Warning "Unsigned MSIX: Windows requires a trusted publisher signature before installation. No trust store is changed."
  }
  $csc = "$env:WINDIR/Microsoft.NET/Framework64/v4.0.30319/csc.exe"
  $args = @("/nologo","/target:winexe","/platform:x64","/reference:System.Windows.Forms.dll","/reference:System.Drawing.dll",
    "/reference:System.IO.Compression.dll","/reference:System.IO.Compression.FileSystem.dll",
    "/resource:$msix,RynthV.msix","/out:$OutDir/RynthV-Setup.exe")
  if ($PluginDir -and (Test-Path "$PluginDir/RynthV.vst3")) {
    $zip = "$stage/plugin.zip"
    Compress-Archive -Path "$PluginDir/RynthV.vst3" -DestinationPath $zip
    $args += "/resource:$zip,RynthV.vst3.zip"
  }
  & $csc @args "$PSScriptRoot/Setup.cs"
  Check SetupCompiler
  if ($env:RYNTHV_SIGN_PFX_BASE64) {
    $pfx = Join-Path $stage "signing.pfx"
    [IO.File]::WriteAllBytes($pfx,[Convert]::FromBase64String($env:RYNTHV_SIGN_PFX_BASE64))
    & "$($sdk.FullName)/x64/signtool.exe" sign /fd SHA256 /f $pfx /p $env:RYNTHV_SIGN_PFX_PASSWORD "$OutDir/RynthV-Setup.exe"
    Check SignTool
  }
} finally { Remove-Item $stage -Recurse -Force }
