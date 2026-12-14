import { Channel, invoke } from "@tauri-apps/api/core";
import { currentLanguage, onLanguageChanged, setText, t } from "./i18n";
import { refreshSelect } from "./select";
import { formatBytes, type Distribution } from "./settings";

interface Entry {
  name: string;
  bytes: number;
  directory: boolean;
  navigable: boolean;
}

interface Usage {
  bytes: number;
  entries: Entry[];
  entryCount: number;
  partial: boolean;
  vhdAllocatedBytes: number | null;
}

const element = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;
const pageSize = 80;

export function initializeDiskUsage(options: {
  native: boolean;
  distributions: () => Distribution[];
  refreshDistributions: () => Promise<void>;
}): { visit: (preferred: string) => void } {
  const pane = element("disk-pane");
  const select = element<HTMLSelectElement>("disk-distribution");
  const scan = element<HTMLButtonElement>("disk-scan");
  const explorer = element<HTMLButtonElement>("disk-explorer");
  const content = element("disk-content");
  const state = element("disk-state");
  const progressBar = element("disk-progress");
  const explorerError = element("disk-explorer-error");
  let directory = "/";
  let usage: Usage | undefined;
  let visible = pageSize;
  let busy = false;

  function setBusy(value: boolean): void {
    busy = value;
    select.disabled = value || select.options.length === 0;
    scan.disabled = value || !select.value;
    refreshSelect(select.id);
  }

  function reset(): void {
    directory = "/";
    usage = undefined;
    content.hidden = true;
    explorerError.hidden = true;
  }

  function childPath(entry: Entry): string {
    return directory === "/" ? "/" + entry.name : directory + "/" + entry.name;
  }

  function button(label: string, action: () => void): HTMLButtonElement {
    const control = document.createElement("button");
    control.type = "button";
    control.textContent = label;
    control.onclick = action;
    return control;
  }

  function renderPath(): void {
    const path = element("disk-path");
    const parts = directory === "/" ? [] : directory.slice(1).split("/");
    const crumbs = ["/", ...parts];
    path.replaceChildren(...crumbs.map((name, index) => {
      if (index < crumbs.length - 1) {
        const parent = "/" + parts.slice(0, index).join("/");
        return button(name, () => { void analyze(parent); });
      }
      const current = document.createElement("span");
      current.textContent = name;
      current.setAttribute("aria-current", "location");
      return current;
    }));
  }

  function renderMap(result: Usage): void {
    const map = element("disk-map");
    const entries = result.entries.slice(0, 8).filter(entry => entry.bytes >= result.bytes * 0.045);
    map.hidden = !result.bytes || !entries.length;
    const blocks = entries.map(entry => {
      const block = entry.navigable
        ? button(entry.name, () => { void analyze(childPath(entry)); })
        : document.createElement("span");
      block.textContent = entry.name;
      block.title = `${entry.name} · ${formatBytes(entry.bytes)}`;
      block.style.flexGrow = String(entry.bytes);
      return block;
    });
    const rest = result.bytes - entries.reduce((sum, entry) => sum + entry.bytes, 0);
    map.replaceChildren(...blocks);
    if (rest > 0) {
      const other = document.createElement("span");
      other.className = "disk-map-other";
      other.style.flexGrow = String(rest);
      other.textContent = t("tools.other");
      other.title = `${other.textContent} · ${formatBytes(rest)}`;
      map.append(other);
    }
  }

  function renderEntries(result: Usage): void {
    const list = element("disk-entries");
    const percent = new Intl.NumberFormat(currentLanguage(), { style: "percent", maximumFractionDigits: 1 });
    list.replaceChildren(...result.entries.slice(0, visible).map(entry => {
      const row = document.createElement("li");
      const name = entry.navigable
        ? button(entry.name, () => { void analyze(childPath(entry)); })
        : document.createElement("span");
      name.classList.add("disk-entry-name", entry.directory ? "disk-directory" : "disk-file");
      name.textContent = entry.name;
      name.title = entry.name;
      const size = document.createElement("span");
      size.textContent = formatBytes(entry.bytes);
      const share = document.createElement("span");
      share.className = "disk-entry-share";
      share.textContent = percent.format(result.bytes ? entry.bytes / result.bytes : 0);
      row.append(name, size, share);
      return row;
    }));
    element("disk-more").hidden = visible >= result.entries.length;
    const limited = element("disk-limited");
    limited.hidden = result.entries.length >= result.entryCount;
    setText(limited, "tools.limited", {
      kept: result.entries.length.toLocaleString(currentLanguage()),
      total: result.entryCount.toLocaleString(currentLanguage()),
    });
  }

  function render(): void {
    if (!usage) return;
    element("disk-vhd-bytes").textContent = formatBytes(usage.vhdAllocatedBytes);
    element("disk-folder-bytes").textContent = formatBytes(usage.bytes);
    renderPath();
    renderMap(usage);
    renderEntries(usage);
    content.hidden = false;
  }

  async function analyze(target: string, refresh = false): Promise<void> {
    if (busy || !select.value) return;
    setBusy(true);
    explorerError.hidden = true;
    let active = true;
    const progress = new Channel<number>(examined => {
      if (!active) return;
      if (progressBar.hidden && !pane.hidden) state.focus();
      progressBar.hidden = false;
      setText(state, "tools.scanning", { path: target, count: examined.toLocaleString(currentLanguage()) });
    });
    try {
      usage = await invoke<Usage>("wsl_disk_usage", { distribution: select.value, directory: target, refresh, progress });
      const focusedEntry = content.contains(document.activeElement);
      directory = target;
      visible = pageSize;
      render();
      setText(state, usage.partial ? "tools.partial" : usage.entries.length ? "tools.ready" : "tools.empty");
      if (!pane.hidden && focusedEntry) {
        const current = element("disk-path").querySelector<HTMLElement>("[aria-current]");
        if (current) {
          current.tabIndex = -1;
          current.focus();
        }
      }
    } catch (error) {
      content.hidden = !usage;
      setText(state, "tools.scanError", { error: String(error) });
    } finally {
      active = false;
      progressBar.hidden = true;
      setBusy(false);
    }
  }

  async function loadDistributions(preferred: string): Promise<void> {
    if (busy) return;
    if (!options.native) {
      setText(state, "tools.unavailable");
      return;
    }
    const selected = select.value;
    if (!usage) setText(state, "tools.loading");
    setBusy(true);
    try {
      await options.refreshDistributions();
      const names = options.distributions().filter(distro => distro.version === 2).map(distro => distro.name);
      if (names.includes(preferred)) names.unshift(...names.splice(names.indexOf(preferred), 1));
      select.replaceChildren(...names.map(name => new Option(name, name)));
      if (names.length > 1) select.add(new Option(t("tools.choose"), ""), 0);
      select.value = names.includes(selected) ? selected : names.length === 1 ? names[0] : "";
      if (select.value !== selected) reset();
      if (!usage) setText(state, names.length ? "tools.start" : "tools.noDistributions");
    } catch (error) {
      setText(state, "tools.scanError", { error: String(error) });
    } finally {
      setBusy(false);
    }
    if (!usage && select.value) await analyze("/");
  }

  select.onchange = () => {
    reset();
    if (select.value) void analyze("/");
    else setText(state, "tools.start");
  };
  scan.onclick = () => { void analyze(directory, true); };
  explorer.onclick = async () => {
    const target = directory;
    const distribution = select.value;
    explorer.disabled = true;
    explorerError.hidden = true;
    try {
      await invoke("open_wsl_disk_folder", { distribution, directory: target });
    } catch (error) {
      if (target === directory && distribution === select.value) {
        setText(explorerError, "tools.openError", { error: String(error) });
        explorerError.hidden = false;
      }
    } finally {
      explorer.disabled = false;
    }
  };
  element("disk-more").onclick = () => {
    if (!usage) return;
    visible += pageSize;
    renderEntries(usage);
  };
  onLanguageChanged(() => {
    const prompt = [...select.options].find(option => option.value === "");
    if (prompt) prompt.textContent = t("tools.choose");
    render();
  });
  return { visit: preferred => { void loadDistributions(preferred); } };
}
