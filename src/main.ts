import "ol/ol.css";
import "./styles.css";

import Map from "ol/Map";
import View from "ol/View";
import { ScaleLine, MousePosition, defaults as defaultControls } from "ol/control";
import type BaseLayer from "ol/layer/Base";
import type VectorLayer from "ol/layer/Vector";

import { projection, THURINGIA_EXTENT, ERFURT } from "./projection";
import { BASE_LAYERS, WMS_LAYERS, WFS_LAYERS } from "./services";
import { createBaseLayer, createWmsLayer, createWfsLayer } from "./layers";
import { DrawManager, type DrawTool } from "./draw";
import { ResultsPanel } from "./results";
import { MAX_SEARCH_RESULTS, searchWfs } from "./search";
import { exportPdf, exportTable } from "./export";
import { getVersion } from "@tauri-apps/api/app";
import { isTauri } from "@tauri-apps/api/core";
import {
  AntraegeLayer,
  checkForUpdate,
  deleteLocal,
  ERR_PASSWORD_WRONG,
  forgetPassword,
  formatStatus,
  getDetails,
  getStatus,
  importFile,
  isPasswordError,
  pickFile,
  searchAntraege,
  unlock,
  updateAntraege,
  type AntraegeStatus,
  type DbState,
  type ImportProgress,
} from "./antraege";
import { askNewPassword, askPassword } from "./password-dialog";
import { checkAppUpdate } from "./app-update";
import type Feature from "ol/Feature";

// ---------- Layer anlegen ----------
const baseLayers = BASE_LAYERS.map(createBaseLayer);
const wmsLayers = WMS_LAYERS.map(createWmsLayer);
const wfsLayers = WFS_LAYERS.map(createWfsLayer);
baseLayers[0].setVisible(true);

// ---------- Karte ----------
const coordEl = document.getElementById("coords")!;

const map = new Map({
  target: "map",
  layers: [...baseLayers, ...wmsLayers, ...wfsLayers],
  controls: defaultControls().extend([
    new ScaleLine({ units: "metric" }),
    new MousePosition({
      projection,
      target: coordEl,
      className: "mouse-position",
      coordinateFormat: (c) =>
        c ? `EPSG:25832  R ${c[0].toFixed(1)}  H ${c[1].toFixed(1)}` : "",
      placeholder: "EPSG:25832",
    }),
  ]),
  view: new View({
    projection, // Kartenprojektion = EPSG:25832
    center: ERFURT,
    zoom: 9,
    extent: [THURINGIA_EXTENT[0] - 100000, THURINGIA_EXTENT[1] - 100000,
             THURINGIA_EXTENT[2] + 100000, THURINGIA_EXTENT[3] + 100000],
  }),
});

map.getView().fit(THURINGIA_EXTENT, { padding: [20, 20, 20, 20] });

// ---------- Layer-Steuerung (Sidebar) ----------
function addRadio(container: HTMLElement, layer: BaseLayer, title: string) {
  const label = document.createElement("label");
  const input = document.createElement("input");
  input.type = "radio";
  input.name = "base";
  input.checked = layer.getVisible();
  input.addEventListener("change", () =>
    baseLayers.forEach((l) => l.setVisible(l === layer)),
  );
  label.append(input, " ", title);
  container.append(label);
}

function addCheckbox(container: HTMLElement, layer: BaseLayer, title: string, hint?: string) {
  const label = document.createElement("label");
  const input = document.createElement("input");
  input.type = "checkbox";
  input.checked = layer.getVisible();
  input.addEventListener("change", () => layer.setVisible(input.checked));
  label.append(input, " ", title);
  if (hint) {
    const small = document.createElement("small");
    small.textContent = hint;
    label.append(small);
  }
  container.append(label);
}

const baseEl = document.getElementById("base-layers")!;
BASE_LAYERS.forEach((cfg, i) => addRadio(baseEl, baseLayers[i], cfg.title));

const wmsEl = document.getElementById("wms-layers")!;
WMS_LAYERS.forEach((cfg, i) =>
  addCheckbox(wmsEl, wmsLayers[i], cfg.title,
    cfg.maxResolution ? `sichtbar ab ca. 1:${scaleFor(cfg.maxResolution)}` : undefined),
);

