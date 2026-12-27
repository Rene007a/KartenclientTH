// Passwortabfrage für die verschlüsselten Antragsdaten (HTML-<dialog> in index.html)

import { MIN_PASSWORD_LEN } from "./antraege";

const dialog = document.getElementById("pw-dialog") as HTMLDialogElement;
const form = document.getElementById("pw-form") as HTMLFormElement;
const titleEl = document.getElementById("pw-title")!;
const textEl = document.getElementById("pw-text")!;
const pw1 = document.getElementById("pw-1") as HTMLInputElement;
const pw2 = document.getElementById("pw-2") as HTMLInputElement;
const pw2Row = document.getElementById("pw-2-row")!;
const keep = document.getElementById("pw-keep") as HTMLInputElement;
const keepRow = document.getElementById("pw-keep-row")!;
const errorEl = document.getElementById("pw-error")!;
const cancelBtn = document.getElementById("pw-cancel") as HTMLButtonElement;

/** Wird beim Schließen aufgerufen (OK oder Abbrechen) */
let finish: ((value: string | null | undefined) => void) | null = null;
/** true = neues Passwort festlegen (zweimal eingeben) */
let creating = false;

function close(value: string | null | undefined) {
  finish?.(value);
  finish = null;
  pw1.value = pw2.value = ""; // Passwort nicht im Formular stehen lassen
  dialog.close();
}

keep.addEventListener("change", () => {
  pw1.disabled = pw2.disabled = keep.checked;
  errorEl.textContent = "";
});

form.addEventListener("submit", (e) => {
  e.preventDefault();
  if (creating && keep.checked) return close(null);
  if (creating) {
    if (pw1.value.length < MIN_PASSWORD_LEN) {
      errorEl.textContent = `Das Passwort muss mindestens ${MIN_PASSWORD_LEN} Zeichen lang sein.`;
      return;
    }
    if (pw1.value !== pw2.value) {
      errorEl.textContent = "Die beiden Eingaben stimmen nicht überein.";
      return;
    }
  } else if (!pw1.value) {
    errorEl.textContent = "Bitte das Passwort eingeben.";
    return;
  }
  close(pw1.value);
});

cancelBtn.addEventListener("click", () => close(undefined));
// Esc-Taste
dialog.addEventListener("cancel", (e) => {
  e.preventDefault();
  close(undefined);
});

function open(opts: { title: string; text: string; creating: boolean; canKeep: boolean; error?: string }) {
  creating = opts.creating;
  titleEl.textContent = opts.title;
  textEl.textContent = opts.text;
  pw2Row.hidden = !opts.creating;
  keepRow.hidden = !opts.canKeep;
  keep.checked = opts.canKeep; // Standard: bisheriges Passwort weiter verwenden
  pw1.disabled = pw2.disabled = keep.checked;
  pw1.autocomplete = opts.creating ? "new-password" : "current-password";
  errorEl.textContent = opts.error ?? "";
  dialog.showModal();
  if (!pw1.disabled) pw1.focus();
  return new Promise<string | null | undefined>((resolve) => (finish = resolve));
}

/**
 * Passwort für einen Dump-Import festlegen.
 * Ergebnis: neues Passwort, `null` = bisheriges beibehalten, `undefined` = abgebrochen
 */
export function askNewPassword(canKeep: boolean) {
  return open({
    title: "Passwort für die Antragsdaten",
    text:
      "Die Daten werden mit diesem Passwort verschlüsselt. Es wird auf diesem PC gemerkt. " +
      "Andere Nutzer brauchen es, um die Datenbank zu öffnen – getrennt weitergeben, nicht zusammen mit der Datei!",
    creating: true,
    canKeep,
  });
}

/** Passwort einer vorhandenen Datenbank abfragen. `undefined` = abgebrochen */
export async function askPassword(text: string, error?: string) {
  const pw = await open({ title: "Passwort eingeben", text, creating: false, canKeep: false, error });
  return pw ?? undefined;
}
