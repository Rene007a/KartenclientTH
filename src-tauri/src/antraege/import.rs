//! Import: MariaDB-Dump (.sql) oder fertige, verschlüsselte Antragsdatenbank (.db).
//!
//! Es wird erst in eine temporäre Datei geschrieben und diese am Ende umbenannt –
//! so bleibt bei einem Fehler der alte Datenstand erhalten.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::types::Value as SqlValue;
use serde::Serialize;

use super::dump::{self, Column, Event, Value};
use super::{db, key_err, php, wkb, Status, MIN_PASSWORD_LEN, TABLE};

/// Fortschritt, der während des Imports an das Frontend gesendet wird
#[derive(Serialize, Clone)]
pub struct Progress {
    pub phase: &'static str,
    pub done: u64,
    pub total: u64,
    pub rows: u64,
}

pub fn now_unix() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Änderungszeit einer Datei in Unix-Sekunden (`None`, wenn nicht erreichbar)
pub fn file_modified(path: &Path) -> Option<i64> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(modified.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64)
}

pub fn tmp_path(target: &Path) -> PathBuf {
    target.with_extension("db.tmp")
}

fn is_sql(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("sql"))
}

/// Baut die neue Datenbank in `tmp` auf und prüft sie – ersetzt aber noch nichts.
pub fn prepare(
    source: &Path,
    tmp: &Path,
    password: &str,
    mut progress: impl FnMut(Progress),
) -> Result<Status, String> {
    let _ = std::fs::remove_file(tmp);

    let result = if is_sql(source) {
        if password.chars().count() < MIN_PASSWORD_LEN {
            return Err(format!("Das Passwort muss mindestens {MIN_PASSWORD_LEN} Zeichen lang sein."));
        }
        convert_dump(source, tmp, password, &mut progress)
    } else {
        copy_db(source, tmp, password, &mut progress)
    }
    // Quelle merken – für die spätere Prüfung "Neuere Daten verfügbar"
    .and_then(|()| remember_source(source, tmp, password))
    .and_then(|()| {
        let conn = db::open_readonly(tmp, password).map_err(key_err)?;
        db::status(&conn).map_err(|e| format!("Die Datei ist keine gültige Antragsdatenbank: {e}"))
        // `conn` wird hier geschlossen – sonst klappt das spätere Umbenennen nicht
    });

    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}

/// Komplett: vorbereiten und die alte Datei ersetzen (ohne Rücksicht auf offene Verbindungen)
#[cfg(test)]
pub fn import_file(
    source: &Path,
    target: &Path,
    password: &str,
    progress: impl FnMut(Progress),
) -> Result<Status, String> {
    let tmp = tmp_path(target);
    let status = prepare(source, &tmp, password, progress)?;
    replace_file(&tmp, target)?;
    Ok(status)
}

fn remember_source(source: &Path, tmp: &Path, password: &str) -> Result<(), String> {
    let full_path = std::path::absolute(source).unwrap_or_else(|_| source.to_path_buf());
    let modified = file_modified(source).unwrap_or(0);
    let conn = db::open_rw(tmp, password).map_err(key_err)?;
    db::set_meta(&conn, "quelle_pfad", &full_path.display().to_string()).map_err(|e| e.to_string())?;
    db::set_meta(&conn, "quelle_geaendert", &modified.to_string()).map_err(|e| e.to_string())?;
    Ok(())
}

/// Windows erlaubt das Ersetzen nicht, solange die Datei gerade gelesen wird – kurz erneut versuchen
pub fn replace_file(from: &Path, to: &Path) -> Result<(), String> {
    let mut last_err = None;
    for _ in 0..10 {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
        }
    }
    Err(format!("Datenbank konnte nicht ersetzt werden: {}", last_err.unwrap()))
}

fn copy_db(source: &Path, tmp: &Path, password: &str, progress: &mut impl FnMut(Progress)) -> Result<(), String> {
    if db::is_plaintext(source) {
        return Err("Diese Datei ist nicht verschlüsselt (ältere Programmversion). \
                    Bitte den MariaDB-Dump (.sql) importieren – dabei wird verschlüsselt."
            .into());
    }
    let total = std::fs::metadata(source).map(|m| m.len()).unwrap_or(0);
    progress(Progress { phase: "kopieren", done: 0, total, rows: 0 });
    std::fs::copy(source, tmp).map_err(|e| e.to_string())?;

    let conn = db::open_rw(tmp, password).map_err(key_err)?;
    db::status(&conn).map_err(|e| format!("Die Datei ist keine gültige Antragsdatenbank: {e}"))?;
    db::set_meta(&conn, "importiert_am", &now_unix().to_string()).map_err(|e| e.to_string())?;
    progress(Progress { phase: "kopieren", done: total, total, rows: 0 });
    Ok(())
}

