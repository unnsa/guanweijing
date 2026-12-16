$ErrorActionPreference = 'Stop'

$saleDir = $PSScriptRoot
$crate = Split-Path -Parent $saleDir
$saleDist = Join-Path $saleDir 'dist\观微镜'
$targetDir = Join-Path $saleDir 'target'
$assetsDir = Join-Path $saleDir 'assets'
$toolsDir = Join-Path $saleDir 'tools'

foreach ($required in @($assetsDir, $toolsDir, (Join-Path $saleDir 'app_icon.ico'))) {
    if (-not (Test-Path -LiteralPath $required)) {
        throw "打包素材缺失：$required"
    }
}

if (Test-Path -LiteralPath $saleDist) {
    Remove-Item -LiteralPath $saleDist -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $saleDist | Out-Null

Push-Location $crate
try {
    cargo build --release --features sale --target-dir $targetDir
    if ($LASTEXITCODE -ne 0) { throw "cargo build 失败" }
} finally {
    Pop-Location
}

$exe = Join-Path $targetDir 'release\xj_render_poc.exe'
if (-not (Test-Path -LiteralPath $exe)) { throw "找不到构建产物：$exe" }

Copy-Item -LiteralPath $exe -Destination (Join-Path $saleDist '观微镜.exe') -Force
Copy-Item -LiteralPath (Join-Path $saleDir 'app_icon.ico') -Destination $saleDist -Force
Copy-Item -LiteralPath $assetsDir -Destination (Join-Path $saleDist 'assets') -Recurse -Force
Copy-Item -LiteralPath $toolsDir -Destination (Join-Path $saleDist 'tools') -Recurse -Force

$iscc = $null
foreach ($p in @(
    (Join-Path ${env:ProgramFiles} 'Inno Setup 7\ISCC.exe'),
    (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 7\ISCC.exe'),
    (Join-Path ${env:ProgramFiles} 'Inno Setup 6\ISCC.exe'),
    (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe')
)) {
    if ($p -and (Test-Path -LiteralPath $p)) { $iscc = $p; break }
}
if (-not $iscc) {
    $cmd = Get-Command ISCC.exe -ErrorAction SilentlyContinue
    if (-not $cmd) { throw "找不到 ISCC.exe，请确认已安装 Inno Setup 6/7 并加入 PATH" }
    $iscc = $cmd.Source
}
& $iscc (Join-Path $saleDir 'installer_sale.iss')
if ($LASTEXITCODE -ne 0) { throw "ISCC 编译失败" }

Write-Host "观微镜构建完成：$(Join-Path $saleDir 'dist\观微镜_安装版_v1.0.0.exe')"