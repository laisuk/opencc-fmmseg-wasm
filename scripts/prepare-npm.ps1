param(
    [ValidateSet("", "scoped", "unscoped")]
    [string]$PackageNameMode = "",

    [switch]$Ruzstd,

    [switch]$NoModules
)

$wasmTarget = if ($NoModules)
{
    "no-modules"
}
else
{
    "web"
}
$outDir = if ($NoModules)
{
    "pkg-no-modules"
}
else
{
    "pkg"
}

$wasmPackArgs = @(
    "build",
    "--target", $wasmTarget,
    "--out-dir", $outDir,
    "--release"
)

if ($Ruzstd)
{
    $wasmPackArgs += @("--", "--features", "ruzstd")
    Write-Host "Building with pure-Rust ZSTD dictionary decoding (ruzstd)." -ForegroundColor Cyan
}
else
{
    Write-Host "Building with CBOR dictionaries." -ForegroundColor Cyan
}

wasm-pack @wasmPackArgs

if ($LASTEXITCODE -ne 0)
{
    exit $LASTEXITCODE
}

if ($NoModules)
{
    Write-Host "Standalone WASM build completed: $outDir" -ForegroundColor Green
    return
}

function Update-PackageFile($sourcePath, $destinationPath)
{
    $sourceFile = Get-Item -LiteralPath $sourcePath
    $destinationFile = Get-Item -LiteralPath $destinationPath -ErrorAction SilentlyContinue

    if (!$destinationFile -or $sourceFile.LastWriteTimeUtc -gt $destinationFile.LastWriteTimeUtc)
    {
        Copy-Item -LiteralPath $sourcePath -Destination $destinationPath -Force
        Write-Host "Updated $destinationPath" -ForegroundColor Green
    }
    else
    {
        Write-Host "Up to date: $destinationPath" -ForegroundColor Blue
    }
}

$binDir = Join-Path $outDir "bin"
New-Item -ItemType Directory -Force $binDir | Out-Null
Update-PackageFile ".\bin\opencc.js" (Join-Path $binDir "opencc.js")
Update-PackageFile ".\cjkEncodingDetector.js" (Join-Path $outDir "cjkEncodingDetector.js")
& "$PSScriptRoot/apply_package_template.ps1" -PackageNameMode $PackageNameMode