/// Wie eine Spalte aus dem Dump in die SQLite-Tabelle übernommen wird
enum Field {
    /// 1:1 als Text (PHP-serialisierte Werte werden lesbar gemacht)
    Plain(usize),
    /// `gmkgmd` -> gemarkung, gemarkung_nr, gemeinde, gemeinde_nr, kb
    GmkGmd(usize),
}

const GMKGMD_COLUMNS: [(&str, &str); 5] = [
    ("gmk", "gemarkung"),
    ("gmkNR", "gemarkung_nr"),
    ("gmd", "gemeinde"),
    ("gmdNR", "gemeinde_nr"),
    ("kb", "kb"),
];

struct Mapping {
    id: Option<usize>,
    geom: usize,
    fields: Vec<Field>,
    target_columns: Vec<String>,
}

impl Mapping {
    fn new(columns: &[Column]) -> Result<Self, String> {
        let geom = columns
            .iter()
            .position(Column::is_geometry)
            .ok_or("Im Dump wurde keine Geometriespalte gefunden.")?;
        let id = columns.iter().position(|c| c.name == "id");

        let mut fields = Vec::new();
        let mut target_columns = Vec::new();
        for (i, c) in columns.iter().enumerate() {
            if Some(i) == id || i == geom || c.name == "geom" {
                continue;
            }
            if c.name == "gmkgmd" {
                fields.push(Field::GmkGmd(i));
                target_columns.extend(GMKGMD_COLUMNS.iter().map(|(_, t)| t.to_string()));
            } else {
                fields.push(Field::Plain(i));
                target_columns.push(c.name.clone());
            }
        }
        Ok(Mapping { id, geom, fields, target_columns })
    }

    /// Datensatz umwandeln. `None` = keine (gültige) Geometrie -> wird übersprungen
    fn convert(&self, values: &[Value], fallback_id: i64) -> Option<(i64, Vec<u8>, [f64; 4], Vec<SqlValue>)> {
        let raw_geom = values.get(self.geom)?.as_bytes()?;
        let wkb = wkb::strip_mariadb_srid(raw_geom)?;
        let bbox = wkb::bbox(wkb)?;

        let id = self
            .id
            .and_then(|i| values.get(i)?.as_text()?.parse().ok())
            .unwrap_or(fallback_id);

        let mut out = Vec::with_capacity(self.target_columns.len());
        for field in &self.fields {
            match field {
                Field::Plain(i) => out.push(to_sql_text(values.get(*i))),
                Field::GmkGmd(i) => {
                    let parsed = match values.get(*i) {
                        Some(Value::Text(b)) => php::unserialize(b),
                        _ => None,
                    };
                    for (key, _) in GMKGMD_COLUMNS {
                        let text = parsed.as_ref().and_then(|p| p.get(key)).map(|v| v.to_text());
                        out.push(non_empty(text));
                    }
                }
            }
        }
        Some((id, wkb.to_vec(), bbox, out))
    }
}

fn non_empty(s: Option<String>) -> SqlValue {
    match s {
        Some(s) if !s.trim().is_empty() => SqlValue::Text(s),
        _ => SqlValue::Null,
    }
}

/// Text aus dem Dump; PHP-serialisierte Arrays (`a:...`) werden lesbar gemacht
fn to_sql_text(v: Option<&Value>) -> SqlValue {
    match v {
        Some(Value::Text(b)) if b.starts_with(b"a:") => match php::unserialize(b) {
            Some(p) => non_empty(Some(p.to_text())),
            None => non_empty(Some(String::from_utf8_lossy(b).into_owned())),
        },
        Some(v) => non_empty(v.as_text()),
        None => SqlValue::Null,
    }
}

/// Fehlertyp für den Dump-Import.
/// Die `From`-Implementierungen erlauben es, mit `?` sowohl Dateifehler (`io::Error`)
/// als auch eigene Fehlermeldungen (`String`) einheitlich weiterzugeben.
struct ImportError(String);

