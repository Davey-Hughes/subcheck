// What the page asks of the browser that has no plain Rust call: opening folders, picked or dropped,
// and remembering the ones opened. Chrome and Edge let a page ask for a folder again; the others only
// have the file input's.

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

// The MKV files in `folder`, each [path, File]. What in it cannot be read is left out, as `take` has
// it, and the rest goes on.
async function walk(folder, path, skipped) {
  const inside = [];
  for await (const entry of folder.values()) {
    if (!isHidden(entry.name)) inside.push(take(entry, path, skipped));
  }
  return (await Promise.all(inside)).flat();
}

// The same of `entry`, a file or a folder in the folder at `path`. One that cannot be read is named in
// `skipped`, with nothing of it taken.
async function take(entry, path, skipped) {
  const at = `${path}/${entry.name}`;
  try {
    if (entry.kind === "directory") return await walk(entry, at, skipped);
    return isMkv(entry.name) ? [[at, await entry.getFile()]] : [];
  } catch {
    skipped.push(at);
    return [];
  }
}

const inOrder = (files) => files.sort(([a], [b]) => (a < b ? -1 : 1));

async function filesOf(folder) {
  let found;
  const skipped = [];
  try {
    found = await walk(folder, `/${folder.name}`, skipped);
  } catch {
    throw new Error(
      `The folder ${folder.name} could not be read. It may have been moved, renamed or deleted: ` +
        "use Open… to find it again.",
    );
  }
  return { folders: [folder.name], files: inOrder(found), skipped: skipped.sort() };
}

