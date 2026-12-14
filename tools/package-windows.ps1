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
    $compiler = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
    $reference = Join-Path ${env:ProgramFiles(x86)} 'Reference Assemblies\Microsoft\Framework\.NETFramework\v4.8\System.Net.Http.dll'
    $desktop = Join-Path $stage 'Rust Web Server.exe'
    $source = Join-Path $repo 'windows\desktop\Program.cs'
    $sourceDirectory = Split-Path $source -Parent
    $sources = @(Get-ChildItem -LiteralPath $sourceDirectory -Filter '*.cs' -File | ForEach-Object FullName)
    $framework = Split-Path $reference -Parent
    $appVersion = (Get-Content -LiteralPath (Join-Path $repo 'rust-release-version.txt') -Raw).Trim()
    if ($appVersion -notmatch '^\d+\.\d+\.\d+ /nologo /target:winexe /codepage:65001 /reference:System.Windows.Forms.dll /reference:System.Drawing.dll "/reference:$reference" "/reference:$framework\System.IO.Compression.dll" "/reference:$framework\System.IO.Compression.FileSystem.dll" "/reference:$framework\System.Web.Extensions.dll" "/out:$desktop" @sources $versionSource
    if ($LASTEXITCODE -ne 0) { throw "Windows desktop build failed: $LASTEXITCODE" }
    Remove-Item -LiteralPath $versionSource
    Copy-Item -LiteralPath (Join-Path $repo 'app\src\main\assets\router.php') -Destination $stage
    Copy-Item -LiteralPath (Join-Path $repo 'windows\start-server.cmd') -Destination $stage
    $runtime = Join-Path $stage 'php'
    Copy-Item -LiteralPath $PhpDirectory -Destination $runtime -Recurse
    # The build machine's PHP configuration may refer to paths outside the package.
    Remove-Item -LiteralPath (Join-Path $runtime 'php.ini') -ErrorAction SilentlyContinue
    Copy-Item -LiteralPath (Join-Path $repo 'windows\rust-web-server.ini') -Destination $runtime
    Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $OutputZip
} finally {
    if (Test-Path -LiteralPath $stage) {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
}
) { throw "Invalid application version: $appVersion" }
    $versionSource = Join-Path $stage 'version.cs'
    Set-Content -LiteralPath $versionSource -Encoding utf8 -Value ('[assembly: System.Reflection.AssemblyVersion("' + $appVersion + '.0")]')
    & $compiler /nologo /target:winexe /codepage:65001 /reference:System.Windows.Forms.dll /reference:System.Drawing.dll "/reference:$reference" "/reference:$framework\System.IO.Compression.dll" "/reference:$framework\System.IO.Compression.FileSystem.dll" "/out:$desktop" @sources
    if ($LASTEXITCODE -ne 0) { throw "Windows desktop build failed: $LASTEXITCODE" }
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
