param(
    [string]$BinDir = 'target/release',
    [string]$OutDir = '.'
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
    @'
RynthV Windows x64 portable package

Extract the entire RynthV folder into a writable directory and run rynthv.exe.
Vocal-to-MIDI models are discovered automatically; newly downloaded models go
under models/ next to the executable. Models and Python are not bundled.
User settings still use the normal RynthV configuration directory.
For optional Python/GPU runtime and VST3 installation, use RynthV-Setup.exe.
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
    $files = @(Get-ChildItem -LiteralPath "$verify/RynthV" -Recurse -File)
    if ($files.Count -ne ($names.Count + 1)) { throw 'Unexpected portable ZIP contents' }
    Move-Item -LiteralPath $temporary -Destination $output -Force
    Get-Item -LiteralPath $output
} finally {
    Remove-Item -LiteralPath $stage -Recurse -Force
    if (Test-Path -LiteralPath $temporary) { Remove-Item -LiteralPath $temporary -Force }
}
