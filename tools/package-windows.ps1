param(
    [Parameter(Mandatory)][string]$PhpDirectory,
    [Parameter(Mandatory)][string]$OutputZip,
    [switch]$VerifyArchives,
    [switch]$VerifyReleaseDownload
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
$engine = Join-Path $repo 'target\release\web-server-windows.exe'
$php = Join-Path $PhpDirectory 'php.exe'
# Rust motoru PHP sayfalarını php-cgi.exe işçileriyle çalıştırır.
$phpCgi = Join-Path $PhpDirectory 'php-cgi.exe'
$license = Join-Path $PhpDirectory 'license.txt'
foreach ($file in @($engine, $php, $phpCgi, $license)) {
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) {
        throw "Missing required package input: $file"
    }
}

$stage = Join-Path ([System.IO.Path]::GetTempPath()) ([Guid]::NewGuid().ToString())
try {
    New-Item -ItemType Directory -Path $stage | Out-Null
    Copy-Item -LiteralPath $engine -Destination (Join-Path $stage 'web-server-advanced-windows.exe')
    $compiler = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
    $reference = Join-Path ${env:ProgramFiles(x86)} 'Reference Assemblies\Microsoft\Framework\.NETFramework\v4.8\System.Net.Http.dll'
    $desktop = Join-Path $stage 'Rust Web Server Advanced.exe'
    $source = Join-Path $repo 'windows\desktop\Program.cs'
    $sourceDirectory = Split-Path $source -Parent
    $sources = @(Get-ChildItem -LiteralPath $sourceDirectory -Filter '*.cs' -File | ForEach-Object FullName)
    $framework = Split-Path $reference -Parent
    $appVersion = (Get-Content -LiteralPath (Join-Path $repo 'rust-release-version.txt') -Raw).Trim()
    if ($appVersion -notmatch '^\d+\.\d+\.\d+$') { throw "Invalid application version: $appVersion" }
    $iconPath = Join-Path $repo 'windows\desktop\rust-advanced.ico'
    $versionSource = Join-Path $stage 'version.cs'
    Set-Content -LiteralPath $versionSource -Encoding utf8 -Value ('[assembly: System.Reflection.AssemblyVersion("' + $appVersion + '.0")]')
    $references = @('/reference:System.Windows.Forms.dll', '/reference:System.Drawing.dll', '/reference:System.Security.dll', "/reference:$reference",
        "/reference:$framework\System.IO.Compression.dll", "/reference:$framework\System.IO.Compression.FileSystem.dll")
    & $compiler /nologo /target:winexe /codepage:65001 @references "/win32icon:$iconPath" "/out:$desktop" @sources $versionSource
    if ($LASTEXITCODE -ne 0) { throw "Windows desktop build failed: $LASTEXITCODE" }
    $runtimeConfig = Join-Path $sourceDirectory 'app.config'
    Copy-Item -LiteralPath $runtimeConfig -Destination ($desktop + '.config')
    Remove-Item -LiteralPath $versionSource
    if ($VerifyArchives) {
        $archiveTest = Join-Path $stage 'archive-test.exe'
        $testSource = Join-Path $repo 'tools\SiteArchiveSmoke.cs'
        & $compiler /nologo /target:exe /codepage:65001 /main:SiteArchiveSmoke @references "/out:$archiveTest" @sources $testSource
        if ($LASTEXITCODE -ne 0) { throw "Windows archive test build failed: $LASTEXITCODE" }
        Copy-Item -LiteralPath $runtimeConfig -Destination ($archiveTest + '.config')
        $smokeArguments = @()
        if ($VerifyReleaseDownload) { $smokeArguments += '--verify-release-download' }
        & $archiveTest @smokeArguments
        if ($LASTEXITCODE -ne 0) { throw "Windows archive test failed: $LASTEXITCODE" }
        Remove-Item -LiteralPath $archiveTest, ($archiveTest + '.config')
    }
    Copy-Item -LiteralPath (Join-Path $repo 'app\src\main\assets\router.php') -Destination $stage
    Copy-Item -LiteralPath (Join-Path $repo 'windows\start-server.cmd') -Destination $stage
    $runtime = Join-Path $stage 'php'
    Copy-Item -LiteralPath $PhpDirectory -Destination $runtime -Recurse
    # The build machine's PHP configuration may refer to paths outside the package.
    Remove-Item -LiteralPath (Join-Path $runtime 'php.ini') -ErrorAction SilentlyContinue
    Copy-Item -LiteralPath (Join-Path $repo 'windows\rust-web-server.ini') -Destination $runtime
    $cloudflared = Join-Path $stage 'cloudflared.exe'
    $cloudflaredVersion = '2026.12.0'
    $cloudflaredHash = 'd0e5ea55d46d0d28e5b55029f5a960b08751594634eb75e43652aeeb0082bcba'
    Invoke-WebRequest -Uri "https://github.com/cloudflare/cloudflared/releases/download/$cloudflaredVersion/cloudflared-windows-amd64.exe" -OutFile $cloudflared
    if ((Get-FileHash -LiteralPath $cloudflared -Algorithm SHA256).Hash -ne $cloudflaredHash) {
        throw 'Cloudflared SHA-256 verification failed.'
    }
    Invoke-WebRequest -Uri "https://raw.githubusercontent.com/cloudflare/cloudflared/$cloudflaredVersion/LICENSE" -OutFile (Join-Path $stage 'cloudflared-license.txt')
    & $cloudflared --version
    if ($LASTEXITCODE -ne 0) { throw "Cloudflared launch failed: $LASTEXITCODE" }
    Copy-Item -LiteralPath (Join-Path $repo 'app\src\main\assets\ftp-transfer.php') -Destination $stage
    Invoke-WebRequest -Uri 'https://curl.se/ca/cacert.pem' -OutFile (Join-Path $stage 'ftp-ca.pem')
    Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $OutputZip
} finally {
    if (Test-Path -LiteralPath $stage) {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
}
