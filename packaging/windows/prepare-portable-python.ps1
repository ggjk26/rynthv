param([Parameter(Mandatory)][string]$Destination)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$Destination = [IO.Path]::GetFullPath($Destination)
if (Test-Path -LiteralPath $Destination) { throw "Runtime staging directory already exists: $Destination" }
$parent = Split-Path -Parent $Destination
New-Item -ItemType Directory -Force $parent | Out-Null
$stage = Join-Path $parent ('.python-stage-'+[guid]::NewGuid())
New-Item -ItemType Directory -Path $stage | Out-Null
# Immutable versioned upstream release; validate each archive against its
# GitHub release asset SHA256 before extraction or execution.
$tag = '20261201'
$api = 'https://api.github.com/repos/astral-sh/python-build-standalone'
$headers = @{ 'User-Agent' = 'RynthV-portable-build'; 'Accept' = 'application/vnd.github+json' }
try {
    $release = Invoke-RestMethod -Uri "$api/releases/tags/$tag" -Headers $headers
    if ($release.tag_name -ne $tag -or $release.draft -or $release.prerelease) { throw 'Unexpected portable Python release' }
    $assets = @($release.assets)
    $versions = @('3.12','3.14')
    $suffix = '-x86_64-pc-windows-msvc-install_only_stripped.tar.gz'
    function Find-Asset([string]$Version) {
        $prefix = "cpython-$Version."
        @($script:assets | Where-Object { $_.name.StartsWith($prefix) -and $_.name.EndsWith($suffix) -and $_.name.Contains("+$tag-") })
    }
    # The release response may truncate asset listings.
    if (@(Find-Asset '3.12').Count -ne 1 -or @(Find-Asset '3.14').Count -ne 1) {
        $assets = @()
        for ($page = 1; $page -le 30; $page++) {
            $batch = @((Invoke-RestMethod -Uri "$api/releases/$($release.id)/assets?per_page=100&page=$page" -Headers $headers) | ForEach-Object { $_ })
            $assets += $batch
            if ($batch.Count -lt 100) { break }
            if (@(Find-Asset '3.12').Count -eq 1 -and @(Find-Asset '3.14').Count -eq 1) { break }
        }
    }
    foreach ($version in $versions) {
        $matchesForVersion = @(Find-Asset $version)
        if ($matchesForVersion.Count -ne 1) { throw "Expected exactly one Windows x64 CPython $version archive" }
        $asset = $matchesForVersion[0]
        $expectedUrl = "https://github.com/astral-sh/python-build-standalone/releases/download/$tag/$($asset.name)"
        if ($asset.browser_download_url -ne $expectedUrl -and $asset.browser_download_url -ne $expectedUrl.Replace('+','%2B')) { throw 'Unexpected asset URL' }
        if ($asset.digest -notmatch '^sha256:([a-fA-F0-9]{64})$') { throw "No published SHA256 for $($asset.name)" }
        $expected = $Matches[1]
        $archive = Join-Path $stage $asset.name
        Write-Host "Downloading $($asset.name)"
        Invoke-WebRequest -UseBasicParsing -Uri $asset.browser_download_url -OutFile $archive
        if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $expected) { throw 'Python archive SHA256 mismatch' }
        $extract = Join-Path $stage ('extract-'+$version)
        New-Item -ItemType Directory -Path $extract | Out-Null
        & tar.exe -xzf $archive -C $extract
        if ($LASTEXITCODE -ne 0) { throw 'Portable Python extraction failed' }
        $folder = 'python'+$version.Replace('.','')
        $target = Join-Path $stage $folder
        Move-Item -LiteralPath (Join-Path $extract 'python') -Destination $target
        $exe = Join-Path $target 'python.exe'
        $tuple = $version.Replace('.',',')
        & $exe -I -c "import sys,struct,ssl,pip,sysconfig; assert sys.version_info[:2] == ($tuple) and struct.calcsize('P') == 8; print(sys.executable, sys.version)"
        if ($LASTEXITCODE -ne 0) { throw "Portable Python $version validation failed" }
        & $exe -I -m pip --version
        if ($LASTEXITCODE -ne 0) { throw "Portable pip $version validation failed" }
        if ($version -eq '3.14') {
            # Ship the download-only dependencies, not Torch or model weights.
            & $exe -I -m pip --isolated install --disable-pip-version-check --no-input --only-binary=:all: --index-url https://pypi.org/simple 'huggingface_hub>=0.34,<2'
            if ($LASTEXITCODE -ne 0) { throw 'Bundled model downloader installation failed' }
            & $exe -I -c "from huggingface_hub import snapshot_download,hf_hub_download; print('Model downloader ready')"
            if ($LASTEXITCODE -ne 0) { throw 'Bundled model downloader validation failed' }
        }
        Remove-Item -LiteralPath $archive -Force
        Remove-Item -LiteralPath $extract -Recurse -Force
    }
    Move-Item -LiteralPath $stage -Destination $Destination
    Write-Host "Prepared portable runtimes in $Destination"
} finally {
    if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
}
