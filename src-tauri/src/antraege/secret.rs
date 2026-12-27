//! Passwort der Antragsdatenbank in der Windows-Anmeldeinformationsverwaltung.
//!
//! Windows verschlüsselt die Einträge an den angemeldeten Benutzer gebunden.
//! Zu sehen unter: Systemsteuerung → Anmeldeinformationsverwaltung → Windows-Anmeldeinformationen
//! → "kartenclient-th.antraege".

use keyring::Entry;

const SERVICE: &str = "kartenclient-th.antraege";
const USER: &str = "datenbank";

fn entry() -> Option<Entry> {
    Entry::new(SERVICE, USER).ok()
}

/// Gespeichertes Passwort, falls vorhanden
pub fn load() -> Option<String> {
    entry()?.get_password().ok()
}

pub fn store(password: &str) -> Result<(), String> {
    entry()
        .ok_or("Anmeldeinformationsverwaltung nicht verfügbar")?
        .set_password(password)
        .map_err(|e| format!("Passwort konnte nicht gespeichert werden: {e}"))
}

pub fn forget() {
    if let Some(e) = entry() {
        let _ = e.delete_credential(); // "nicht vorhanden" ist kein Fehler
    }
}
