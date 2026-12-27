//! Eigene Antragsdaten: Import (MariaDB-Dump oder fertige .db) und Abfragen für die Karte.
//!
//! Die Daten liegen verschlüsselt in `%APPDATA%\de.kartenclient.th\antraege.db` –
//! getrennt von der EXE. Das Passwort steht NICHT im Programm: Es wird beim ersten
//! Import/Öffnen eingegeben und in der Windows-Anmeldeinformationsverwaltung gemerkt.
//!
//! Aufteilung:
//! - `mod.rs`    – Zustand und Tauri-Commands (diese Datei)
//! - `import.rs` – Import aus Dump bzw. .db
//! - `search.rs` – räumliche Suche
//! - `secret.rs` – Passwort speichern/laden
//! - `db.rs`, `dump.rs`, `php.rs`, `wkb.rs` – Hilfsmodule

mod db;
mod dump;
mod import;
mod php;
mod search;
mod secret;
mod wkb;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use base64::Engine;
use rusqlite::Connection;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;

pub use db::Status;
use search::SearchResult;

/// Name der Tabelle im MariaDB-Dump
const TABLE: &str = "antraege";
const DB_FILE: &str = "antraege.db";
pub const MIN_PASSWORD_LEN: usize = 8;

// Fehlercodes, auf die das Frontend reagiert (z. B. Passwortdialog anzeigen)
pub const ERR_PASSWORD_NEEDED: &str = "PASSWORT_NOETIG";
pub const ERR_PASSWORD_WRONG: &str = "PASSWORT_FALSCH";
pub const ERR_PLAINTEXT: &str = "UNVERSCHLUESSELT";
const ERR_NO_DATA: &str = "Es sind noch keine Antragsdaten importiert.";

/// rusqlite-Fehler in Text umwandeln; falsches Passwort wird zum Fehlercode
pub fn key_err(e: rusqlite::Error) -> String {
    if db::is_wrong_key(&e) {
        ERR_PASSWORD_WRONG.into()
    } else {
        e.to_string()
    }
}

/// Gemeinsamer Zustand. Wird in lib.rs mit `.manage(...)` bei Tauri registriert.
#[derive(Default)]
pub struct AntraegeState {
    /// Verhindert, dass zwei Importe gleichzeitig laufen
    importing: AtomicBool,
    /// `Arc` = gemeinsam nutzbar über Threads, `Mutex` = immer nur einer gleichzeitig
    inner: Arc<Mutex<Inner>>,
}

#[derive(Default)]
struct Inner {
    /// Offene Verbindung. Das Öffnen dauert wegen der Schlüsselableitung etwas,
    /// deshalb wird sie wiederverwendet.
    conn: Option<Connection>,
    password: Option<String>,
}