const wfsEl = document.getElementById("wfs-layers")!;
WFS_LAYERS.forEach((cfg, i) =>
  addCheckbox(wfsEl, wfsLayers[i], cfg.title, `lädt ab ca. 1:${scaleFor(cfg.maxResolution)}`),
);

/** Grober Maßstab zu einer Auflösung (0,28 mm Pixelgröße nach OGC) */
function scaleFor(resolution: number) {
  return Math.round(resolution / 0.00028).toLocaleString("de-DE");
}

// ---------- Sachdaten per Klick auf WFS-Objekte und Anträge ----------
const infoEl = document.getElementById("info")!;
/** Maximal so viele übereinanderliegende Anträge in der Objektinfo */
const MAX_ANTRAEGE_INFO = 20;
let clickNo = 0;

function infoTable(title: string, rows: [string, string][]) {
  const tr = rows
    .map(([k, v]) => `<tr><th>${escapeHtml(k)}</th><td>${escapeHtml(v)}</td></tr>`)
    .join("");
  return `<h3>${escapeHtml(title)}</h3><table>${tr}</table>`;
}

map.on("singleclick", async (evt) => {
  // Beim Zeichnen gehört der Klick dem Zeichenwerkzeug
  if (draw.activeTool) return;
  const myClick = ++clickNo;

  // Klick auf einen Suchtreffer markiert die Tabellenzeile
  const hit = map.forEachFeatureAtPixel(evt.pixel, (f) => f, {
    layerFilter: (l) => l === results.layer,
  });
  if (hit) results.select(hit as Feature);

  const hits: string[] = [];
  const antragIds: number[] = [];
  map.forEachFeatureAtPixel(
    evt.pixel,
    (feature, layer) => {
      if (layer === antraege.layer) {
        antragIds.push(feature.getId() as number);
        return;
      }
      // Geometrien sind Objekte und werden durch den Filter ausgeblendet
      const rows = Object.entries(feature.getProperties())
        .filter(([, v]) => v !== undefined && v !== null && typeof v !== "object")
        .map(([k, v]) => [k, String(v)] as [string, string]);
      hits.push(infoTable((layer as VectorLayer).get("title"), rows));
    },
    {
      layerFilter: (l) =>
        wfsLayers.includes(l as VectorLayer) || l === results.layer || l === antraege.layer,
    },
  );

  // Anträge: vollständige Daten aus der lokalen Datenbank (Rust) holen
  if (antragIds.length) {
    infoEl.innerHTML = hits.join("") + "<em>Lade Antragsdaten …</em>";
    try {
      const shown = antragIds.slice(0, MAX_ANTRAEGE_INFO);
      const details = await Promise.all(shown.map((id) => getDetails(id)));
      if (myClick !== clickNo) return; // inzwischen woanders geklickt
      details.forEach((rows) => {
        const nr = rows.find(([k]) => k === "antragsnummer")?.[1] ?? "";
        hits.push(infoTable(`Antrag ${nr}`, rows));
      });
      if (antragIds.length > shown.length) {
        hits.push(`<em>… und ${antragIds.length - shown.length} weitere Anträge an dieser Stelle.</em>`);
      }
    } catch (err) {
      hits.push(`<em>Fehler beim Laden der Antragsdaten: ${escapeHtml(String(err))}</em>`);
    }
  }

  if (myClick !== clickNo) return;
  infoEl.innerHTML = hits.length ? hits.join("") : "<em>Kein Objekt an dieser Stelle.</em>";
});

function escapeHtml(s: string) {
  return s.replace(/[&<>"']/g, (c) =>
    ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]!,
  );
}

// Ladeanzeige für WFS
let loading = 0;
const statusEl = document.getElementById("status")!;
wfsLayers.forEach((l) => {
  const src = l.getSource()!;
  src.on("featuresloadstart", () => { loading++; update(); });
  src.on(["featuresloadend", "featuresloaderror"], (e) => {
    loading = Math.max(0, loading - 1);
    if (e.type === "featuresloaderror") {
      statusEl.textContent = `WFS-Fehler beim Laden: ${l.get("title")}`;
    } else {
      update();
    }
  });
});
function update() {
  statusEl.textContent = loading > 0 ? `Lade WFS-Daten … (${loading})` : "";
}

// ---------- Zeichnen & Suchen ----------
const draw = new DrawManager(map);
const results = new ResultsPanel(map, document.getElementById("results")!);

