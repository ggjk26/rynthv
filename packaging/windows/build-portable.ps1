param(
    [string]$BinDir = 'target/release',
    [string]$OutDir = '.',
    [string]$RuntimeSource = ''
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$BinDir = (Resolve-Path $BinDir).Path
$OutDir = [IO.Path]::GetFullPath($OutDir)
New-Item -ItemType Directory -Force $OutDir | Out-Null
$stage = Join-Path ([IO.Path]::GetTempPath()) ('RynthV-portable-'+[guid]::NewGuid())
$output = Join-Path $OutDir 'RynthV-Windows-x64-Portable.zip'
$temporary = Join-Path $OutDir ('RynthV-portable-'+[guid]::NewGuid()+'.zip')
$names = @('rynthv.exe','rynthv-synth.exe','rynthv-flat-inspect.exe','rynthv-daw-render.exe','README.md','LICENSE','MOZC-DICTIONARY-LICENSE.txt')
New-Item -ItemType Directory -Force "$stage/RynthV" | Out-Null
try {
    foreach ($name in $names) {
        $source = if ($name.EndsWith('.exe')) { Join-Path $BinDir $name } else { Join-Path $root $name }
        Copy-Item -LiteralPath $source -Destination "$stage/RynthV"
    }
    if (!$RuntimeSource) { $RuntimeSource = Join-Path $stage 'runtime-source'; & "$PSScriptRoot/prepare-portable-python.ps1" -Destination $RuntimeSource }
    Copy-Item -LiteralPath $RuntimeSource -Destination "$stage/RynthV/runtime" -Recurse
    Copy-Item -LiteralPath "$PSScriptRoot/install-runtime.ps1" -Destination "$stage/RynthV"
    @'
RynthV Windows x64 portable package

Extract the entire RynthV folder into a writable directory and run rynthv.exe.
Vocal-to-MIDI models are discovered automatically; newly downloaded models go
under models/ next to the executable. Models are not bundled.
Python 3.12 and 3.14 x64 are bundled under runtime/ and automatically discovered.
Optional CUDA/DirectML: run powershell -File install-runtime.ps1 -Component cuda
or -Component directml from this directory. No system Python is changed.
User settings still use the normal RynthV configuration directory.
For VST3 installation, use RynthV-Setup.exe.
'@ | Set-Content -Encoding UTF8 "$stage/RynthV/PORTABLE.txt"
    Compress-Archive -LiteralPath "$stage/RynthV" -DestinationPath $temporary -CompressionLevel Optimal
    # Test the actual archive's content and binary hashes, not only staging.
    $verify = Join-Path $stage 'verify'
    Expand-Archive -LiteralPath $temporary -DestinationPath $verify
    foreach ($name in $names + @('PORTABLE.txt')) {
        $expected = Get-FileHash -Algorithm SHA256 -LiteralPath "$stage/RynthV/$name"
        $actual = Get-FileHash -Algorithm SHA256 -LiteralPath "$verify/RynthV/$name"
        if ($expected.Hash -ne $actual.Hash) { throw "Portable ZIP content mismatch: $name" }
    }
    foreach ($version in @('312','314')) {
        $exe = "$verify/RynthV/runtime/python$version/python.exe"
        & $exe -I -c "import sys,ssl,pip; assert sys.version_info.major == 3 and sys.version_info.minor == $($version.Substring(1)); print(sys.executable)"
        if ($LASTEXITCODE -ne 0) { throw "Portable Python $version failed after archive extraction" }
        & $exe -I -m pip --version
        if ($LASTEXITCODE -ne 0) { throw "Portable pip $version failed" }
    }
    Move-Item -LiteralPath $temporary -Destination $output -Force
    Get-Item -LiteralPath $output
} finally {
    Remove-Item -LiteralPath $stage -Recurse -Force
    if (Test-Path -LiteralPath $temporary) { Remove-Item -LiteralPath $temporary -Force }
}
