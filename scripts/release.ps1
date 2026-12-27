# Baut das Setup, signiert es für den Auto-Updater und veröffentlicht es als GitHub Release.
#
# Aufruf (im Projektordner, nachdem die Version angehoben, committet und gepusht wurde):
#   .\scripts\release.ps1 -Notes "Was ist neu?"
#
# Voraussetzungen:
#   - Privater Signaturschlüssel unter %USERPROFILE%\.tauri\kartenclient-th.key
#     (NIE ins Repository! Ohne ihn können keine Updates mehr veröffentlicht werden.)
#   - gh (GitHub CLI) ist angemeldet
#   - Strawberry Perl ist installiert (für die OpenSSL-Verschlüsselung der Antragsdaten)

param(
    [string]$Notes = "",
    # Nur bauen und latest.json erzeugen, nichts hochladen
    [switch]$NoUpload,
    # Nicht neu bauen, nur hochladen (nach einem Lauf mit -NoUpload)
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"
Set-Location (Split-Path $PSScriptRoot -Parent)

$repo = "Rene007a/KartenclientTH"
$version = (Get-Content src-tauri/tauri.conf.json -Raw | ConvertFrom-Json).version
$tag = "v$version"
Write-Host "== Release $tag ==" -ForegroundColor Cyan

# Werkzeuge in den Pfad (falls VS Code vor der Installation gestartet wurde)
$env:Path = "C:\Strawberry\perl\bin;$env:USERPROFILE\.cargo\bin;$env:Path"

# Signaturschlüssel für den Updater
$keyFile = Join-Path $env:USERPROFILE ".tauri\kartenclient-th.key"
if (-not (Test-Path $keyFile)) { throw "Signaturschlüssel fehlt: $keyFile" }
$env:TAURI_SIGNING_PRIVATE_KEY = (Get-Content $keyFile -Raw).Trim()
# (Der Schlüssel hat kein Passwort – TAURI_SIGNING_PRIVATE_KEY_PASSWORD wird nicht gebraucht)

# Bauen
if (-not $SkipBuild) {
    npm run tauri build
    if ($LASTEXITCODE -ne 0) { throw "Build fehlgeschlagen" }
}

$bundle = "src-tauri\target\release\bundle"
$setup = Get-Item "$bundle\nsis\KartenclientTH_${version}_x64-setup.exe"
$msi = Get-Item "$bundle\msi\KartenclientTH_${version}_x64_de-DE.msi" -ErrorAction SilentlyContinue
if (-not $msi) { $msi = Get-ChildItem "$bundle\msi\KartenclientTH_${version}_x64*.msi" | Select-Object -First 1 }
$sigFile = "$($setup.FullName).sig"
if (-not (Test-Path $sigFile)) { throw "Signatur fehlt ($sigFile) – wurde der Schlüssel gefunden?" }

# latest.json: Hier schaut die installierte App nach neuen Versionen
$latest = [ordered]@{
    version   = $version
    notes     = $Notes
    pub_date  = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
    platforms = [ordered]@{
        "windows-x86_64" = [ordered]@{
            signature = (Get-Content $sigFile -Raw).Trim()
            url       = "https://github.com/$repo/releases/download/$tag/$($setup.Name)"
        }
    }
}
$latestFile = Join-Path (Resolve-Path $bundle) "latest.json"
# UTF-8 ohne BOM (sonst kann der Updater die Datei nicht lesen)
[IO.File]::WriteAllText($latestFile, ($latest | ConvertTo-Json -Depth 5), (New-Object Text.UTF8Encoding $false))
Write-Host "latest.json erstellt: $latestFile"

if ($NoUpload) { Write-Host "Nicht hochgeladen (-NoUpload)."; exit 0 }

$files = @($setup.FullName, $latestFile)
if ($msi) { $files += $msi.FullName }
$body = if ($Notes) { $Notes } else { "Kartenclient Thüringen $tag" }
$body += "`n`n**Installation:** ``$($setup.Name)`` herunterladen und ausführen. " +
         "Bereits installierte Versionen ab 0.5.0 melden das Update automatisch."

gh release create $tag @files --repo $repo --title "Kartenclient Thüringen $tag" --notes $body --target main
if ($LASTEXITCODE -ne 0) { throw "GitHub Release fehlgeschlagen" }
Write-Host "Fertig: https://github.com/$repo/releases/tag/$tag" -ForegroundColor Green
