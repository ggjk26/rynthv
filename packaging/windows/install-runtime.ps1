param([Parameter(Mandatory)][ValidateSet('python','cuda','directml')][string]$Component)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$root = Join-Path $env:LOCALAPPDATA 'RynthVRuntime'
# Keep optional dependencies separate from RynthV and other Python installs.
# Strip environment overrides rather than modifying the user's configuration.
Get-ChildItem Env: | Where-Object { $_.Name -match '^(PYTHON|PIP_|PYMANAGER_)' } | ForEach-Object {
    Remove-Item "Env:$($_.Name)" -ErrorAction SilentlyContinue
}
$env:PIP_CONFIG_FILE = 'NUL'
function Invoke-Checked([string]$Exe,[string[]]$Arguments) {
    & $Exe @Arguments | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "$Exe failed with exit code $LASTEXITCODE" }
}
function Find-Manager {
    $base = Join-Path $env:LOCALAPPDATA 'Microsoft\WindowsApps'
    foreach ($family in @('PythonSoftwareFoundation.PythonManager_3847v3x7pw1km','PythonSoftwareFoundation.PythonManager_qbz5n2kfra8p0')) {
        $exe = Join-Path $base "$family\pymanager.exe"
        if (Test-Path -LiteralPath $exe) { return $exe }
    }
}
function Get-Manager {
    $exe = Find-Manager
    if ($exe) { return $exe }
    $temp = Join-Path ([IO.Path]::GetTempPath()) ("RynthV-Python-"+[guid]::NewGuid()+'.msix')
    try {
        Write-Host 'Downloading official Python Install Manager...'
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
        Invoke-WebRequest -UseBasicParsing -Uri 'https://www.python.org/ftp/python/pymanager/python-manager-26.2.msix' -OutFile $temp
        $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $temp).Hash
        if ($hash -ne '66F0370D3F47068916DBD35B2AFDC7CF72CBA57500E070844A6CA2AA43EC5D70') { throw 'Python manager SHA256 mismatch' }
        Add-AppxPackage -Path $temp
        $exe = Find-Manager
        if (!$exe) { throw 'Python manager alias unavailable. Enable it in Windows App execution aliases.' }
        return $exe
    } finally { Remove-Item -LiteralPath $temp -Force -ErrorAction SilentlyContinue }
}
function Install-Runtime([string]$Version,[string]$Folder) {
    $target = Join-Path $root $Folder
    $exe = Join-Path $target 'python.exe'
    if (!(Test-Path -LiteralPath $exe)) {
        $manager = Get-Manager
        Write-Host "Installing official CPython $Version x64 into $target"
        Invoke-Checked $manager @('install',"--target=$target","$Version-64")
    }
    $tuple = $Version.Replace('.',',')
    Invoke-Checked $exe @('-E','-c',"import sys,struct; assert sys.version_info[:2] == ($tuple) and struct.calcsize('P') == 8")
    return $exe
}
try {
    New-Item -ItemType Directory -Force -Path $root | Out-Null
    if ($Component -eq 'python') {
        # Keep the general-purpose 3.14 runtime, but also provision the
        # compatible interpreter for Qwen/ForcedAligner and Demucs.
        $null = Install-Runtime '3.14' 'python314'
        $null = Install-Runtime '3.12' 'python312'
        exit 0
    }
    if ($Component -eq 'directml') {
        $python = Install-Runtime '3.12' 'python312'
        $package = 'torch-directml==0.2.5.dev240914'
        $index = 'https://pypi.org/simple'
        $numpy = 'numpy==1.26.4'
    } else {
        $python = Install-Runtime '3.12' 'python312'
        $package = 'torch==2.10.0+cu128'
        $index = 'https://download.pytorch.org/whl/cu128'
        $numpy = 'numpy'
    }
    # Do not mutate or delete a previous Python 3.14 CUDA virtualenv.
    $venvFolder = if ($Component -eq 'cuda') { 'cuda312' } else { $Component }
    $venv = Join-Path $root $venvFolder
    $exe = Join-Path $venv 'Scripts\python.exe'
    if (!(Test-Path -LiteralPath $exe)) {
        Invoke-Checked $python @('-E','-m','venv',$venv)
    }
    Invoke-Checked $exe @('-E','-c',"import sys; assert sys.version_info[:2] == (3,12), sys.version")
    Write-Host "Downloading $Component packages from official index $index"
    Invoke-Checked $exe @('-E','-m','pip','--isolated','install','--disable-pip-version-check','--no-input','--only-binary=:all:','--index-url',$index,$package)
    Invoke-Checked $exe @('-E','-m','pip','--isolated','install','--disable-pip-version-check','--no-input','--only-binary=:all:','--index-url','https://pypi.org/simple',$numpy)
    Invoke-Checked $exe @('-E','-m','pip','--isolated','check')
    if ($Component -eq 'cuda') {
        $check = "import torch,numpy; assert torch.version.cuda is not None; print(torch.__version__, 'CUDA available:', torch.cuda.is_available()); d=torch.device('cuda') if torch.cuda.is_available() else None; print((torch.ones((2,2),device=d) @ torch.ones((2,2),device=d)).cpu().numpy()) if d else print('WARNING: CUDA unavailable; CPU fallback remains enabled')"
    } else {
        $check = "import torch,numpy,torch_directml; d=torch_directml.device(); print(torch.__version__, (torch.ones((2,2),device=d) @ torch.ones((2,2),device=d)).cpu().numpy())"
    }
    Invoke-Checked $exe @('-E','-c',$check)
    exit 0
} catch {
    Write-Host "ERROR: $($_.Exception.Message)"
    exit 1
}
