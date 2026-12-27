// What the worker asks of the browser that has no plain Rust call.

// The database's storage takes one tab at a time. The lock is held for as long as the worker runs:
// the browser takes it back when the tab closes.
export function onlyTab() {
  if (!navigator.locks) return Promise.resolve(true);
  return new Promise((resolve) => {
    navigator.locks
      .request("subcheck-database", { ifAvailable: true }, (lock) => {
        resolve(lock !== null);
        return lock && new Promise(() => {});
      })
      .catch(() => resolve(true));
  });
}

// Whether the browser keeps files for a page. Some have the calls and refuse them in a private
// window, or where no site may keep data: with a SecurityError or a NotAllowedError, or Safari with
// an UnknownError from the first call, which from a later one can mean anything. Any other failure is
// thrown, as of a full disk or a file still held: the records may be there, and an empty database in
// their place would look as if they were gone.
export async function keepsFiles() {
  const calls = globalThis.FileSystemFileHandle?.prototype;
  if (!navigator.storage?.getDirectory || !calls?.createSyncAccessHandle) return false;
  let root;
  try {
    root = await navigator.storage.getDirectory();
    const file = await root.getFileHandle("subcheck-probe", { create: true });
    const access = await file.createSyncAccessHandle();
    access.close();
  } catch (error) {
    const refusals = ["SecurityError", "NotAllowedError"];
    if (!root) refusals.push("UnknownError");
    if (refusals.includes(error.name)) return false;
    throw error;
  }
  // The storage has worked by now, and an empty file left in it does no harm.
  await root.removeEntry("subcheck-probe").catch(() => {});
  return true;
}

// A message to itself goes behind those that wait already, which a promise would go ahead of.
const waiting = [];
const channel = new MessageChannel();
channel.port1.onmessage = () => waiting.shift()?.();

export function nextTurn() {
  return new Promise((resolve) => {
    waiting.push(resolve);
    channel.port2.postMessage(0);
  });
}
