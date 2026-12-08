param([Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = 'Stop'
$Setup = (Resolve-Path $Setup).Path
$key = 'HKCU:\Software\RynthV\Install'
$unkey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\RynthV'
$plugin = Join-Path $env:LOCALAPPDATA 'Programs\Common\VST3\RynthV.vst3'
if ((Test-Path $key) -or (Test-Path $unkey) -or (Test-Path $plugin)) {
    throw 'Smoke test requires a clean disposable runner account; never run against an existing installation'
}
$dir = Join-Path ([IO.Path]::GetTempPath()) ('RynthV install test '+[guid]::NewGuid())
function Install {
    # NSIS expects /D= as the final unquoted argument, including spaces.
    $process = Start-Process -FilePath $Setup -ArgumentList "/S /VST3 /D=$dir" -Wait -PassThru
    if ($process.ExitCode -ne 0) { throw "NSIS install failed: $($process.ExitCode)" }
    foreach ($name in @('rynthv.exe','rynthv-synth.exe','rynthv-flat-inspect.exe','rynthv-daw-render.exe','Uninstall.exe')) {
        if (!(Test-Path -LiteralPath (Join-Path $dir $name))) { throw "Missing $name" }
    }
    foreach ($version in @('312','314')) {
        $python = Join-Path $dir "runtime/python$version/python.exe"
        & $python -I -c "import sys,ssl,pip; assert sys.version_info[:2] == (3,$($version.Substring(1)))"
        if ($LASTEXITCODE -ne 0) { throw "Bundled Python $version failed" }
    }
    if ((Get-ItemProperty -LiteralPath $key).InstallDir -ne $dir) { throw 'Incorrect DAW renderer registration' }
    if (!(Test-Path -LiteralPath $unkey)) { throw 'Missing Add/Remove Programs entry' }
    if (!(Test-Path "$plugin/Contents/x86_64-win/RynthV.vst3")) { throw 'VST3 not installed' }
}
function Uninstall {
    $exe = Join-Path $dir 'Uninstall.exe'
    if (!(Test-Path -LiteralPath $exe)) { return }
    $process = Start-Process -FilePath $exe -ArgumentList '/S' -Wait -PassThru
    if ($process.ExitCode -ne 0) { throw "NSIS uninstall failed: $($process.ExitCode)" }
    for ($i=0; $i -lt 30 -and (Test-Path $key); $i++) { Start-Sleep -Milliseconds 200 }
    foreach ($path in @($key,$unkey,$plugin,(Join-Path $dir 'rynthv.exe'))) {
        if (Test-Path -LiteralPath $path) { throw "Uninstaller left $path" }
    }
}
try {
    Install
    # Upgrading must keep unrelated files in a custom install directory.
    $sentinel = Join-Path $dir 'user-project-sentinel.rvp'
    Set-Content -LiteralPath $sentinel 'preserve me'
    Install
    if (!(Test-Path -LiteralPath $sentinel)) { throw 'Upgrade deleted user project' }
    Uninstall
    if (!(Test-Path -LiteralPath $sentinel)) { throw 'Uninstall deleted user project' }
    Write-Host 'NSIS install, same-path upgrade, VST3 registration and uninstall passed.'
} finally {
    # This is a uniquely created disposable directory on the CI runner.
    if (Test-Path -LiteralPath (Join-Path $dir 'Uninstall.exe')) { Uninstall }
    if (Test-Path -LiteralPath $dir) { Remove-Item -LiteralPath $dir -Recurse -Force }
}