impl Inner {
    /// Verbindung holen und bei Bedarf öffnen (mit gemerktem Passwort)
    fn conn(&mut self, path: &Path) -> Result<&Connection, String> {
        if self.conn.is_none() {
            if !path.exists() {
                return Err(ERR_NO_DATA.into());
            }
            if db::is_plaintext(path) {
                return Err(ERR_PLAINTEXT.into());
            }
            let password = self.password.clone().or_else(secret::load).ok_or(ERR_PASSWORD_NEEDED)?;
            match db::open_readonly(path, &password) {
                Ok(c) => {
                    self.conn = Some(c);
                    self.password = Some(password);
                }
                // Gemerktes Passwort passt nicht (z. B. neue Datei) -> neu fragen
                Err(e) if db::is_wrong_key(&e) => {
                    self.password = None;
                    return Err(ERR_PASSWORD_NEEDED.into());
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        Ok(self.conn.as_ref().expect("gerade geöffnet"))
    }
}

fn lock(inner: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    // Ist ein anderer Thread mit Panik abgebrochen, trotzdem weitermachen
    inner.lock().unwrap_or_else(|e| e.into_inner())
}

fn db_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join(DB_FILE))
}

/// Führt `f` mit der offenen Verbindung in einem eigenen Thread aus
async fn with_conn<T: Send + 'static>(
    app: &AppHandle,
    state: &AntraegeState,
    f: impl FnOnce(&Connection) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let path = db_path(app)?;
    let inner = state.inner.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut guard = lock(&inner);
        f(guard.conn(&path)?)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Startet einen Import und sorgt dafür, dass das "läuft gerade"-Flag wieder zurückgesetzt wird
async fn exclusive<T>(state: &AntraegeState, job: impl std::future::Future<Output = Result<T, String>>) -> Result<T, String> {
    // swap(true) liefert den alten Wert: war er schon true, läuft bereits ein Import
    if state.importing.swap(true, Ordering::SeqCst) {
        return Err("Es läuft bereits ein Import.".into());
    }
    let result = job.await;
    state.importing.store(false, Ordering::SeqCst);
    result
}

// ---------------------------------------------------------------------------
// Status und Passwort
// ---------------------------------------------------------------------------

/// Zustand der lokalen Daten für die Seitenleiste
#[derive(Serialize)]
#[serde(tag = "zustand", rename_all = "lowercase")]
pub enum DbState {
    /// Noch nichts importiert
    Keine,
    /// Alte, unverschlüsselte Datei aus v0.3/v0.4 – sollte ersetzt werden
    Unverschluesselt,
    /// Verschlüsselt, aber Passwort unbekannt
    Gesperrt,
    Bereit { status: Status },
}

#[tauri::command]
pub async fn antraege_status(app: AppHandle, state: State<'_, AntraegeState>) -> Result<DbState, String> {
    match with_conn(&app, &state, |c| db::status(c).map_err(|e| e.to_string())).await {
        Ok(status) => Ok(DbState::Bereit { status }),
        Err(e) if e == ERR_NO_DATA => Ok(DbState::Keine),
        Err(e) if e == ERR_PLAINTEXT => Ok(DbState::Unverschluesselt),
        Err(e) if e == ERR_PASSWORD_NEEDED => Ok(DbState::Gesperrt),
        Err(e) => Err(e),
    }
}

/// Entsperrt die Datenbank mit einem eingegebenen Passwort und merkt es sich
#[tauri::command]
pub async fn antraege_unlock(
    app: AppHandle,
    state: State<'_, AntraegeState>,
    password: String,
) -> Result<Status, String> {
    let path = db_path(&app)?;
    let inner = state.inner.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let conn = db::open_readonly(&path, &password).map_err(key_err)?;
        let status = db::status(&conn).map_err(|e| e.to_string())?;
        let mut guard = lock(&inner);
        guard.conn = Some(conn);
        guard.password = Some(password.clone());
        drop(guard);
        let _ = secret::store(&password); // klappt das nicht, gilt es nur bis zum Programmende
        Ok(status)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Gemerktes Passwort auf diesem PC löschen (beim nächsten Start wird wieder gefragt)
#[tauri::command]
pub fn antraege_forget_password(state: State<'_, AntraegeState>) {
    secret::forget();
    let mut guard = lock(&state.inner);
    guard.conn = None;
    guard.password = None;
}

/// Lokale Datenbank löschen (z. B. die alte, unverschlüsselte Datei)
#[tauri::command]
pub async fn antraege_delete_local(app: AppHandle, state: State<'_, AntraegeState>) -> Result<(), String> {
    let path = db_path(&app)?;
    let mut guard = lock(&state.inner);
    guard.conn = None; // Datei freigeben
    for p in [path.clone(), import::tmp_path(&path)] {
        if p.exists() {
            std::fs::remove_file(&p).map_err(|e| format!("Datei konnte nicht gelöscht werden: {e}"))?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Import
// ---------------------------------------------------------------------------

/// Dateiauswahl für den Import. `None` = abgebrochen.
#[tauri::command]
pub async fn antraege_pick_file(app: AppHandle) -> Option<String> {
    app.dialog()
        .file()
        .set_title("Antragsdaten importieren")
        .add_filter("Antragsdaten (MariaDB-Dump oder verschlüsselte Datenbank)", &["sql", "db"])
        .blocking_pick_file()
        .and_then(|p| p.into_path().ok())
        .map(|p| p.display().to_string())
}

/// Importiert eine Datei. `password`: neues Passwort (.sql) bzw. Passwort der Datei (.db).
/// Ohne Angabe wird das bisherige Passwort verwendet.
#[tauri::command]
pub async fn antraege_import(
    app: AppHandle,
    state: State<'_, AntraegeState>,
    path: String,
    password: Option<String>,
) -> Result<Status, String> {
    exclusive(&state, import_from(&app, &state, PathBuf::from(path), password)).await
}

/// Importiert erneut aus der zuletzt verwendeten Quelldatei (ohne Dateidialog)
#[tauri::command]
pub async fn antraege_update(
    app: AppHandle,
    state: State<'_, AntraegeState>,
    password: Option<String>,
) -> Result<Status, String> {
    let source = with_conn(&app, &state, |c| db::source_info(c).map_err(|e| e.to_string()))
        .await?
        .ok_or("Es ist keine Quelldatei bekannt. Bitte über „Daten importieren …“ einlesen.")?;
    exclusive(&state, import_from(&app, &state, PathBuf::from(source.path), password)).await
}

async fn import_from(
    app: &AppHandle,
    state: &AntraegeState,
    source: PathBuf,
    password: Option<String>,
) -> Result<Status, String> {
    let target = db_path(app)?;
    let password = match password {
        Some(p) => p,
        None => lock(&state.inner).password.clone().or_else(secret::load).ok_or(ERR_PASSWORD_NEEDED)?,
    };

    // Die eigentliche Arbeit dauert lange -> in einem eigenen Thread, damit die App reagiert.
    // Währenddessen kann die Karte weiter die alten Daten anzeigen.
    let app2 = app.clone();
    let inner = state.inner.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let tmp = import::tmp_path(&target);
        let status = import::prepare(&source, &tmp, &password, |p| {
            let _ = app2.emit("antraege-import-progress", p);
        })?;

        // Alte Datei ersetzen: Verbindung vorher schließen, sonst sperrt Windows die Datei
        let mut guard = lock(&inner);
        guard.conn = None;
        if let Err(e) = import::replace_file(&tmp, &target) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        guard.conn = db::open_readonly(&target, &password).ok();
        guard.password = Some(password.clone());
        drop(guard);
        let _ = secret::store(&password);
        Ok(status)
    })
    .await
    .map_err(|e| e.to_string())? // erstes ? = Thread-Fehler, das Ergebnis ist der Import-Fehler
}

// ---------- Neuere Daten verfügbar? ----------

#[derive(Serialize)]
pub struct UpdateInfo {
    /// Pfad der Quelldatei, z. B. `\\server\gis\antraege.db`
    pfad: String,
    /// Änderungszeit der Quelldatei (Unix-Sekunden)
    geaendert: i64,
}

/// Prüft, ob die zuletzt importierte Quelldatei inzwischen neuer ist.
/// Ein nicht erreichbares Netzlaufwerk ist kein Fehler – dann gibt es einfach kein Update.
#[tauri::command]
pub async fn antraege_update_check(
    app: AppHandle,
    state: State<'_, AntraegeState>,
) -> Result<Option<UpdateInfo>, String> {
    let Ok(Some(source)) = with_conn(&app, &state, |c| db::source_info(c).map_err(|e| e.to_string())).await
    else {
        return Ok(None);
    };
    // Netzlaufwerke können langsam antworten -> eigener Thread
    tauri::async_runtime::spawn_blocking(move || {
        let modified = import::file_modified(Path::new(&source.path))?;
        (modified > source.modified).then_some(UpdateInfo { pfad: source.path, geaendert: modified })
    })
    .await
    .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Abfragen für Karte, Objektinfo und Suche
// ---------------------------------------------------------------------------

/// Alle Anträge, die mindestens eine der Suchgeometrien schneiden.
/// `geometries`: WKB als Hex-Text (so liefert OpenLayers sie), EPSG:25832.
#[tauri::command]
pub async fn antraege_search(
    app: AppHandle,
    state: State<'_, AntraegeState>,
    geometries: Vec<String>,
    limit: u32,
) -> Result<SearchResult, String> {
    with_conn(&app, &state, move |c| search::search(c, &geometries, limit as usize)).await
}

/// Ergebnis einer Ausschnittsabfrage
#[derive(Serialize)]
pub struct ExtentResult {
    features: Vec<AntragFeature>,
    /// true, wenn das Limit erreicht wurde
    truncated: bool,
}

#[derive(Serialize)]
pub struct AntragFeature {
    id: i64,
    /// Geometrie als WKB, Base64-kodiert (kompakter als ein JSON-Zahlenarray)
    wkb: String,
    antragsnummer: Option<String>,
    antragsart: Option<String>,
    datum_eingang: Option<String>,
}

/// Anträge im Kartenausschnitt `[minx, miny, maxx, maxy]` (EPSG:25832).
/// Ohne (entsperrte) Daten einfach leer.
#[tauri::command]
pub async fn antraege_in_extent(
    app: AppHandle,
    state: State<'_, AntraegeState>,
    extent: [f64; 4],
    limit: u32,
) -> Result<ExtentResult, String> {
    let result = with_conn(&app, &state, move |c| {
        let rows = db::in_extent(c, extent, limit).map_err(|e| e.to_string())?;
        let truncated = rows.len() >= limit as usize;
        let b64 = base64::engine::general_purpose::STANDARD;
        let features = rows
            .into_iter()
            .map(|r| AntragFeature {
                id: r.id,
                wkb: b64.encode(&r.geom),
                antragsnummer: r.antragsnummer,
                antragsart: r.antragsart,
                datum_eingang: r.datum_eingang,
            })
            .collect();
        Ok(ExtentResult { features, truncated })
    })
    .await;
    match result {
        Err(e) if e == ERR_NO_DATA || e == ERR_PLAINTEXT || e == ERR_PASSWORD_NEEDED => {
            Ok(ExtentResult { features: vec![], truncated: false })
        }
        other => other,
    }
}

/// Alle Sachdaten eines Antrags (für die Objektinfo)
#[tauri::command]
pub async fn antrag_details(
    app: AppHandle,
    state: State<'_, AntraegeState>,
    id: i64,
) -> Result<Vec<(String, String)>, String> {
    with_conn(&app, &state, move |c| db::details(c, id).map_err(|e| e.to_string())).await
}
