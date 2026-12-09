# Builds RhaiHook and assembles the package to drop into Larp\mods:
#   dist\RhaiHook-<version>\RhaiHook.asi
#   dist\RhaiHook-<version>\RhaiHook\scripts\*.rhai, disabled-scripts.txt
#   dist\RhaiHook-<version>\LICENSE, NOTICE.md, README.md
# and its archive dist\RhaiHook-<version>.zip.
# -NoBuild: takes target\release\rhaihook.dll as it is.
param([switch]$NoBuild)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
if (-not $NoBuild) {
    # cmd: PowerShell 5.1 would take cargo's messages (stderr) for errors.
    cmd /c "cargo build --release --offline 2>&1"
    if ($LASTEXITCODE -ne 0) { throw "the build failed" }
}
$dll = Join-Path $root 'target\release\rhaihook.dll'
if (-not (Test-Path $dll)) { throw "no $dll" }

$name = "RhaiHook-$version"
$dist = Join-Path $root 'dist'
$folder = Join-Path $dist $name
if (Test-Path $folder) { Remove-Item -Recurse -Force $folder }
New-Item -ItemType Directory -Force (Join-Path $folder 'RhaiHook\scripts') | Out-Null

Copy-Item $dll (Join-Path $folder 'RhaiHook.asi')
Copy-Item (Join-Path $root 'scripts\*.rhai') (Join-Path $folder 'RhaiHook\scripts')
Copy-Item (Join-Path $root 'disabled-scripts.txt') (Join-Path $folder 'RhaiHook')
foreach ($f in 'LICENSE', 'NOTICE.md', 'README.md') { Copy-Item (Join-Path $root $f) $folder }

$zip = Join-Path $dist "$name.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path (Join-Path $folder '*') -DestinationPath $zip
$hash = (Get-FileHash -Algorithm SHA256 (Join-Path $folder 'RhaiHook.asi')).Hash
Write-Host "Package: $zip"
Write-Host "RhaiHook.asi SHA-256: $hash"
