// What the page asks of the browser that has no plain Rust call: opening folders, and remembering
// the ones opened. Chrome and Edge let a page ask for a folder again; the others only have the
// file input's.

const DATABASE = "subcheck-folders";
const STORE = "folders";

function records(mode, act) {
  return new Promise((resolve, reject) => {
    const opening = indexedDB.open(DATABASE, 1);
    opening.onupgradeneeded = () => opening.result.createObjectStore(STORE);
    opening.onerror = () => reject(opening.error);
    opening.onsuccess = () => {
      const db = opening.result;
      const failed = (error) => {
        db.close();
        reject(error);
      };
      // Nobody hears what is thrown in here, and the promise would wait for good.
      try {
        const change = db.transaction(STORE, mode);
        const request = act(change.objectStore(STORE));
        change.oncomplete = () => {
          db.close();
          resolve(request.result);
        };
        // An error aborts it, and so does a full disk, with no error event of its own.
        change.onabort = () => failed(change.error ?? request.error);
      } catch (error) {
        failed(error);
      }
    };
  });
}

export function remembersFolders() {
  return "showDirectoryPicker" in window;
}

// The folders opened before, by name.
export async function folderNames() {
  if (!remembersFolders()) return [];
  try {
    return await records("readonly", (store) => store.getAllKeys());
  } catch {
    return [];
  }
}

// Rejects when they stay.
export async function forgetFolders() {
  if (remembersFolders()) await records("readwrite", (store) => store.clear());
}

const isMkv = (name) => name.toLowerCase().endsWith(".mkv");

// A scan of a folder skips these, such as a bin or what macOS leaves beside each file. A scan with
// a file left out names the others one by one, and would take them.
const isHidden = (name) => name.startsWith(".");

// The MKV files in `folder`, each [path, File]. A file or a folder in it that cannot be read is named
// in `skipped`, with nothing of that folder taken, and the rest goes on.
async function walk(folder, path, skipped) {
  const inside = [];
  const reading = (at, work) =>
    inside.push(
      work.catch(() => {
        skipped.push(at);
        return [];
      }),
    );
  for await (const entry of folder.values()) {
    const at = `${path}/${entry.name}`;
    if (isHidden(entry.name)) continue;
    if (entry.kind === "directory") reading(at, walk(entry, at, skipped));
    else if (isMkv(entry.name)) reading(at, entry.getFile().then((file) => [[at, file]]));
  }
  return (await Promise.all(inside)).flat();
}

async function filesOf(folder) {
  let found;
  const skipped = [];
  try {
    found = await walk(folder, `/${folder.name}`, skipped);
  } catch {
    throw new Error(
      `The folder ${folder.name} could not be read. It may have been moved, renamed or deleted: ` +
        "open it with Open folder.",
    );
  }
  found.sort(([a], [b]) => (a < b ? -1 : 1));
  return { folders: [folder.name], files: found, skipped: skipped.sort() };
}

// Asks for a folder. What is in it: `files`, its MKV files, each [path, File]; `skipped`, the paths
// that could not be read; and `folders`, its name. Null when the person asks for none.
export async function pickFolder() {
  let folder;
  try {
    folder = await window.showDirectoryPicker({ id: "videos" });
  } catch (error) {
    if (error.name === "AbortError") return null;
    throw error;
  }
  try {
    await records("readwrite", (store) => store.put(folder, folder.name));
  } catch {
    // It has to be picked again next time.
  }
  return filesOf(folder);
}

// The files of a folder opened before, once the browser has asked the person again.
export async function reopenFolder(name) {
  const folder = await records("readonly", (store) => store.get(name));
  if (!folder || (await folder.requestPermission({ mode: "read" })) !== "granted") return null;
  return filesOf(folder);
}

// What a file input gives, in the same shape.
export function filesOfInput(input) {
  const chosen = [...input.files];
  const files = chosen
    .filter((file) => isMkv(file.name))
    .filter((file) => !file.webkitRelativePath.split("/").slice(1).some(isHidden))
    .map((file) => [`/${file.webkitRelativePath || file.name}`, file]);
  const inFolders = chosen.filter((file) => file.webkitRelativePath);
  const folders = [...new Set(inFolders.map((file) => file.webkitRelativePath.split("/")[0]))];
  // The same choice made again is to be heard again.
  input.value = "";
  return { folders, files, skipped: [] };
}

// Asks the browser not to clear the records away when the disk is short of space.
export function keepRecords() {
  navigator.storage?.persist?.().catch(() => {});
}

export function save(name, bytes) {
  const url = URL.createObjectURL(new Blob([bytes]));
  const link = document.createElement("a");
  link.href = url;
  link.download = name;
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
}

export function copy(text) {
  return navigator.clipboard.writeText(text);
}

// Whether a key pressed now is for something being typed in, or for an open dialog.
export function isTyping() {
  const at = document.activeElement;
  return (
    document.querySelector("dialog[open]") !== null ||
    (at !== null && /^(INPUT|TEXTAREA|SELECT)$/.test(at.tagName))
  );
}

// Whether a button has the focus, which Enter then presses.
export function isOnButton() {
  return document.activeElement instanceof HTMLButtonElement;
}

// Scrolls to the selected line, once the page has marked it.
export function showSelected() {
  requestAnimationFrame(() => {
    document.querySelector('.rows [aria-selected="true"]')?.scrollIntoView({ block: "nearest" });
  });
}

export function focus(id) {
  document.getElementById(id)?.focus();
}