impl From<std::io::Error> for ImportError {
    fn from(e: std::io::Error) -> Self {
        ImportError(format!("Fehler beim Lesen der Datei: {e}"))
    }
}

impl From<String> for ImportError {
    fn from(s: String) -> Self {
        ImportError(s)
    }
}

impl From<&str> for ImportError {
    fn from(s: &str) -> Self {
        ImportError(s.to_string())
    }
}

/// Liest den MariaDB-Dump und schreibt alle Datensätze mit Geometrie in eine neue,
/// verschlüsselte SQLite-Datei
fn convert_dump(
    source: &Path,
    tmp: &Path,
    password: &str,
    progress: &mut impl FnMut(Progress),
) -> Result<(), String> {
    let total = std::fs::metadata(source).map_err(|e| e.to_string())?.len();
    let source_name = source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();

    // Zustand, den der Callback unten verändert
    let mut conn: Option<rusqlite::Connection> = None;
    let mut mapping: Option<Mapping> = None;
    let mut imported: u64 = 0;
    let mut skipped: u64 = 0;
    let mut seen: i64 = 0;

    dump::read_dump::<ImportError>(source, TABLE, |event| {
        match event {
            Event::Columns(columns) => {
                let m = Mapping::new(columns)?;
                let c = db::create(tmp, &m.target_columns, password).map_err(|e| e.to_string())?;
                c.execute_batch("BEGIN").map_err(|e| e.to_string())?;
                conn = Some(c);
                mapping = Some(m);
            }
            Event::Row(values) => {
                let (Some(c), Some(m)) = (conn.as_ref(), mapping.as_ref()) else {
                    return Err("Datensätze vor der Tabellendefinition gefunden.".into());
                };
                seen += 1;
                let Some((id, geom, bbox, fields)) = m.convert(&values, seen) else {
                    skipped += 1;
                    return Ok(());
                };
                insert(c, m, id, geom, bbox, fields).map_err(|e| format!("Antrag {id}: {e}"))?;
                imported += 1;
            }
            Event::Progress(done) => progress(Progress { phase: "lesen", done, total, rows: imported }),
        }
        Ok(())
    })
    .map_err(|e| e.0)?;

    let conn = conn.ok_or(format!("Tabelle `{TABLE}` wurde im Dump nicht gefunden."))?;
    progress(Progress { phase: "index", done: total, total, rows: imported });
    let meta = |k: &str, v: String| db::set_meta(&conn, k, &v).map_err(|e| e.to_string());
    meta("quelle", source_name)?;
    meta("importiert_am", now_unix().to_string())?;
    meta("ohne_geometrie", skipped.to_string())?;
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_antragsnummer ON antraege(antragsnummer);
         COMMIT;",
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn insert(
    conn: &rusqlite::Connection,
    m: &Mapping,
    id: i64,
    geom: Vec<u8>,
    bbox: [f64; 4],
    fields: Vec<SqlValue>,
) -> rusqlite::Result<()> {
    // prepare_cached: Die SQL-Anweisung wird nur einmal vorbereitet und dann wiederverwendet
    let cols: String = m.target_columns.iter().map(|c| format!(", {}", db::ident(c))).collect();
    let marks: String = (0..m.target_columns.len()).map(|i| format!(", ?{}", i + 3)).collect();
    let sql = format!("INSERT INTO antraege (id, geom{cols}) VALUES (?1, ?2{marks})");

    let mut params: Vec<SqlValue> = Vec::with_capacity(fields.len() + 2);
    params.push(SqlValue::Integer(id));
    params.push(SqlValue::Blob(geom));
    params.extend(fields);
    conn.prepare_cached(&sql)?.execute(rusqlite::params_from_iter(params))?;

    conn.prepare_cached(
        "INSERT INTO antraege_rtree (id, minx, maxx, miny, maxy) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?
    .execute(rusqlite::params![id, bbox[0], bbox[2], bbox[1], bbox[3]])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::search::{rect_hex, search};
    use super::super::ERR_PASSWORD_WRONG;
    use super::*;

    const PW: &str = "Test-Passwort-123";

    fn mini_dump(dir: &Path) -> PathBuf {
        // MariaDB-Geometrie: 4 Byte SRID 0 + WKB-Punkt (642000, 5649000)
        let mut g = vec![0u8, 0, 0, 0, 1, 1, 0, 0, 0];
        g.extend(642000f64.to_le_bytes());
        g.extend(5649000f64.to_le_bytes());
        let hex: String = g.iter().map(|b| format!("{b:02X}")).collect();

        let gmk = r#"a:5:{s:2:\"kb\";i:51;s:3:\"gmk\";s:12:\"Erfurt-Mitte\";s:5:\"gmkNR\";s:4:\"0101\";s:3:\"gmd\";s:6:\"Erfurt\";s:5:\"gmdNR\";s:8:\"16051000\";}"#;
        let flst = r#"a:2:{i:0;s:3:\"1/2\";i:1;s:3:\"3/4\";}"#;
        let sql = format!(
            "CREATE TABLE `antraege` (\n  `id` int(11) NOT NULL,\n  `antragsnummer` varchar(14),\n  `gmkgmd` text,\n  `flurstuecke` mediumtext,\n  `flstgeometrie` geometry DEFAULT NULL,\n  `antragsart` varchar(255),\n  `datum_eingang` date\n) ENGINE=MyISAM;\n\
             INSERT INTO `antraege` VALUES\n\
             (1,'A-1','{gmk}','{flst}',0x{hex},'Zerlegung','2020-01-02'),\n\
             (2,'A-2','{gmk}','{flst}',NULL,'Zerlegung','2020-01-03'),\n\
             (3,'A-3','{gmk}','',0x{hex},'Gebäudeeinmessung',NULL);\n"
        );
        let src = dir.join("test.sql");
        std::fs::write(&src, sql).unwrap();
        src
    }

    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Kleiner Dump mit 3 Datensätzen, davon 1 ohne Geometrie
    #[test]
    fn mini_dump_importieren() {
        let dir = test_dir("kartenclient_import_test");
        let src = mini_dump(&dir);

        let target = dir.join("antraege.db");
        let status = import_file(&src, &target, PW, |_| {}).unwrap();
        assert_eq!(status.anzahl, 2);
        assert_eq!(status.ohne_geometrie, 1);
        assert_eq!(status.quelle, "test.sql");

        let conn = db::open_readonly(&target, PW).unwrap();
        let hits = db::in_extent(&conn, [641000.0, 5648000.0, 643000.0, 5650000.0], 10).unwrap();
        assert_eq!(hits.len(), 2);
        assert!(db::in_extent(&conn, [0.0, 0.0, 1.0, 1.0], 10).unwrap().is_empty());

        // Räumliche Suche
        let um_punkt = rect_hex(641990.0, 5648990.0, 642010.0, 5649010.0);
        let r = search(&conn, &[um_punkt.clone()], 10).unwrap();
        assert_eq!(r.features.len(), 2);
        assert!(!r.truncated);
        assert!(r.features[0].props.iter().any(|(k, v)| k == "antragsnummer" && v == "A-1"));
        let r = search(&conn, &[um_punkt], 1).unwrap();
        assert_eq!(r.features.len(), 1);
        assert!(r.truncated);
        // Bounding Box trifft, Geometrie aber nicht: Rechteck knapp neben dem Punkt
        let daneben = rect_hex(642001.0, 5649001.0, 642010.0, 5649010.0);
        assert!(search(&conn, &[daneben], 10).unwrap().features.is_empty());

        // Quelle für "Neuere Daten verfügbar" gemerkt
        let src_info = db::source_info(&conn).unwrap().unwrap();
        assert!(src_info.path.ends_with("test.sql"));
        assert_eq!(Some(src_info.modified), file_modified(&src));

        let d = db::details(&conn, 1).unwrap();
        let get = |k: &str| d.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("gemarkung"), Some("Erfurt-Mitte"));
        assert_eq!(get("gemeinde_nr"), Some("16051000"));
        assert_eq!(get("flurstuecke"), Some("1/2, 3/4"));
        assert_eq!(get("antragsart"), Some("Zerlegung"));
        // Leere Felder fehlen
        assert_eq!(db::details(&conn, 3).unwrap().iter().find(|(n, _)| n == "flurstuecke"), None);
        drop(conn);

        // Erneuter Import ersetzt die Datei (auch als .db-Kopie)
        let copy = dir.join("kopie.db");
        std::fs::copy(&target, &copy).unwrap();
        let status = import_file(&copy, &target, PW, |_| {}).unwrap();
        assert_eq!(status.anzahl, 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verschluesselung() {
        let dir = test_dir("kartenclient_crypto_test");
        let src = mini_dump(&dir);
        let target = dir.join("antraege.db");
        import_file(&src, &target, PW, |_| {}).unwrap();

        // Datei ist nicht als SQLite lesbar und enthält keine Klartexte
        assert!(!db::is_plaintext(&target));
        let bytes = std::fs::read(&target).unwrap();
        assert!(!bytes.windows(12).any(|w| w == b"Erfurt-Mitte"));

        // Falsches Passwort wird erkannt
        let err = db::open_readonly(&target, "falsch-falsch").unwrap_err();
        assert!(db::is_wrong_key(&err));

        // .db-Import mit falschem Passwort -> eindeutiger Fehler, alter Stand bleibt
        let copy = dir.join("kopie.db");
        std::fs::copy(&target, &copy).unwrap();
        let err = import_file(&copy, &target, "falsch-falsch", |_| {}).unwrap_err();
        assert_eq!(err, ERR_PASSWORD_WRONG);
        assert!(db::open_readonly(&target, PW).is_ok());
        assert!(!tmp_path(&target).exists());

        // Zu kurzes Passwort beim Dump-Import
        assert!(import_file(&src, &target, "kurz", |_| {}).unwrap_err().contains("mindestens"));

        // Unverschlüsselte Datei (alte Version) wird abgelehnt
        let plain = dir.join("alt.db");
        rusqlite::Connection::open(&plain).unwrap().execute_batch("CREATE TABLE x(a);").unwrap();
        assert!(db::is_plaintext(&plain));
        assert!(import_file(&plain, &target, PW, |_| {}).unwrap_err().contains("nicht verschlüsselt"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Import des echten Dumps – nur manuell:
    /// `cargo test --release -- --ignored echter_dump --nocapture`
    #[test]
    #[ignore]
    fn echter_dump() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../daten/andori_antraege.sql");
        let target = std::env::temp_dir().join("kartenclient_echt.db");
        let start = std::time::Instant::now();
        let mut last = 0;
        let status = import_file(&src, &target, PW, |p| {
            let pct = p.done * 100 / p.total.max(1);
            if pct >= last + 10 {
                println!("{:>3} % {} ({} Anträge)", pct, p.phase, p.rows);
                last = pct;
            }
        })
        .unwrap();
        let size = std::fs::metadata(&target).unwrap().len();
        println!(
            "{} Anträge, {} ohne Geometrie übersprungen, {:.0} MB, {:.1} s",
            status.anzahl,
            status.ohne_geometrie,
            size as f64 / 1e6,
            start.elapsed().as_secs_f64()
        );

        let t = std::time::Instant::now();
        let conn = db::open_readonly(&target, PW).unwrap();
        println!("Öffnen inkl. Schlüsselableitung: {:?}", t.elapsed());
        let t = std::time::Instant::now();
        let hits = db::in_extent(&conn, [640000.0, 5647000.0, 645000.0, 5651000.0], 3000).unwrap();
        println!("Ausschnitt Erfurt 5x4 km: {} Anträge in {:?}", hits.len(), t.elapsed());

        let mut punkt = vec![1u8, 1, 0, 0, 0];
        punkt.extend(642300f64.to_le_bytes());
        punkt.extend(5649200f64.to_le_bytes());
        let punkt: String = punkt.iter().map(|b| format!("{b:02X}")).collect();
        for (name, geom) in [
            ("Rechteck 200 m", rect_hex(642200.0, 5649100.0, 642400.0, 5649300.0)),
            ("Rechteck 2 km", rect_hex(641000.0, 5648000.0, 643000.0, 5650000.0)),
            ("Punkt", punkt),
        ] {
            let t = std::time::Instant::now();
            let r = search(&conn, &[geom], 1000).unwrap();
            println!("Suche {name}: {} Treffer (abgeschnitten: {}) in {:?}", r.features.len(), r.truncated, t.elapsed());
        }
        drop(conn);

        // Testdatenbank enthält echte (personenbezogene) Daten -> wieder löschen
        std::fs::remove_file(&target).unwrap();
    }
}
