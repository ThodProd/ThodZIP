param(
    [Parameter(Mandatory)][string]$HubRoot,
    [Parameter(Mandatory)][string]$Notes,
    [ValidateSet('x86_64-pc-windows-gnu', 'x86_64-pc-windows-msvc')]
    [string]$Target = 'x86_64-pc-windows-gnu'
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$hub = (Resolve-Path -LiteralPath $HubRoot).Path
$manifestPath = Join-Path $root 'hub/manifest.json'
$manifest = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
$output = Join-Path $root 'dist'

Push-Location $root
try {
    $metadata = cargo metadata --filter-platform $Target --locked --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE) { throw 'Не удалось прочитать метаданные Cargo.' }
    $package = $metadata.packages | Where-Object name -CEQ 'thodzip'
    if ($package.version -cne $manifest.version) { throw 'Версии Cargo и манифеста расходятся.' }
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    cargo build --locked --release --target $Target
    $buildCode = $LASTEXITCODE
    $ErrorActionPreference = $previous
    if ($buildCode) { throw 'Сборка Windows x64 завершилась ошибкой.' }
    $stage = Join-Path $output ("stage-" + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path (Join-Path $stage 'app/licenses') -Force | Out-Null
    Copy-Item -LiteralPath $manifestPath -Destination $stage
    $exe = Join-Path $metadata.target_directory "$Target/release/thodzip.exe"
    Copy-Item -LiteralPath $exe -Destination (Join-Path $stage $manifest.launch.executable)
    foreach ($dependency in $metadata.packages) {
        $directory = Split-Path -Parent $dependency.manifest_path
        $licenses = @(Get-ChildItem -LiteralPath $directory -File |
            Where-Object Name -Match '^(LICENSE|LICENCE|COPYING|NOTICE)([.-]|$)')
        if (!$licenses) { continue }
        $destination = Join-Path $stage "app/licenses/$($dependency.name)-$($dependency.version)"
        New-Item -ItemType Directory -Path $destination -Force | Out-Null
        Copy-Item -LiteralPath $licenses.FullName -Destination $destination
    }
    & (Join-Path $hub 'scripts/package-module.ps1') -PackageDirectory $stage `
        -Repository ThodProd/ThodZIP -OutputDirectory $output -Notes $Notes
} finally {
    Pop-Location
}
