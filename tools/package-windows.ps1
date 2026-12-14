param(
    [Parameter(Mandatory)][string]$PhpDirectory,
    [Parameter(Mandatory)][string]$OutputZip
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
$engine = Join-Path $repo 'target\release\web-server-windows.exe'
$php = Join-Path $PhpDirectory 'php.exe'
$license = Join-Path $PhpDirectory 'license.txt'
foreach ($file in @($engine, $php, $license)) {
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) {
        throw "Missing required package input: $file"
    }
}

$stage = Join-Path ([System.IO.Path]::GetTempPath()) ([Guid]::NewGuid().ToString())
try {
    New-Item -ItemType Directory -Path $stage | Out-Null
    Copy-Item -LiteralPath $engine -Destination $stage
    Copy-Item -LiteralPath (Join-Path $repo 'app\src\main\assets\router.php') -Destination $stage
    Copy-Item -LiteralPath (Join-Path $repo 'windows\start-server.cmd') -Destination $stage
    $runtime = Join-Path $stage 'php'
    Copy-Item -LiteralPath $PhpDirectory -Destination $runtime -Recurse
    # The build machine's PHP configuration may refer to paths outside the package.
    Remove-Item -LiteralPath (Join-Path $runtime 'php.ini') -ErrorAction SilentlyContinue
    Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $OutputZip
} finally {
    if (Test-Path -LiteralPath $stage) {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
}
