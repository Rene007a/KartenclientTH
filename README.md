# Kartenclient Thüringen

Desktop-Kartenclient für Windows (Tauri 2 + Rust + OpenLayers) mit den Geodiensten des Freistaats Thüringen (EPSG:25832).

## Download

Das Setup gibt es unter **[Releases](https://github.com/Rene007a/KartenclientTH/releases/latest)**:
`KartenclientTH_<Version>_x64-setup.exe` herunterladen und ausführen.

Ab Version 0.5.0 meldet das Programm neue Versionen selbst („Version X ist verfügbar – Jetzt installieren“).
Updates sind signiert; installiert wird nur, was mit dem Projektschlüssel signiert wurde.

## Funktionen

- Hintergrundkarten (TopPlusOpen, OSM, DOP20), WMS- und WFS-Dienste des TLBG
- Zeichnen (Punkt, Linie, Polygon, Rechteck, Kreis) und räumliche Suche in WFS-Diensten
- Ergebnistabelle mit Export als CSV, Excel und PDF
- Eigene Antragsdaten: Import aus einem MariaDB-Dump, Anzeige in der Karte, räumliche Suche

## Antragsdaten

Die Antragsdaten sind **nicht** im Programm oder in diesem Repository enthalten.
Beim Import werden sie in eine **verschlüsselte** Datenbank geschrieben (SQLCipher, AES-256):
`%APPDATA%\de.kartenclient.th\antraege.db`.

- Das Passwort wird beim Import festgelegt und je PC in der Windows-Anmeldeinformationsverwaltung gemerkt.
- Weitergabe an andere Nutzer: die `.db`-Datei (z. B. über ein Netzlaufwerk) und das Passwort **getrennt** weitergeben.
- „Passwort auf diesem PC vergessen“ entfernt das gemerkte Passwort.

## Entwicklung

```powershell
npm install
npm run tauri dev      # Entwicklungsversion starten
cargo test             # (in src-tauri) Rust-Tests
.\scripts\release.ps1 -Notes "Was ist neu?"   # Setup bauen und als GitHub Release veröffentlichen
```

Voraussetzungen: Node.js, Rust, Visual Studio Build Tools, [Strawberry Perl](https://strawberryperl.com/) (für die Verschlüsselung).
