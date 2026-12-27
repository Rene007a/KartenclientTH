//! Räumliche Suche: alle Anträge, die mindestens eine Suchgeometrie schneiden.

use base64::Engine;
use geo::Intersects;
use rusqlite::Connection;
use serde::Serialize;

use super::{db, dump, wkb};

#[derive(Serialize)]
pub struct SearchHit {
    pub id: i64,
    /// Geometrie als WKB, Base64-kodiert
    pub wkb: String,
    /// Alle Sachdaten als (Feld, Wert)-Paare
    pub props: Vec<(String, String)>,
}

#[derive(Serialize)]
pub struct SearchResult {
    pub features: Vec<SearchHit>,
    /// true, wenn es mehr als `limit` Treffer gibt
    pub truncated: bool,
}

/// `geometries`: WKB als Hex-Text (so liefert OpenLayers sie), EPSG:25832.
pub fn search(conn: &Connection, geometries: &[String], limit: usize) -> Result<SearchResult, String> {
    // Suchgeometrien einlesen: (geo-Geometrie, Bounding Box)
    let searches = geometries
        .iter()
        .map(|hex| {
            let bytes = dump::decode_hex(hex.as_bytes()).ok_or("Suchgeometrie ist kein gültiges WKB.")?;
            let geom = wkb::to_geo(&bytes).ok_or("Suchgeometrie konnte nicht gelesen werden.")?;
            let bbox = wkb::bbox(&bytes).ok_or("Suchgeometrie ist leer.")?;
            Ok((geom, bbox))
        })
        .collect::<Result<Vec<_>, String>>()?;
    if searches.is_empty() {
        return Err("Keine Suchgeometrie gezeichnet.".into());
    }

    let mut found: Vec<(i64, Vec<u8>)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut truncated = false;

    for (search_geom, bbox) in &searches {
        // 1. Schnell: Kandidaten über den R-Tree (nur Bounding Boxes)
        // 2. Genau: echte Prüfung "schneidet" mit der geo-Bibliothek
        db::for_each_candidate(conn, *bbox, |id, geom| {
            if seen.contains(&id) {
                return true;
            }
            let hit = wkb::to_geo(geom).is_some_and(|g| g.intersects(search_geom));
            if hit {
                seen.insert(id);
                found.push((id, geom.to_vec()));
                if found.len() > limit {
                    found.pop();
                    truncated = true;
                    return false; // abbrechen
                }
            }
            true
        })
        .map_err(|e| e.to_string())?;
        if truncated {
            break;
        }
    }

    let b64 = base64::engine::general_purpose::STANDARD;
    let features = found
        .into_iter()
        .map(|(id, geom)| {
            let props = db::details(conn, id).map_err(|e| e.to_string())?;
            Ok(SearchHit { id, wkb: b64.encode(geom), props })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(SearchResult { features, truncated })
}

/// Hilfsfunktion für Tests: Rechteck als WKB-Hex (wie OpenLayers es schickt)
#[cfg(test)]
pub fn rect_hex(x0: f64, y0: f64, x1: f64, y1: f64) -> String {
    let mut w = vec![1u8];
    w.extend(3u32.to_le_bytes());
    w.extend(1u32.to_le_bytes());
    w.extend(5u32.to_le_bytes());
    for (x, y) in [(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)] {
        w.extend(x.to_le_bytes());
        w.extend(y.to_le_bytes());
    }
    w.iter().map(|b| format!("{b:02X}")).collect()
}