const toolButtons = document.querySelectorAll<HTMLButtonElement>("#draw-tools button");
const undoBtn = document.getElementById("draw-undo") as HTMLButtonElement;
const clearBtn = document.getElementById("draw-clear") as HTMLButtonElement;
const searchBtn = document.getElementById("search-run") as HTMLButtonElement;
const searchSelect = document.getElementById("search-layer") as HTMLSelectElement;
const drawStatusEl = document.getElementById("draw-status")!;
const searchErrorEl = document.getElementById("search-error")!;

toolButtons.forEach((btn) =>
  btn.addEventListener("click", () => draw.setTool(btn.dataset.tool as DrawTool)),
);
undoBtn.addEventListener("click", () => draw.undo());
clearBtn.addEventListener("click", () => draw.clear());

WFS_LAYERS.forEach((cfg) => searchSelect.add(new Option(cfg.title, cfg.id)));

const TOOL_HINTS: Record<DrawTool, string> = {
  Point: "Klicken setzt Punkte – jedes getroffene Objekt wird gefunden.",
  LineString: "Klicken setzt Stützpunkte, Doppelklick beendet die Linie.",
  Polygon: "Klicken setzt Ecken, Doppelklick schließt das Polygon.",
  Box: "Klicken, ziehen, erneut klicken.",
  Circle: "Mittelpunkt klicken, Radius ziehen, erneut klicken.",
};

function updateDrawUi() {
  toolButtons.forEach((btn) =>
    btn.classList.toggle("active", btn.dataset.tool === draw.activeTool),
  );
  const n = draw.count;
  undoBtn.disabled = clearBtn.disabled = n === 0;
  searchBtn.disabled = n === 0;
  const parts = [];
  if (draw.activeTool) parts.push(TOOL_HINTS[draw.activeTool] + " Esc beendet.");
  parts.push(n ? `${n} Suchgeometrie${n > 1 ? "n" : ""} gezeichnet.` : "Noch nichts gezeichnet.");
  drawStatusEl.textContent = parts.join(" ");
}
draw.onChange(updateDrawUi);
updateDrawUi();

/** Wert der Auswahlliste "Suchen in" für die eigenen Antragsdaten */
const ANTRAEGE_SEARCH_ID = "antraege";

searchBtn.addEventListener("click", async () => {
  searchBtn.disabled = true;
  searchBtn.textContent = "Suche läuft …";
  searchErrorEl.textContent = "";
  try {
    const geometries = draw.getSearchGeometries();
    if (searchSelect.value === ANTRAEGE_SEARCH_ID) {
      const { features, truncated } = await searchAntraege(geometries, MAX_SEARCH_RESULTS);
      results.show("Anträge", features, truncated);
    } else {
      const cfg = WFS_LAYERS.find((c) => c.id === searchSelect.value)!;
      const { features, truncated } = await searchWfs(cfg, geometries);
      results.show(cfg.title, features, truncated);
    }
  } catch (err) {
    console.error(err);
    searchErrorEl.textContent = err instanceof Error ? err.message : String(err);
  } finally {
    searchBtn.textContent = "Objekte im Suchbereich suchen";
    updateDrawUi();
  }
});

// ---------- Export (CSV / Excel / PDF) ----------
const exportMsgEl = document.getElementById("export-msg")!;
const exportButtons = document.querySelectorAll<HTMLButtonElement>("#results [data-export]");

exportButtons.forEach((btn) =>
  btn.addEventListener("click", async () => {
    if (results.isEmpty) return;
    const format = btn.dataset.export as "csv" | "xlsx" | "pdf";
    const table = results.getTable();

    exportButtons.forEach((b) => (b.disabled = true));
    exportMsgEl.textContent = format === "pdf" ? "PDF wird erstellt …" : "";
    try {
      const path =
        format === "pdf" ? await exportPdf(map, table) : await exportTable(format, table);
      exportMsgEl.textContent = path ? `Gespeichert: ${path}` : "";
    } catch (err) {
      console.error(err);
      exportMsgEl.textContent = `Fehler: ${err instanceof Error ? err.message : String(err)}`;
    } finally {
      exportButtons.forEach((b) => (b.disabled = false));
    }
  }),
);

