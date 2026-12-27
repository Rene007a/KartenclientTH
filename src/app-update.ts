// Automatische Programm-Updates über GitHub Releases.
//
// Tauri lädt https://github.com/Rene007a/KartenclientTH/releases/latest/download/latest.json,
// vergleicht die Version und prüft die Signatur des Setups mit dem öffentlichen Schlüssel
// aus tauri.conf.json. Nur von uns signierte Setups werden installiert.

import { isTauri } from "@tauri-apps/api/core";
import { relaunch } from "@tauri-apps/plugin-process";
import { check, type Update } from "@tauri-apps/plugin-updater";

const box = document.getElementById("app-update")!;
const text = document.getElementById("app-update-text")!;
const btn = document.getElementById("app-update-btn") as HTMLButtonElement;

let pending: Update | null = null;

export async function checkAppUpdate() {
  // Im Entwicklungsmodus (npm run tauri dev) nicht prüfen
  if (!isTauri() || import.meta.env.DEV) return;
  try {
    pending = await check();
  } catch (err) {
    // Kein Internet o. Ä. – kein Grund, den Nutzer zu stören
    console.warn("Update-Prüfung fehlgeschlagen:", err);
    return;
  }
  if (!pending) return;
  text.textContent = `Version ${pending.version} ist verfügbar.`;
  box.title = pending.body ?? "";
  box.hidden = false;
}

btn.addEventListener("click", async () => {
  if (!pending) return;
  btn.disabled = true;
  let total = 0;
  let done = 0;
  try {
    await pending.downloadAndInstall((e) => {
      if (e.event === "Started") total = e.data.contentLength ?? 0;
      if (e.event === "Progress") {
        done += e.data.chunkLength;
        text.textContent = total
          ? `Lade Update … ${Math.round((done / total) * 100)} %`
          : `Lade Update … ${(done / 1e6).toFixed(1)} MB`;
      }
      if (e.event === "Finished") text.textContent = "Installiere …";
    });
    // Unter Windows beendet das Setup das Programm meist selbst; sonst neu starten
    await relaunch();
  } catch (err) {
    console.error(err);
    text.textContent = `Update fehlgeschlagen: ${err}`;
    btn.disabled = false;
  }
});
