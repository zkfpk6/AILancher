param(
    [string]$Commit = '',
    [switch]$NoRestart
)

$ErrorActionPreference = 'Continue'
$ProgressPreference = 'SilentlyContinue'

# 由 AILancher 一键部署释放；脚本位于 <安装目录>\app\update-pansou.ps1。
$app = $PSScriptRoot
$root = Split-Path -Parent $app
$src = $root
$exe = Join-Path $app 'pansou.exe'
$verFile = Join-Path $app '.pansou-version'
$logDir = Join-Path $root 'data\logs'
New-Item -ItemType Directory -Force -Path $app, $logDir | Out-Null

if ($Commit -and $Commit -notmatch '^[0-9a-fA-F]{7,40}$') {
    Write-Error "无效的提交号: $Commit"
    exit 1
}

$git = (Get-Command git.exe -ErrorAction SilentlyContinue).Source
if (-not $git -and (Test-Path 'C:\Program Files\Git\cmd\git.exe')) { $git = 'C:\Program Files\Git\cmd\git.exe' }
if (-not $git) { Write-Error '未找到 Git'; exit 1 }

if ($Commit) {
    & $git -C $src fetch --depth 1 origin $Commit 2>&1 | Out-Null
    if ($LASTEXITCODE -ne 0) { Write-Error "git fetch 失败: $Commit"; exit 1 }
    & $git -C $src checkout --force --detach FETCH_HEAD 2>&1 | Out-Null
    if ($LASTEXITCODE -ne 0) { Write-Error "git checkout 失败: $Commit"; exit 1 }
} else {
    & $git -C $src pull --ff-only 2>&1 | Out-Null
    if ($LASTEXITCODE -ne 0) {
        # 首次克隆可能是浅克隆，直接抓取 main 最新提交。
        & $git -C $src fetch --depth 1 origin main 2>&1 | Out-Null
        & $git -C $src checkout --force --detach FETCH_HEAD 2>&1 | Out-Null
        if ($LASTEXITCODE -ne 0) { Write-Error 'git 更新失败'; exit 1 }
    }
}
$sha = (& $git -C $src rev-parse HEAD 2>$null | Select-Object -First 1).Trim()

$go = $null
$cmdGo = Get-Command go.exe -ErrorAction SilentlyContinue
if ($cmdGo) { $go = $cmdGo.Source }
foreach ($cand in @(
    (Join-Path $env:ProgramFiles 'Go\bin\go.exe'),
    (Join-Path $env:USERPROFILE 'go\bin\go.exe'),
    'C:\Go\bin\go.exe',
    'D:\Go\bin\go.exe',
    (Join-Path $root 'build\go125\go\bin\go.exe'),
    'E:\pansou\build\go125\go\bin\go.exe'
)) {
    if (-not $go -and $cand -and (Test-Path $cand)) { $go = $cand }
}
if (-not $go) {
    $goDir = Join-Path $root 'build\go125'
    $zip = Join-Path $root 'build\go125.zip'
    try {
        New-Item -ItemType Directory -Force -Path (Join-Path $root 'build') | Out-Null
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
        Invoke-WebRequest -Uri 'https://go.dev/dl/go1.25.14.windows-amd64.zip' -OutFile $zip -UseBasicParsing
        Expand-Archive -LiteralPath $zip -DestinationPath $goDir -Force
        Remove-Item -LiteralPath $zip -Force -ErrorAction SilentlyContinue
    } catch {}
    $cand = Join-Path $goDir 'go\bin\go.exe'
    if (Test-Path $cand) { $go = $cand }
}
if (-not $go) { Write-Error '未找到 Go 工具链，且自动下载失败，请检查网络后重试'; exit 1 }

$gopath = Join-Path $root 'build\gopath'
New-Item -ItemType Directory -Force -Path $gopath | Out-Null
$env:GOPATH = $gopath
$env:GOMODCACHE = Join-Path $gopath 'pkg\mod'
$env:GOTOOLCHAIN = 'go1.25.14'
$env:CGO_ENABLED = '0'
$env:GOPROXY = 'https://goproxy.cn,https://proxy.golang.org,direct'
# 本机 Clash 可用时让 Go 走代理，避免直连下载模块超时；没有代理则保持直连。
try {
    $tcp = New-Object System.Net.Sockets.TcpClient
    $iar = $tcp.BeginConnect('127.0.0.1', 7890, $null, $null)
    if ($iar.AsyncWaitHandle.WaitOne(200) -and $tcp.Connected) {
        $env:HTTP_PROXY = 'http://127.0.0.1:7890'
        $env:HTTPS_PROXY = 'http://127.0.0.1:7890'
    }
    $tcp.Close()
} catch {}

$tmpExe = Join-Path $app 'pansou.new.exe'
Push-Location $src
try {
    & $go build -trimpath -ldflags '-s -w' -o $tmpExe . 2>&1 | ForEach-Object { Write-Host $_ }
    $code = $LASTEXITCODE
} finally {
    Pop-Location
}
if ($code -ne 0 -or -not (Test-Path $tmpExe)) {
    Remove-Item -LiteralPath $tmpExe -Force -ErrorAction SilentlyContinue
    Write-Error "Go 编译失败（退出码 $code）"
    exit 1
}
Start-Sleep -Milliseconds 300
Move-Item -LiteralPath $tmpExe -Destination $exe -Force

$json = @{
    sha = $sha
    built_at = (Get-Date -Format 'yyyy-MM-dd HH:mm:ss')
} | ConvertTo-Json
[System.IO.File]::WriteAllText($verFile, $json, (New-Object System.Text.UTF8Encoding($false)))
exit 0