// ---------- Eigene Daten: Anträge ----------
const antraegeStatusEl = document.getElementById("antraege-status")!;
const antraegeHintEl = document.getElementById("antraege-hint")!;
const antraegeCheck = document.getElementById("antraege-visible") as HTMLInputElement;
const importBtn = document.getElementById("antraege-import") as HTMLButtonElement;
const importProgress = document.getElementById("antraege-progress") as HTMLProgressElement;
const updateBox = document.getElementById("antraege-update")!;
const updateText = document.getElementById("antraege-update-text")!;
const updateBtn = document.getElementById("antraege-update-btn") as HTMLButtonElement;
const unlockBtn = document.getElementById("antraege-unlock") as HTMLButtonElement;
const deleteBtn = document.getElementById("antraege-delete") as HTMLButtonElement;
const forgetBtn = document.getElementById("antraege-forget") as HTMLButtonElement;

const antraege = new AntraegeLayer(map, (text) => (antraegeHintEl.textContent = text));
antraegeCheck.addEventListener("change", () => antraege.layer.setVisible(antraegeCheck.checked));

/** Letzter bekannter Zustand der lokalen Datenbank */
let dbState: DbState | null = null;

function showDbState(state: DbState | null) {
  dbState = state;
  const status = state?.zustand === "bereit" ? state.status : null;

  antraegeStatusEl.textContent = !state
    ? "Nur in der Desktop-App verfügbar."
    : state.zustand === "keine"
      ? "Noch keine Daten importiert."
      : state.zustand === "unverschluesselt"
        ? "⚠ Die lokalen Antragsdaten sind noch unverschlüsselt (ältere Programmversion). " +
          "Bitte neu importieren – dabei wird verschlüsselt – oder löschen."
        : state.zustand === "gesperrt"
          ? "🔒 Die Antragsdaten sind verschlüsselt. Zum Anzeigen bitte entsperren."
          : formatStatus(state.status);
  antraegeStatusEl.title = status?.quelle_pfad ? `Quelle: ${status.quelle_pfad}` : "";

  unlockBtn.hidden = state?.zustand !== "gesperrt";
  deleteBtn.hidden = state?.zustand !== "unverschluesselt";
  forgetBtn.hidden = state?.zustand !== "bereit";

  antraegeCheck.disabled = !status;
  if (!status) {
    antraegeCheck.checked = false;
    antraege.layer.setVisible(false);
    updateBox.hidden = true;
  }

  // "Anträge" in "Suchen in" nur anbieten, wenn Daten da sind
  const option = [...searchSelect.options].find((o) => o.value === ANTRAEGE_SEARCH_ID);
  if (status && !option) {
    searchSelect.add(new Option("Anträge (eigene Daten)", ANTRAEGE_SEARCH_ID));
  } else if (!status && option) {
    option.remove();
  }
}

async function reloadDbState() {
  try {
    showDbState(await getStatus());
  } catch (err) {
    showDbState(null);
    antraegeStatusEl.textContent = `Datenbank nicht lesbar: ${err}`;
  }
}

/** Prüft, ob die Quelldatei (z. B. auf dem Netzlaufwerk) neuer ist, und zeigt ggf. den Hinweis */
async function refreshUpdateHint() {
  if (dbState?.zustand !== "bereit") return;
  try {
    const info = await checkForUpdate();
    updateBox.hidden = !info;
    if (info) {
      const date = new Date(info.geaendert * 1000).toLocaleString("de-DE", {
        dateStyle: "medium",
        timeStyle: "short",
      });
      updateText.textContent = `Neuere Daten verfügbar (Stand ${date}).`;
      updateBox.title = info.pfad;
    }
  } catch (err) {
    console.error("Update-Prüfung fehlgeschlagen:", err);
  }
}

reloadDbState().then(refreshUpdateHint);
// Alle 15 Minuten erneut nachsehen
setInterval(refreshUpdateHint, 15 * 60 * 1000);

const PHASES = { lesen: "Lese Dump", index: "Erstelle Index", kopieren: "Kopiere Datenbank" };

function showProgress(p: ImportProgress) {
  importProgress.hidden = false;
  importProgress.value = p.total ? (p.done / p.total) * 100 : 0;
  antraegeStatusEl.textContent =
    `${PHASES[p.phase]} … ${Math.round(importProgress.value)} %` +
    (p.rows ? ` · ${p.rows.toLocaleString("de-DE")} Anträge` : "");
}