async function remember(folder) {
  try {
    await records("readwrite", (store) => store.put(folder, folder.name));
  } catch {
    // It has to be picked again next time.
  }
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
  await remember(folder);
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

// Whether what is dragged is for the page to take: files, and not text on its way to a field, nor what
// is over a file input, which takes files itself.
export function dropsHere(event) {
  const over = event.target.closest?.('input[type="file"]:enabled') ?? null;
  return over === null && (event.dataTransfer?.types.includes("Files") ?? false);
}

// A dropped file or folder as every browser gives it, in the shape of the handle that Chrome and Edge
// have for it too.
const asHandle = (entry) => ({
  kind: entry.isDirectory ? "directory" : "file",
  name: entry.name,
  getFile: () => new Promise((resolve, reject) => entry.file(resolve, reject)),
  async *values() {
    const reader = entry.createReader();
    // It gives a part of them at a time, and none once it has given all.
    for (;;) {
      const some = await new Promise((resolve, reject) => reader.readEntries(resolve, reject));
      if (some.length === 0) return;
      yield* some.map(asHandle);
    }
  },
});

const unreadable = async () => {
  throw new Error("there is no more of it than its name");
};

// The dropped `item`, null if it is no file. All is asked of it before the first wait, after which it
// has nothing more to give. One such as a link that leads nowhere has a name alone.
async function dropped(item) {
  const entry = item.webkitGetAsEntry();
  const name = item.getAsFile()?.name;
  // Only the handle can be remembered, but the browser can refuse it for some folders. It is not asked
  // for where nothing is remembered: Chromium ends a page on plain http that does.
  const asked = remembersFolders() ? item.getAsFileSystemHandle?.() : null;
  const handle = await asked?.catch(() => null);
  if (handle) return handle;
  if (entry) return asHandle(entry);
  return name === undefined ? null : { kind: "file", name, getFile: unreadable };
}

const isOpened = (one) => one.kind === "directory" || isMkv(one.name);

const numbered = (name, n) => name.replace(/(\.[^.]*)?$/, (end) => ` (${n})${end}`);

// Firefox gives what is dropped its own name. Chromium, which Chrome, Edge and Brave are made of, does
// not always, and has no sign of its own that is there on every page. So any browser that is not Firefox
// counts as one that may not: that refuses a real name too many at worst, and opens nothing by a wrong
// one.
const keepsNames = () => "mozInnerScreenX" in window;

// The name that two of `all` that is dropped have, of which one is to be opened. Chromium never says so:
// it numbers each further one of a name from 1 on, past the numbers that are taken, and a file that is
// not opened counts as any other. Two real names can look the same.
function nameOfTwo(all) {
  const opened = all.filter(isOpened).map((one) => one.name);
  const twice = opened.find((name, at) => opened.indexOf(name) < at);
  if (twice !== undefined || keepsNames()) return twice;
  const names = all.map((one) => one.name);
  return names.find((name) => {
    const run = [name];
    while (names.includes(numbered(name, run.length))) run.push(numbered(name, run.length));
    return run.length > 1 && run.some((one) => opened.includes(one));
  });
}

// What is dropped, in the same shape as what is picked. As there, a hidden name counts only inside a
// folder. Rejects when two have one name: their files would have one path, by which alone the page
// tells files apart, or a path that they do not have when picked, and their records with it.
export async function filesOfDrop(event) {
  const items = [...event.dataTransfer.items].filter((item) => item.kind === "file");
  const all = (await Promise.all(items.map(dropped))).filter((one) => one !== null);
  const twice = nameOfTwo(all);
  if (twice !== undefined) {
    throw new Error(
      `Nothing was opened: two of what you dropped seem to have one name, ${twice}, and the page ` +
        "could not tell their files apart. Open and scan one, then the other.",
    );
  }
  const folders = all.filter((one) => one.kind === "directory");
  if (remembersFolders()) await Promise.all(folders.map(remember));
  const skipped = [];
  const files = (await Promise.all(all.map((one) => take(one, "", skipped)))).flat();
  return {
    folders: folders.map((one) => one.name).filter((name) => !skipped.includes(`/${name}`)),
    files: inOrder(files),
    skipped: skipped.sort(),
  };
}

// Asks the browser not to clear the records away when the disk is short of space.
export function keepRecords() {
  navigator.storage?.persist?.().catch(() => {});
}

// The callback includes the revision transaction as well as the localStorage access.
export async function withSettingsLock(action) {
  await navigator.locks.request("subcheck-settings", { mode: "exclusive" }, action);
}

export function settingsToken() {
  return crypto.randomUUID();
}

// The settings coordinator stores only the expected revision, never the settings.
function settingsRevision(mode, act) {
  return new Promise((resolve, reject) => {
    const opening = indexedDB.open("subcheck-settings", 1);
    let blocked = false;
    opening.onupgradeneeded = () => opening.result.createObjectStore("revision");
    opening.onblocked = () => {
      blocked = true;
      reject(new Error("Settings coordination is blocked."));
    };
    opening.onerror = () => reject(opening.error);
    opening.onsuccess = () => {
      const db = opening.result;
      if (blocked) {
        db.close();
        return;
      }
      const failed = (error) => {
        db.close();
        reject(error);
      };
      try {
        const change = db.transaction("revision", mode, { durability: "strict" });
        const request = act(change.objectStore("revision"));
        change.oncomplete = () => {
          db.close();
          resolve(request.result);
        };
        change.onabort = () => failed(change.error ?? request.error);
      } catch (error) {
        failed(error);
      }
    };
  });
}

export async function readSettingsRevision() {
  return (await settingsRevision("readonly", (store) => store.get("current"))) ?? null;
}

export async function writeSettingsRevision(revision) {
  await settingsRevision("readwrite", (store) =>
    revision === undefined ? store.delete("current") : store.put(revision, "current"),
  );
}

// The deadline bounds the lock hold; waking up is never evidence that storage is fresh.
export function waitForSettingsStorage() {
  return new Promise((resolve) => {
    const done = () => {
      clearTimeout(deadline);
      window.removeEventListener("storage", changed, true);
      resolve();
    };
    const changed = (event) => {
      if (event.key === null || event.key === "subcheck-settings") done();
    };
    const deadline = setTimeout(done, 200);
    window.addEventListener("storage", changed, true);
  });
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
    (at !== null && /^(INPUT|TEXTAREA)$/.test(at.tagName))
  );
}

