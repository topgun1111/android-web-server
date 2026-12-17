param(
    [Parameter(Mandatory)][string]$PackageDirectory,
    [Parameter(Mandatory)][string]$OutputDirectory,
    [string]$IncludePath = (Join-Path (Split-Path $PSScriptRoot -Parent) 'windows/partial-runtime.generated.iss')
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath $PackageDirectory).Path
$files = @(Get-ChildItem -LiteralPath (Join-Path $root 'php') -File -Recurse -Force) +
    @(Get-Item -LiteralPath (Join-Path $root 'cloudflared.exe'))
$entries = @($files | ForEach-Object {
    [pscustomobject]@{
        path = [IO.Path]::GetRelativePath($root, $_.FullName).Replace('\', '/')
        size = $_.Length
        sha256 = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    }
} | Sort-Object -Property path)
if (-not ($entries.path -contains 'php/php.exe') -or -not ($entries.path -contains 'cloudflared.exe')) {
    throw 'Required runtime files are missing.'
}
if ($entries.Count -gt 10000) { throw 'Too many runtime files.' }
New-Item -ItemType Directory -Path $OutputDirectory -Force | Out-Null
@{ files = $entries; schema = 1 } | ConvertTo-Json -Depth 5 -Compress |
    Set-Content -LiteralPath (Join-Path $OutputDirectory 'windows-partial.json') -Encoding utf8NoBOM

# The installer performs the same compatibility check when launched directly.
$lines = @('function PartialRuntimeMatches: Boolean;', 'begin', '  Result := False;')
foreach ($entry in $entries) {
    # Literal paths only; GetSHA256OfFile must never receive an arbitrary user path.
    if ($entry.path -notmatch '^(php/[A-Za-z0-9 _./+()~-]+|cloudflared\.exe)$' -or $entry.path.Split('/') -contains '..') {
        throw "Unexpected runtime path: $($entry.path)"
    }
    $path = $entry.path.Replace('/', '\')
    $lines += "  if not RuntimeFileMatches('$path', '$($entry.sha256)') then Exit;"
}
$lines += @('  Result := True;', 'end;')
Set-Content -LiteralPath $IncludePath -Value $lines -Encoding utf8NoBOM
