import { invoke } from "@tauri-apps/api/core";
import { onLanguageChanged, setText } from "./i18n";
import { compareVersions, type StableRelease } from "./wsl-updates";

interface AppRelease {
  installed: string;
  latest: StableRelease;
}

export function initializeAppUpdates(options: {
  native: boolean;
  onAvailabilityChange: (available: boolean) => void;
  error: (error: unknown) => void;
}): { check: () => Promise<void> } {
  const panel = document.getElementById("dootty-updates")!;
  const version = document.getElementById("dootty-latest-version")!;
  const status = document.getElementById("dootty-update-status")!;
  const retry = document.querySelector<HTMLButtonElement>("#dootty-check-updates")!;
  const notes = document.querySelector<HTMLButtonElement>("#dootty-release-notes")!;
  let result: AppRelease | undefined;
  let checking = false;
  let failed = false;

  function render(): void {
    const order = result ? compareVersions(result.installed, result.latest.version) : null;
    options.onAvailabilityChange(order === -1);
    version.textContent = result?.latest.version ?? "—";
    setText(status, checking ? "updates.checking" : failed ? "updates.cannotCompare"
      : order === -1 ? "updates.updateAvailable" : order === 0 ? "updates.upToDate"
      : order === 1 ? "updates.newerInstalled" : "updates.unchecked");
    retry.disabled = checking;
    notes.hidden = !result;
  }

  async function check(): Promise<void> {
    if (!options.native || checking) return;
    checking = true;
    render();
    try {
      const current = await invoke<AppRelease>("dootty_latest_release");
      if (compareVersions(current.installed, current.latest.version) === null) {
        throw new Error("Unrecognized DooTTY version");
      }
      result = current;
      failed = false;
    } catch {
      failed = true;
    } finally {
      checking = false;
      render();
    }
  }

  panel.hidden = !options.native;
  retry.onclick = () => { void check(); };
  notes.onclick = () => {
    if (result) void invoke("open_external_url", { url: result.latest.url }).catch(options.error);
  };
  onLanguageChanged(render);
  render();
  return { check };
}
