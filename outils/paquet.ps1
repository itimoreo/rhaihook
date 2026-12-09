# Construit RhaiHook et prépare le paquet à poser dans Larp\mods :
#   dist\RhaiHook-<version>\RhaiHook.asi
#   dist\RhaiHook-<version>\RhaiHook\scripts\*.rhai, scripts-coupes.txt
#   dist\RhaiHook-<version>\LICENSE, NOTICE.md, README.md, README.fr.md
# et son archive dist\RhaiHook-<version>.zip.
# -SansCompiler : reprend target\release\rhaihook.dll tel quel.
param([switch]$SansCompiler)
$ErrorActionPreference = 'Stop'
$racine = Split-Path -Parent $PSScriptRoot
Set-Location $racine

$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
if (-not $SansCompiler) {
    # cmd : PowerShell 5.1 prendrait les messages de cargo (stderr) pour des erreurs.
    cmd /c "cargo build --release --offline 2>&1"
    if ($LASTEXITCODE -ne 0) { throw "la compilation a échoué" }
}
$dll = Join-Path $racine 'target\release\rhaihook.dll'
if (-not (Test-Path $dll)) { throw "pas de $dll" }

$nom = "RhaiHook-$version"
$dist = Join-Path $racine 'dist'
$dossier = Join-Path $dist $nom
if (Test-Path $dossier) { Remove-Item -Recurse -Force $dossier }
New-Item -ItemType Directory -Force (Join-Path $dossier 'RhaiHook\scripts') | Out-Null

Copy-Item $dll (Join-Path $dossier 'RhaiHook.asi')
Copy-Item (Join-Path $racine 'scripts\*.rhai') (Join-Path $dossier 'RhaiHook\scripts')
Copy-Item (Join-Path $racine 'scripts-coupes.txt') (Join-Path $dossier 'RhaiHook')
foreach ($f in 'LICENSE', 'NOTICE.md', 'README.md', 'README.fr.md') { Copy-Item (Join-Path $racine $f) $dossier }

$zip = Join-Path $dist "$nom.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path (Join-Path $dossier '*') -DestinationPath $zip
$hash = (Get-FileHash -Algorithm SHA256 (Join-Path $dossier 'RhaiHook.asi')).Hash
Write-Host "Paquet : $zip"
Write-Host "RhaiHook.asi SHA-256 : $hash"