// Whether a button or a summary has the focus, which Enter then presses.
export function isOnButton() {
  return document.activeElement?.matches("button, summary") ?? false;
}

let findingPress;
let findingReplay;

export function cancelFindingPress() {
  findingPress?.();
  findingReplay?.();
}

function selectionIn(list) {
  const selection = getSelection();
  if (selection?.isCollapsed !== false || !list.contains(selection.anchorNode)) return;
  return [selection.anchorNode, selection.anchorOffset, selection.focusNode, selection.focusOffset];
}

function replayFindingClick(current) {
  const replay = new AbortController();
  const options = { capture: true, signal: replay.signal };
  const cancel = () => {
    replay.abort();
    clearTimeout(timer);
    findingReplay = undefined;
  };
  const finish = () => {
    cancel();
    current()?.click();
  };
  const timer = setTimeout(finish, 0);
  findingReplay = cancel;
  window.addEventListener("click", (click) => {
    // A keyboard or scripted click is not the browser's click for this press.
    if (click.isTrusted && click.detail > 0 && current()?.contains(click.target)) cancel();
  }, options);
  // Dispatch the accepted click before a new gesture or key action can change the findings.
  window.addEventListener("pointerdown", finish, options);
  window.addEventListener("keydown", finish, options);
}

function findingAt(list, target) {
  const row = target?.closest("li.finding");
  if (row?.parentElement !== list) return;
  const fold = target.closest("button.fold");
  // The row key changes as episodes join it. Keep the kind and the finding IDs from id_of.
  const [kind, ...ids] = row.id.split("-");
  return { row, fold, kind, ids };
}

function replacementControl(list, released, ids) {
  if (!list.isConnected) return;
  const controls = [];
  for (const row of list.children) {
    const [kind, ...now] = row.id.split("-");
    if (kind !== released.kind || !ids.some((id) => now.includes(id))) continue;
    const control = released.fold ? row.querySelector("button.fold") : row;
    if (row.id === released.row.id) return control;
    if (control) controls.push(control);
  }
  // A split may leave more than one group with a surviving ID. The release chose neither.
  if (controls.length === 1) return controls[0];
}

// A browser cannot always click a row that was removed between down and up. Keep native clicks
// first; only fill in for a detached row whose finding and control are still under the pointer.
export function watchFindings(list) {
  list.addEventListener("pointerdown", (down) => {
    const macMenu = (event) => event.ctrlKey && navigator.platform.startsWith("Mac");
    if (!down.isTrusted || down.pointerType !== "mouse" ||
        down.button !== 0 || down.buttons !== 1 || macMenu(down)) return;
    const before = findingAt(list, down.target);
    if (!before) return;
    const selected = selectionIn(list);

    const press = new AbortController();
    const stop = () => {
      press.abort();
      findingPress = undefined;
    };
    findingPress = stop;
    const { signal } = press;
    const options = { capture: true, signal };
    const samePointer = (event) => event.pointerId === down.pointerId;
    const dragged = (event) =>
      Math.hypot(event.clientX - down.clientX, event.clientY - down.clientY) > 4;

    // These listeners also see a release or movement outside the list.
    window.addEventListener("pointerdown", stop, options);
    window.addEventListener("pointermove", (move) => {
      if (samePointer(move) && (move.buttons !== 1 || dragged(move))) stop();
    }, options);
    window.addEventListener("pointercancel", (event) => {
      if (samePointer(event)) stop();
    }, options);
    window.addEventListener("blur", stop, { signal });
    window.addEventListener("dragstart", stop, options);
    window.addEventListener("contextmenu", stop, options);
    window.addEventListener("keydown", (event) => {
      if (event.key === "Escape") stop();
    }, options);
    window.addEventListener("pointerup", (up) => {
      if (!up.isTrusted || !samePointer(up)) return;
      stop();
      if (up.button !== 0 || up.buttons !== 0 || macMenu(up) || dragged(up) ||
          before.row.isConnected || selectionIn(list)?.some((point, i) => point !== selected?.[i])) return;
      const after = findingAt(list, document.elementFromPoint(up.clientX, up.clientY));
      const ids = before.ids.filter((id) => after?.ids.includes(id));
      if (!after || before.kind !== after.kind || Boolean(before.fold) !== Boolean(after.fold) || !ids.length) return;
      const control = after.fold ?? after.row;
      replayFindingClick(() => control.isConnected ? control : replacementControl(list, after, ids));
    }, options);
  });
}

