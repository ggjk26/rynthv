param(
    [Parameter(Mandatory)][ValidateSet('python','cuda','directml')][string]$Component,
    [string]$InstallDir = $PSScriptRoot
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$root = Join-Path ([IO.Path]::GetFullPath($InstallDir)) 'runtime'
# Never modify the system Python or the previous per-user RynthVRuntime.
Get-ChildItem Env: | Where-Object { $_.Name -match '^(PYTHON|PIP_|PYMANAGER_)' } | ForEach-Object {
    Remove-Item "Env:$($_.Name)" -ErrorAction SilentlyContinue
}
$env:PIP_CONFIG_FILE = 'NUL'
$env:PYTHONNOUSERSITE = '1'
function Invoke-Checked([string]$Exe,[string[]]$Arguments) {
    & $Exe @Arguments | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "$Exe failed with exit code $LASTEXITCODE" }
}
function Test-Python([string]$Exe,[string]$Version) {
    if (!(Test-Path -LiteralPath $Exe -PathType Leaf)) { throw "Missing bundled Python: $Exe. Re-extract the RynthV package." }
    $tuple = $Version.Replace('.',',')
    Invoke-Checked $Exe @('-I','-c',"import sys,struct,ssl,pip; assert sys.version_info[:2] == ($tuple) and struct.calcsize('P') == 8")
}
try {
    $base = Join-Path $root 'python312'
    Test-Python (Join-Path $base 'python.exe') '3.12'
    if ($Component -eq 'python') {
        Test-Python (Join-Path $root 'python314/python.exe') '3.14'
        exit 0
    }
    if ($Component -eq 'cuda') {
        $folder = 'cuda312'
        $package = 'torch==2.10.0+cu128'
        $index = 'https://download.pytorch.org/whl/cu128'
        $numpy = 'numpy'
    } else {
        $folder = 'directml312'
        $package = 'torch-directml==0.2.5.dev240914'
        $index = 'https://pypi.org/simple'
        $numpy = 'numpy==1.26.4'
    }
    # Independent full interpreter copies, not absolute-path virtualenvs.
    $target = Join-Path $root $folder
    $exe = Join-Path $target 'python.exe'
    if (!(Test-Path -LiteralPath $target)) {
        $stage = Join-Path $root ('.stage-'+[guid]::NewGuid())
        try {
            Copy-Item -LiteralPath $base -Destination $stage -Recurse
            Test-Python (Join-Path $stage 'python.exe') '3.12'
            Move-Item -LiteralPath $stage -Destination $target
        } finally {
            if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
        }
    }
    Test-Python $exe '3.12'
    Write-Host "Downloading $Component packages from official index $index"
    Invoke-Checked $exe @('-I','-m','pip','--isolated','install','--disable-pip-version-check','--no-input','--only-binary=:all:','--index-url',$index,$package)
    Invoke-Checked $exe @('-I','-m','pip','--isolated','install','--disable-pip-version-check','--no-input','--only-binary=:all:','--index-url','https://pypi.org/simple',$numpy)
    Invoke-Checked $exe @('-I','-m','pip','--isolated','check')
    if ($Component -eq 'cuda') {
        $check = "import torch,numpy; assert torch.version.cuda is not None; print(torch.__version__, 'CUDA available:', torch.cuda.is_available()); d=torch.device('cuda') if torch.cuda.is_available() else None; print((torch.ones((2,2),device=d) @ torch.ones((2,2),device=d)).cpu().numpy()) if d else print('WARNING: CUDA unavailable; CPU fallback remains enabled')"
    } else {
        $check = "import torch,numpy,torch_directml; d=torch_directml.device(); print(torch.__version__, (torch.ones((2,2),device=d) @ torch.ones((2,2),device=d)).cpu().numpy())"
    }
    Invoke-Checked $exe @('-I','-c',$check)
    exit 0
} catch {
    Write-Host "ERROR: $($_.Exception.Message)"
    exit 1
}