/**
 * Führt `action` aus. Fehlt das Passwort oder ist es falsch, wird danach gefragt und
 * erneut versucht. `undefined` = abgebrochen.
 */
async function withPassword<T>(
  question: string,
  password: string | null,
  action: (password: string | null) => Promise<T>,
): Promise<T | undefined> {
  for (;;) {
    try {
      return await action(password);
    } catch (err) {
      if (!isPasswordError(err)) throw err;
      const entered = await askPassword(
        question,
        err === ERR_PASSWORD_WRONG ? "Das Passwort ist falsch." : undefined,
      );
      if (entered === undefined) return undefined;
      password = entered;
    }
  }
}

/** Gemeinsamer Ablauf für "Daten importieren" und "Jetzt aktualisieren" */
async function runImport(action: () => Promise<AntraegeStatus | undefined>) {
  importBtn.disabled = updateBtn.disabled = true;
  antraegeHintEl.textContent = "";
  try {
    const status = await action();
    await reloadDbState();
    if (status) {
      updateBox.hidden = true;
      antraegeCheck.checked = true;
      antraege.layer.setVisible(true);
      antraege.refresh();
      if (status.ohne_geometrie) {
        antraegeHintEl.textContent =
          `${status.ohne_geometrie.toLocaleString("de-DE")} Datensätze ohne Geometrie wurden nicht übernommen.`;
      }
    }
  } catch (err) {
    console.error(err);
    await reloadDbState();
    antraegeHintEl.textContent = `Import fehlgeschlagen: ${err}`;
  } finally {
    importBtn.disabled = updateBtn.disabled = false;
    importProgress.hidden = true;
  }
}

const DB_QUESTION = "Die Antragsdatenbank ist verschlüsselt. Bitte das Passwort eingeben.";

importBtn.addEventListener("click", () =>
  runImport(async () => {
    const path = await pickFile();
    if (!path) return undefined;

    if (path.toLowerCase().endsWith(".sql")) {
      // Dump: Passwort für die neue, verschlüsselte Datenbank festlegen
      const password = await askNewPassword(dbState?.zustand === "bereit");
      if (password === undefined) return undefined;
      return importFile(path, password, showProgress);
    }
    // Fertige .db: erst mit dem gemerkten Passwort versuchen, sonst fragen
    return withPassword(DB_QUESTION, null, (pw) => importFile(path, pw, showProgress));
  }),
);

updateBtn.addEventListener("click", () =>
  runImport(() => withPassword(DB_QUESTION, null, (pw) => updateAntraege(pw, showProgress))),
);

unlockBtn.addEventListener("click", async () => {
  const status = await withPassword(DB_QUESTION, null, async (pw) => {
    if (pw === null) throw "PASSWORT_NOETIG"; // erst nach Eingabe versuchen
    return unlock(pw);
  }).catch((err) => {
    antraegeHintEl.textContent = `Entsperren fehlgeschlagen: ${err}`;
    return undefined;
  });
  if (!status) return;
  await reloadDbState();
  antraegeCheck.checked = true;
  antraege.layer.setVisible(true);
  antraege.refresh();
  refreshUpdateHint();
});

deleteBtn.addEventListener("click", async () => {
  if (!confirm("Die unverschlüsselten Antragsdaten von diesem PC löschen?")) return;
  try {
    await deleteLocal();
  } catch (err) {
    antraegeHintEl.textContent = String(err);
  }
  antraege.refresh();
  await reloadDbState();
});

forgetBtn.addEventListener("click", async () => {
  if (!confirm("Gemerktes Passwort löschen? Beim nächsten Öffnen muss es neu eingegeben werden.")) return;
  await forgetPassword();
  antraege.refresh();
  await reloadDbState();
});

// ---------- Versionsnummer im Titel ----------
// Kommt aus src-tauri/tauri.conf.json ("version") – nur in der Desktop-App verfügbar
if (isTauri()) {
  getVersion()
    .then((v) => (document.getElementById("app-version")!.textContent = `v${v}`))
    .catch((err) => console.error("Version nicht lesbar:", err));
}

// ---------- Programm-Updates (GitHub Releases) ----------
checkAppUpdate();