// Scrolls the list `id` to the entry that is selected or current, once the page has marked it.
export function showMarked(id) {
  requestAnimationFrame(() => {
    const marked = `:is([aria-selected="true"], [aria-current="true"])`;
    document.querySelector(`#${id} ${marked}`)?.scrollIntoView({ block: "nearest" });
  });
}

export function focus(id) {
  document.getElementById(id)?.focus();
}

// The same, with nothing scrolled to it.
export function focusInPlace(id) {
  document.getElementById(id)?.focus({ preventScroll: true });
}

// The same, with its box scrolled to it only where none of it is in sight: the focus would be lost there.
export function focusInSight(id) {
  focusInPlace(id);
  const it = document.getElementById(id);
  if (!it) return;
  const at = it.getBoundingClientRect();
  const around = it.closest("dialog")?.getBoundingClientRect();
  if (around && (at.bottom <= around.top || at.top >= around.bottom)) it.scrollIntoView({ block: "nearest" });
}

// Gives the focus to the field `id` over the list `list`: as the list `opens`, unless the field has it;
// once it is open, only from one of its entries, and with nothing scrolled, or the list would move under
// the mouse. Given to a field that has it, it would bring back a phone's keyboard that was put away.
export function focusField(id, list, opens) {
  const field = document.getElementById(id);
  const at = document.activeElement;
  const takes = opens ? at !== field : document.getElementById(list).contains(at);
  if (takes) field.focus({ preventScroll: !opens });
}

// Gives the focus to the entry of the dropdown `id` that `key` goes to: the first or the last, or the one
// after or before that which has it; for a letter, the next that starts with it, if one does.
export function focusEntry(id, key) {
  const entries = [...document.querySelectorAll(`#${id} .pick`)];
  const held = entries.indexOf(document.activeElement);
  // A key can come before a list that has just opened has the focus.
  const isChosen = (entry) => entry.getAttribute("aria-selected") === "true";
  const at = held < 0 ? entries.findIndex(isChosen) : held;
  const after = [...entries.slice(at + 1), ...entries.slice(0, at + 1)];
  const starts = (entry) => entry.textContent.toLowerCase().startsWith(key.toLowerCase());
  const to = { Home: 0, End: -1, ArrowDown: at + 1, ArrowUp: Math.max(at, 0) - 1 }[key];
  const next = to === undefined ? after.find(starts) : entries.at(to % entries.length);
  next?.focus();
}

// Scrolls the box to the list `id` that has just opened in it, by the least that shows it: by nothing
// where it is in sight. The group the list is in shows what an entry does, so that is to be too.
export function showList(id) {
  const list = document.getElementById(id);
  // Its box can be gone by now.
  if (!list) return;
  list.closest("fieldset")?.scrollIntoView({ block: "nearest" });
  list.scrollIntoView({ block: "nearest" });
}

// Gives the focus to the entry of the list `id` that is chosen, unless a key pressed since it opened has
// gone to one already.
export function focusChosen(id) {
  const list = document.getElementById(id);
  if (!list?.contains(document.activeElement)) list?.querySelector('[aria-selected="true"]')?.focus();
}
