param([string]$BinDir = "target/release", [string]$OutDir = "dist/windows", [string]$PluginDir = "")
$ErrorActionPreference = "Stop"
$scriptDir = Split-Path -Parent $PSCommandPath
$root = (Resolve-Path (Join-Path $scriptDir "../..")).Path
$setupSource = (Resolve-Path (Join-Path $scriptDir "Setup.cs")).Path
$BinDir = (Resolve-Path $BinDir).Path
$OutDir = [IO.Path]::GetFullPath($OutDir)
New-Item -ItemType Directory -Force $OutDir | Out-Null
$stage = Join-Path ([IO.Path]::GetTempPath()) ("RynthV-msix-" + [guid]::NewGuid())
New-Item -ItemType Directory "$stage/Assets" -Force | Out-Null
$devCert = $null
function Check([string]$Name) { if ($LASTEXITCODE -ne 0) { throw "$Name failed ($LASTEXITCODE)" } }
try {
  foreach ($name in @("rynthv.exe","rynthv-synth.exe","rynthv-flat-inspect.exe","rynthv-daw-render.exe")) {
    Copy-Item -LiteralPath (Join-Path $BinDir $name) -Destination $stage
  }
  foreach ($name in @("README.md","LICENSE","MOZC-DICTIONARY-LICENSE.txt")) { Copy-Item "$root/$name" $stage }
  [xml]$manifest = Get-Content -Raw (Join-Path $scriptDir "AppxManifest.xml")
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
      $bmp = [Drawing.Bitmap]::new([int]$entry[1],[int]$entry[1])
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
  # A tagged distribution must use a persistent publisher certificate.
  # PR/development builds get a short-lived, explicitly test-only signature.
  if ($env:RYNTHV_SIGN_PFX_BASE64) {
    $pfx = Join-Path $stage "signing.pfx"
    [IO.File]::WriteAllBytes($pfx,[Convert]::FromBase64String($env:RYNTHV_SIGN_PFX_BASE64))
    $sign = @("/f",$pfx,"/p",$env:RYNTHV_SIGN_PFX_PASSWORD)
  } else {
    if ($env:GITHUB_REF -like "refs/tags/v*") { throw "Production MSIX signing requires RYNTHV_SIGN_PFX_BASE64 and RYNTHV_SIGN_PFX_PASSWORD" }
    $devCert = New-SelfSignedCertificate -Subject $manifest.Package.Identity.Publisher -Type CodeSigningCert -CertStoreLocation "Cert:\CurrentUser\My" -NotAfter (Get-Date).AddDays(30)
    Export-Certificate -Cert $devCert -FilePath "$OutDir/RynthV-Development.cer" | Out-Null
    $sign = @("/sha1",$devCert.Thumbprint)
    Write-Warning "Development signature only. Trust is never installed automatically."
  }
  & "$($sdk.FullName)/x64/signtool.exe" sign /fd SHA256 @sign $msix
  Check SignTool
  $csc = "$env:WINDIR/Microsoft.NET/Framework64/v4.0.30319/csc.exe"
  $compilerArgs = @("/nologo","/target:winexe","/platform:x64","/reference:System.Windows.Forms.dll","/reference:System.Drawing.dll",
    "/reference:System.IO.Compression.dll","/reference:System.IO.Compression.FileSystem.dll",
    "/resource:$msix,RynthV.msix","/out:$OutDir/RynthV-Setup.exe")
  if ($PluginDir -and (Test-Path "$PluginDir/RynthV.vst3")) {
    $zip = "$stage/plugin.zip"
    Compress-Archive -Path "$PluginDir/RynthV.vst3" -DestinationPath $zip
    $compilerArgs += "/resource:$zip,RynthV.vst3.zip"
  }
  & $csc @compilerArgs $setupSource
  Check SetupCompiler
  # GUI subsystem applications require Start-Process -Wait to capture exit code.
  $verify = Start-Process -FilePath "$OutDir/RynthV-Setup.exe" -ArgumentList '--verify-payload' -PassThru -Wait
  if ($verify.ExitCode -ne 0) { throw "Setup payload self-test failed ($($verify.ExitCode))" }
  & "$($sdk.FullName)/x64/signtool.exe" sign /fd SHA256 @sign "$OutDir/RynthV-Setup.exe"
  Check SignTool
} finally {
  if ($devCert) { Remove-Item "Cert:\CurrentUser\My\$($devCert.Thumbprint)" -Force }
  Remove-Item $stage -Recurse -Force
}
