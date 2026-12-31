// What the page asks before it replaces anything, what it says when something goes wrong, and that
// it can be read and used without a mouse or colour.
import { execFileSync } from "node:child_process";
import { mkdirSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { join } from "node:path";
import { expect, type Page } from "@playwright/test";
import {
  choose,
  contrast,
  episode,
  FakeServer,
  fakeLlm,
  fixture,
  folder,
  open,
  opener,
  pick,
  program,
  review,
  rows,
  saveSettings,
  scanned,
  side,
  test,
  useServer,
  visit,
} from "./helpers.js";

let llm: FakeServer;
test.beforeEach(async ({ page }) => {
  llm = await FakeServer.start();
  await visit(page);
  await useServer(page, llm.url);
});
test.afterEach(() => llm.stop());

const button = (page: Page, name: string | RegExp) =>
  page.getByRole("button", { name, exact: typeof name === "string" });
const status = (page: Page) => page.locator("footer").getByRole("status");
const wording = (page: Page) => page.getByRole("textbox", { name: "Your wording" });

async function export_(page: Page, to: string) {
  await button(page, "Records").click();
  const saving = page.waitForEvent("download");
  await button(page, "Export").click();
  await (await saving).saveAs(to);
}

async function import_(page: Page, from: string) {
  await button(page, "Records").click();
  await page.locator("#import").setInputFiles(from);
}

async function erase(page: Page) {
  await button(page, "Records").click();
  await button(page, "Erase Everything").click();
  await button(page, "Erase It All").click();
}

/** Decides every row of the list by `key`, each a finding of `files` files. */
async function decideAll(page: Page, key: "a" | "r", files = 1) {
  const all = await rows(page).count();
  const tab = button(page, key === "a" ? /^Accepted/ : /^Rejected/);
  await rows(page).first().click();
  for (let n = 1; n <= all; n += 1) {
    await page.keyboard.press(key);
    await expect(tab).toHaveText(new RegExp(` ${n * files}$`));
  }
  return all * files;
}

/** Has `showDirectoryPicker` give a folder of the page's private storage, Show, with E01.mkv. */
async function pickable(page: Page) {
  await page.evaluate(async (bytes) => {
    const root = await navigator.storage.getDirectory();
    const show = await root.getDirectoryHandle("Show", { create: true });
    const out = await (await show.getFileHandle("E01.mkv", { create: true })).createWritable();
    await out.write(new Uint8Array(bytes));
    await out.close();
    Object.assign(window, { showDirectoryPicker: async () => show });
  }, [...fixture("typos.mkv")]);
}

/**
 * Has Folder… be given the folder `name`, with a copy of `from`, from a disk that
 * takes until `arrive` to list it.
 */
async function openSlowly(page: Page, name: string, from: string, filename = "E01.mkv") {
  await page.evaluate(
    ([name, bytes, filename]) => {
      let listed = () => {};
      const arrived = new Promise<void>((done) => {
        listed = done;
      });
      const file = {
        kind: "file",
        name: filename,
        getFile: async () => new File([new Uint8Array(bytes)], filename),
      };
      const show = {
        kind: "directory",
        name,
        values: async function* () {
          await arrived;
          yield file;
        },
      };
      Object.assign(window, { showDirectoryPicker: async () => show, listed });
    },
    [name, [...fixture(from)], filename] as const,
  );
  await choose(page, "Folder…");
  return {
    arrive: () => page.evaluate(() => (window as unknown as { listed(): void }).listed()),
  };
}

/** Presses `key`, Tab one way or the other, until the button `name` has the focus. */
async function tabTo(page: Page, name: string, key = "Tab") {
  for (let i = 0; i < 40; i += 1) {
    await page.keyboard.press(key);
    const at = await page.evaluate(() => document.activeElement?.textContent?.trim());
    if (at === name) return;
  }
  throw new Error(`Tab does not reach ${name}`);
}

/** Two shows' folders of one name: the first scanned, with both its findings accepted. */
async function twoShows(page: Page, under: string) {
  const first = folder(join(under, "A"), "Season 1", { "E01.mkv": "typos.mkv" });
  const second = folder(join(under, "B"), "Season 1", { "E01.mkv": "srt.mkv", "E02.mkv": "srt.mkv" });
  await scanned(page, first, 1, 2);
  await page.keyboard.press("a");
  await expect(button(page, /^Accepted/)).toContainText("1");
  await page.keyboard.press("a");
  await expect(button(page, /^Accepted/)).toContainText("2");
  return { first, second };
}

test("a scan asks before it replaces the decisions on another file", async ({ page }, info) => {
  const { first, second } = await twoShows(page, info.outputPath());
  await open(page, second, 2);
  const asked = llm.chats;
  await button(page, "Scan 2 Files").click();
  const box = page.getByRole("dialog");
  await expect(box).toContainText("Season 1");
  await expect(box).toContainText("2 decisions");
  await expect(box).toHaveAccessibleDescription(/not the same.*Season 1: 2 decisions, on 1 file/);
  await expect(box).toContainText("another show");
  await expect(box).toContainText("changed");
  const saving = page.waitForEvent("download");
  await button(page, "Export My Records").click();
  const records = info.outputPath("records.db");
  expect((await saving).suggestedFilename()).toMatch(/\.db$/);
  await (await saving).saveAs(records);
  await expect(box.getByRole("status")).toContainText("Saved");

  await page.keyboard.press("Escape");
  await expect(box).toHaveCount(0);
  await expect(button(page, "Scan 2 Files")).toBeVisible();
  expect(llm.chats).toBe(asked);

  // Enter, pressed without a look, loses nothing.
  await button(page, "Scan 2 Files").click();
  await expect(button(page, "Leave It Out")).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(box).toHaveCount(0);
  await expect.poll(() => llm.chats).toBe(asked + 1);
  await expect(button(page, "Scan 2 Files")).toBeVisible();
  await expect(button(page, /^Accepted/)).toContainText("2");

  await button(page, "Scan 2 Files").click();
  await button(page, "Scan and Replace").click();
  await expect(button(page, /^All/)).toContainText("0");
  // They are of the file here now, so there is nothing more to ask.
  await expect(button(page, "Scan 2 Files")).toBeVisible();
  await button(page, "Scan 2 Files").click();
  await expect(status(page)).toContainText("already checked");
  await expect(box).toHaveCount(0);

  // The way back that the box names. Scan is there until the page hears that one runs, so that can be
  // still on, and nothing is opened until it has ended.
  await expect(async () => {
    await page.locator("#folder").setInputFiles(first);
    await expect(status(page)).toHaveText("1 file is open.", { timeout: 1000 });
  }).toPass();
  await button(page, "Records").click();
  await page.locator("#import").setInputFiles(records);
  await expect(button(page, /^Accepted/)).toContainText("2");
  await expect(page.getByText("file changed")).toHaveCount(0);
});

test("a file checked again asks before it replaces the decisions on another", async ({ page }, info) => {
  const { second } = await twoShows(page, info.outputPath());
  rmSync(join(second, "E02.mkv"));
  await open(page, second, 1);
  const asked = llm.chats;
  await button(page, "Check Episode Again…").click();
  const box = page.getByRole("dialog");
  await expect(box).toContainText("2 decisions");
  // With no other file to go on with, there is nothing to leave it out of.
  await expect(button(page, "Leave It Out")).toHaveCount(0);
  await expect(button(page, "Cancel")).toBeFocused();
  await button(page, "Cancel").click();
  await expect(box).toHaveCount(0);
  expect(llm.chats).toBe(asked);
  await button(page, "Check Episode Again…").click();
  await button(page, "Scan and Replace").click();
  await expect(button(page, /^All/)).toContainText("0");
});

for (const answer of ["Scan and Replace", "Leave It Out"]) {
  test(`a stale scan replacement prompt cannot authorize a newly opened file (${answer})`, async ({ page }, info) => {
    const { second } = await twoShows(page, info.outputPath());
    await open(page, second, 2);
    const asked = llm.chats;
    const late = await openSlowly(page, "Another Season", "typos.mkv", "E03.mkv");
    const box = page.getByRole("dialog", { name: "Replace your decisions?" });

    await button(page, "Scan 2 Files").click();
    await expect(box).toContainText("Season 1: 2 decisions, on 1 file");
    await expect(box).not.toContainText("Another Season");
    expect(llm.chats).toBe(asked);

    let sentLateFile = false;
    page.on("request", (request) => {
      // Only the newly opened fixture contains this line after the dialog opens.
      if (request.url() === `${llm.url}/chat/completions` &&
          request.postData()?.includes("Nothing wrong here.")) sentLateFile = true;
    });
    await late.arrive();
    await expect(status(page)).toContainText("3 files are open.");
    const confirm = box.getByRole("button", { name: answer, exact: true });
    if (await confirm.isVisible()) await confirm.click();

    const retry = status(page).filter({ hasText: /click Scan again/i });
    await expect.poll(async () => sentLateFile || await retry.isVisible()).toBe(true);
    expect(sentLateFile, `the old ${answer} prompt must not send the newly opened file to the provider`).toBe(false);
    expect(llm.chats, "a stale answer must not start a scan").toBe(asked);
    await expect(retry).toBeVisible();
  });
}

test("a delayed recheck replacement reply cannot ask about files that have since changed", async ({ page }, info) => {
  const { second } = await twoShows(page, info.outputPath());
  rmSync(join(second, "E02.mkv"));
  await open(page, second, 1);
  const asked = llm.chats;

  await page.evaluate(() => {
    const post = Worker.prototype.postMessage;
    Worker.prototype.postMessage = function (this: Worker, message, ...options) {
      if (JSON.parse(message[0]).Recheck !== undefined) {
        Worker.prototype.postMessage = post;
        const heard = this.onmessage!;
        this.onmessage = (event) => {
          if (JSON.parse(event.data[0]).AtStake === undefined) {
            heard.call(this, event);
          } else {
            this.onmessage = heard;
            Object.assign(window, { deliverReplacement: () => heard.call(this, event) });
          }
        };
      }
      Reflect.apply(post, this, [message, ...options]);
    };
  });

  await button(page, "Check Episode Again…").click();
  await expect.poll(() => page.evaluate(() => typeof Reflect.get(window, "deliverReplacement"))).toBe("function");
  await page.locator("#files").setInputFiles({
    name: "E03.mkv", mimeType: "video/x-matroska", buffer: fixture("srt.mkv"),
  });
  await expect(status(page)).toContainText("2 files are open.");
  await page.evaluate(() => Reflect.get(window, "deliverReplacement")());

  const box = page.getByRole("dialog", { name: "Replace your decisions?" });
  const retry = status(page).filter({ hasText: /check episode again/i });
  await expect.poll(async () => await retry.isVisible() || await box.isVisible()).toBe(true);
  await expect(box, "a reply must keep the revision of the dispatched recheck").toHaveCount(0);
  await expect(retry).toBeVisible();
  expect(llm.chats).toBe(asked);
});

test("a newer check of another kind does not hide what a scan replaces", async ({ page }, info) => {
  const { second } = await twoShows(page, info.outputPath());
  rmSync(join(second, "E02.mkv"));
  const records = info.outputPath("records.db");
  await export_(page, records);
  // As from a computer, where a scan with --asr-only came after the file was changed.
  const add = `import sqlite3, sys
db = sqlite3.connect(sys.argv[1])
db.execute("""INSERT INTO checks(scan, path, kind, size, mtime, backend, langs, version, lines, tracks, at)
  SELECT scan, path, 'asr', ?, mtime, backend, langs, version, lines, tracks, '2099-01-01T00:00:00Z'
  FROM checks WHERE kind = 'llm'""", [int(sys.argv[2])])
db.commit()`;
  execFileSync("python3", ["-I", "-c", add, records, String(fixture("srt.mkv").length)]);
  await erase(page);
  await expect(status(page)).toContainText("are erased");
  // With no file open, the records come in whichever file they are of.
  await visit(page);
  await useServer(page, llm.url);
  await import_(page, records);
  await expect(button(page, /^Accepted/)).toContainText("2");
  await open(page, second, 1);
  await button(page, "Scan").click();
  await expect(page.getByRole("dialog")).toContainText("2 decisions");
});

test("files are not opened while a scan reads those before", async ({ page }, info) => {
  const three = (name: string) => ({ "E01.mkv": name, "E02.mkv": name, "E03.mkv": name });
  const first = folder(info.outputPath("A"), "Season 1", three("typos.mkv"));
  const second = folder(info.outputPath("B"), "Season 1", three("srt.mkv"));
  const set = async (field: string, to: string) => {
    await button(page, "Settings").click();
    await page.locator(field).first().fill(to);
    await saveSettings(page);
  };
  await set("input[type=number]", "1");
  await scanned(page, first, 3, 2);
  expect(await decideAll(page, "a", 3)).toBe(6);
  // Other languages are another check, of the same files, with nothing at stake.
  await set("input[name=langs]", "eng, spa");
  let go = () => {};
  llm.hold = new Promise<void>((done) => {
    go = done;
  });
  const asked = llm.chats;
  await button(page, "Scan 3 Files").click();
  await expect.poll(() => llm.chats).toBe(asked + 1);
  await expect(opener(page)).toBeDisabled();
  // Given all the same, as by a box that was open when the scan began.
  await page.locator("#folder").setInputFiles(second);
  await expect(status(page)).toContainText("Wait for the scan to end");
  go();
  await expect(button(page, "Scan 3 Files")).toBeVisible();
  await expect(button(page, /^Accepted/)).toContainText("6");
  await expect(page.getByText("file changed")).toHaveCount(0);
  await expect(opener(page)).toBeEnabled();
});

test("an import asks before it takes decisions out of sight", async ({ page }, info) => {
  const first = folder(info.outputPath("A"), "Season 1", { "E01.mkv": "typos.mkv" });
  const second = folder(info.outputPath("B"), "Season 1", { "E01.mkv": "bench.mkv" });
  await scanned(page, first, 1, 2);
  await decideAll(page, "a");
  const [a, b] = [info.outputPath("a.db"), info.outputPath("b.db")];
  await export_(page, a);
  // One's own records again take nothing away.
  await import_(page, a);
  await expect(status(page)).toContainText("Imported 1 file");
  await expect(page.getByRole("dialog")).toHaveCount(0);

  await open(page, second, 1);
  await button(page, "Scan").click();
  await button(page, "Scan and Replace").click();
  await expect(rows(page).first()).toContainText("● To review");
  await expect(button(page, "Scan")).toBeVisible();
  const rejected = await decideAll(page, "r");
  expect(rejected).toBeGreaterThan(0);

  await open(page, first, 1);
  await import_(page, a);
  const box = page.getByRole("dialog", { name: "Replace your decisions?" });
  await expect(box).toHaveAccessibleDescription(
    new RegExp(`replaces the findings here.*Season 1: ${rejected} decisions?, on 1 file`),
  );
  // Enter, pressed without a look, loses nothing.
  await expect(box.getByRole("button", { name: "Cancel" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(box).toHaveCount(0);
  await expect(button(page, /^Rejected/)).toContainText(String(rejected));
  await expect(button(page, /^Accepted/)).toContainText("0");

  await import_(page, a);
  const saving = page.waitForEvent("download");
  await button(page, "Export My Records").click();
  await (await saving).saveAs(b);
  await button(page, "Import and Replace").click();
  await expect(status(page)).toContainText("Imported 1 file");
  await expect(button(page, /^Accepted/)).toContainText("2");
  await expect(button(page, /^Rejected/)).toContainText("0");

  // And the second show's come back the same way.
  await open(page, second, 1);
  await import_(page, b);
  await expect(box).toContainText("2 decisions");
  await button(page, "Import and Replace").click();
  await expect(button(page, /^Rejected/)).toContainText(String(rejected));
  await expect(button(page, /^Accepted/)).toContainText("0");
});

/** Season 1 and Season 2 under `under`, each with a copy of `from` as E01.mkv. */
const seasons = (under: string, from: string) =>
  [1, 2].map((n) => folder(under, `Season ${n}`, { "E01.mkv": from }));

test("files that arrive under a scan's question are asked about too", async ({ page }, info) => {
  const [first, second] = seasons(info.outputPath("A"), "typos.mkv");
  await open(page, first, 1);
  await scanned(page, second, 2, 2);
  expect(await decideAll(page, "a", 2)).toBe(4);
  await open(page, seasons(info.outputPath("B"), "srt.mkv")[1], 2);
  const asked = llm.chats;

  const late = await openSlowly(page, "Season 1", "srt.mkv");
  await button(page, "Scan 2 Files").click();
  const box = page.getByRole("dialog");
  await expect(box).toContainText("Season 2: 2 decisions, on 1 file");
  await expect(box).not.toContainText("Season 1");
  await late.arrive();
  await expect(page.locator("footer")).toContainText("2 files are open.");
  await button(page, "Scan and Replace").click();
  await expect(box).toHaveCount(0);
  await expect(status(page)).toContainText(/click Scan again/i);
  expect(llm.chats).toBe(asked);

  await button(page, "Scan 2 Files").click();
  await expect(box).toContainText("Season 1: 2 decisions, on 1 file");
  await expect(box).toContainText("Season 2: 2 decisions, on 1 file");
  await expect(button(page, "Cancel")).toBeFocused();
  await expect(button(page, /^Accepted/)).toContainText("4");
  expect(llm.chats).toBe(asked);

  // Both are named now, and that is what the answer is to.
  await button(page, "Scan and Replace").click();
  await expect(button(page, /^All/)).toContainText("0");
  await expect(box).toHaveCount(0);
});

test("files that arrive under an import's question are asked about too", async ({ page }, info) => {
  const [first, second] = seasons(info.outputPath("A"), "typos.mkv");
  await open(page, first, 1);
  await scanned(page, second, 2, 2);
  expect(await decideAll(page, "a", 2)).toBe(4);
  const records = info.outputPath("records.db");
  await export_(page, records);
  for (const other of seasons(info.outputPath("B"), "bench.mkv")) await open(page, other, 2);
  await button(page, "Scan 2 Files").click();
  await button(page, "Scan and Replace").click();
  await expect(rows(page).first()).toContainText("● To review");
  await expect(button(page, "Scan 2 Files")).toBeVisible();
  const rejected = await decideAll(page, "r", 2);

  await open(page, first, 2);
  const late = await openSlowly(page, "Season 2", "typos.mkv");
  await import_(page, records);
  const box = page.getByRole("dialog", { name: "Replace your decisions?" });
  await expect(box).toContainText(`Season 1: ${rejected / 2} decision`);
  await expect(box).not.toContainText("Season 2");
  await late.arrive();
  await expect(page.locator("footer")).toContainText("2 files are open.");
  await button(page, "Import and Replace").click();
  await expect(box).toContainText(`Season 2: ${rejected / 2} decision`);
  await expect(button(page, /^Rejected/)).toContainText(String(rejected));

  await button(page, "Import and Replace").click();
  await expect(button(page, /^Accepted/)).toContainText("4");
  await expect(button(page, /^Rejected/)).toContainText("0");
  await expect(box).toHaveCount(0);
});

test("a folder that arrives late leaves a wording being written alone", async ({ page }, info) => {
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  const late = await openSlowly(page, "Other", "srt.mkv");
  await button(page, "Edit Wording…").click();
  await wording(page).fill("Half a wor");
  await late.arrive();
  await expect(status(page)).toContainText("Accept or cancel your wording");
  await expect(wording(page)).toHaveValue("Half a wor");
  await wording(page).press("Enter");
  await expect(rows(page).first()).toContainText("Half a wor");
});

test("a scan asks of a file that fits neither record of its name", async ({ page }, info) => {
  const home = info.outputPath("home");
  mkdirSync(home, { recursive: true });
  const run = (...args: string[]) =>
    execFileSync(program, args, {
      encoding: "utf8",
      env: { PATH: process.env.PATH, HOME: home, SUBCHECK_DB: join(home, "own.db") },
    });
  const two = { "E01.mkv": "typos.mkv", "E02.mkv": "typos.mkv" };
  await scanned(page, folder(info.outputPath("B"), "Season 1", two), 2, 2);
  expect(await decideAll(page, "a", 2)).toBe(4);
  // Another show's, checked on a computer, where its second episode was changed after that.
  const under = info.outputPath("A");
  const show = folder(under, "Season 1", { "E01.mkv": "srt.mkv", "E02.mkv": "bench.mkv" });
  run("scan", "--no-asr", "--llm-cmd", fakeLlm, show);
  run("export", join(home, "out.db"));
  folder(under, "Season 1", { "E02.mkv": "srt.mkv" });
  await visit(page);
  await import_(page, join(home, "out.db"));
  await expect(status(page)).toContainText("Imported 2 files");

  await open(page, show, 2);
  const listed = (path: string) => side(page, "Episodes").getByTitle(path, { exact: true });
  await expect(listed(join(show, "E01.mkv"))).toHaveCount(1);
  await expect(listed("/Season 1/E02.mkv")).toHaveCount(1);
  // The first show's first episode is not open.
  await expect(listed("/Season 1/E01.mkv")).toHaveCount(0);
  await button(page, "Scan 2 Files").click();
  await expect(page.getByRole("dialog")).toContainText("Season 1: 2 decisions, on 1 file");
});

for (const changed of [false, true]) {
  test(`an import of applied fixes asks ${changed ? "of a decision made since" : "nothing"}`, async ({ page }, info) => {
    const home = info.outputPath("home");
    mkdirSync(home, { recursive: true });
    const run = (...args: string[]) =>
      execFileSync(program, args, {
        encoding: "utf8",
        env: {
          PATH: process.env.PATH,
          HOME: home,
          SUBCHECK_DB: join(home, "own.db"),
          XDG_CONFIG_HOME: home,
          XDG_RUNTIME_DIR: home,
          XDG_STATE_HOME: home,
        },
      });
    const show = folder(info.outputPath("videos"), "Show", { "E01.mkv": "typos.mkv" });
    await scanned(page, show, 1, 2);
    await decideAll(page, "a");
    const [there, back] = [join(home, "there.db"), join(home, "back.db")];
    await export_(page, there);
    run("import", there, show);
    run("apply", show);
    // Of the two typos one is in lines that apply leaves alone, and is found again.
    run("scan", "--no-asr", "--force", "--llm-cmd", fakeLlm, show);
    run("export", back);
    if (changed) {
      await rows(page).first().click();
      await page.keyboard.press("r");
      await expect(button(page, /^Rejected/)).toContainText("1");
    }

    // With no file open, the check there is the later one.
    await visit(page);
    await import_(page, back);
    const box = page.getByRole("dialog");
    if (changed) {
      await expect(box).toContainText("1 decision, on 1 file");
      return;
    }
    await expect(status(page)).toContainText("Imported 1 file");
    await expect(box).toHaveCount(0);
    await expect(button(page, /^All/)).toContainText("1");
  });
}

test("an import says that it runs, and what to do when it breaks the page's worker", async ({ page }, info) => {
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  const records = info.outputPath("records.db");
  await export_(page, records);
  // Held for long enough to be seen, and then too long for the memory there is.
  const [worker] = page.workers();
  await worker.evaluate(() => {
    const { FileReaderSync } = globalThis as unknown as { FileReaderSync: { prototype: object } };
    const readAsArrayBuffer = () => {
      const until = Date.now() + 1500;
      while (Date.now() < until);
      return { length: Number.MAX_SAFE_INTEGER };
    };
    Object.assign(FileReaderSync.prototype, { readAsArrayBuffer });
  });
  await import_(page, records);
  await expect(status(page)).toHaveText("Importing…");
  const alert = page.getByRole("alert");
  await expect(alert).toContainText("import");
  await expect(alert).toContainText("too large");
  await expect(alert).toContainText("Reload the page");
  await expect(alert).not.toContainText("Error");
  await expect(status(page)).not.toContainText("Importing…");
});

test("a scan that breaks the page's worker is said to", async ({ page }, info) => {
  let go = () => {};
  llm.hold = new Promise<void>((done) => {
    go = done;
  });
  await open(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
  await button(page, "Scan").click();
  await expect.poll(() => llm.chats).toBe(1);
  // It breaks at the answer, in work of its own and not in its answer to the page.
  const [worker] = page.workers();
  await worker.evaluate(() => {
    const clearTimeout = () => {
      throw new Error("broken");
    };
    Object.assign(globalThis, { clearTimeout });
  });
  go();
  await expect(page.getByRole("alert")).toContainText("Reload the page: your records are kept.");
});

test("a scan that replaces no decision asks nothing", async ({ page }, info) => {
  const first = folder(info.outputPath("A"), "Season 1", { "E01.mkv": "typos.mkv" });
  await scanned(page, first, 1, 2);
  await open(page, folder(info.outputPath("B"), "Season 1", { "E01.mkv": "srt.mkv" }), 1);
  await button(page, "Scan").click();
  await expect(button(page, /^All/)).toContainText("0");
  await expect(page.getByRole("dialog")).toHaveCount(0);
});

test("Enter presses the button that has the focus, and else unfolds the row", async ({ page }, info) => {
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv", "E02.mkv": "typos.mkv" });
  await scanned(page, show, 2, 2);
  await rows(page).first().click();
  await page.keyboard.press("Enter");
  await expect(rows(page)).toHaveCount(4);
  await page.keyboard.press("Enter");
  await expect(rows(page)).toHaveCount(2);

  await tabTo(page, "Reject");
  await page.keyboard.press("Enter");
  await expect(rows(page).first()).toContainText("✕ Rejected");
  // The focus stays, for the next.
  await expect(rows(page).nth(1)).toHaveAttribute("aria-selected", "true");
  await page.keyboard.press("Enter");
  await expect(rows(page).nth(1)).toContainText("✕ Rejected");
  await tabTo(page, "Settings", "Shift+Tab");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("dialog", { name: "Settings" })).toBeVisible();
  // Under a box the keys are the box's.
  await button(page, "Close").focus();
  await page.keyboard.press("x");
  await button(page, "Close").click();
  await expect(button(page, /^Rejected/)).toContainText("4");
});

test("after a click on a decision, Enter unfolds the row it is on", async ({ page }, info) => {
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv", "E02.mkv": "typos.mkv" });
  await scanned(page, show, 2, 2);
  await rows(page).first().click();
  await button(page, "Reject").click();
  await expect(button(page, /^Rejected/)).toContainText("2");
  await expect(page.getByRole("listbox", { name: "Findings" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(rows(page)).toHaveCount(4);
  await expect(button(page, /^Rejected/)).toContainText("2");
  // Space, too, is no press of the button any more.
  await page.keyboard.press("Space");
  await expect(rows(page)).toHaveCount(4);
  await expect(button(page, /^Rejected/)).toContainText("2");
  // Edit Wording… still puts the cursor in the wording.
  await button(page, "Edit Wording…").click();
  await expect(wording(page)).toBeFocused();
});

test("a row says its state without its colour", async ({ page }, info) => {
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  await expect(rows(page).first()).toHaveAccessibleName(/, To review$/);
  await page.keyboard.press("a");
  await page.keyboard.press("r");
  const [yes, no] = [rows(page).first(), rows(page).nth(1)];
  await expect(yes).toHaveAccessibleName(/, Accepted$/);
  await expect(yes).toContainText("✓ Accepted");
  await expect(no).toHaveAccessibleName(/, Rejected$/);
  await expect(no).toContainText("✕ Rejected");

  // For who sees no colours the two states' own differ in lightness, by a contrast of 1.5 to 1. Only
  // in that palette: in the others hue tells them apart, and in all of them the mark and the word do.
  await button(page, "Settings").click();
  await pick(page, "Palette", "Little or no color vision");
  await saveSettings(page);
  for (const colorScheme of ["light", "dark"] as const) {
    await page.emulateMedia({ colorScheme });
    const apart = await contrast(yes.getByText("✓ Accepted"), no.getByText("✕ Rejected"));
    expect(apart, colorScheme).toBeGreaterThan(1.5);
  }

  // The list takes the focus, and names the line that is selected.
  const list = page.getByRole("listbox", { name: "Findings" });
  await list.focus();
  await page.keyboard.press("Home");
  await expect(yes).toHaveAttribute("aria-selected", "true");
  await expect(list).toHaveAttribute("aria-activedescendant", (await yes.getAttribute("id")) ?? "none");
});

test("a second tab neither imports nor erases", async ({ page, context }) => {
  const second = await context.newPage();
  await second.goto("/");
  await expect(second.getByRole("alert")).toContainText("open in another tab");
  await expect(button(second, "Import Its Records")).toBeDisabled();
  await expect(button(second, "Records")).toBeDisabled();
  expect(await page.evaluate(() => localStorage.length)).toBe(1);
});

test("what cannot be erased yet keeps the settings too", async ({ page }, info) => {
  let release!: () => void;
  llm.hold = new Promise<void>((done) => { release = done; });
  await open(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
  await button(page, "Scan").click();
  await expect.poll(() => llm.chats).toBe(1);
  await button(page, "Records").click();
  const box = page.getByRole("dialog");
  await expect(box).toContainText("once the scan has ended");
  await expect(button(page, "Import")).toBeDisabled();
  await expect(button(page, "Erase Everything")).toBeDisabled();
  // Pressed all the same, as when a scan starts in between: the worker refuses, and the page
  // forgets nothing.
  const press = (name: string) =>
    box.getByRole("button", { name }).evaluate((e: HTMLButtonElement) => {
      e.disabled = false;
      e.click();
    });
  await press("Erase Everything");
  await press("Erase It All");
  await expect(status(page)).toContainText("Wait for the scan to end");
  expect(await page.evaluate(() => localStorage.length)).toBe(1);
  await button(page, "Cancel").click();
  await expect(button(page, "Scan")).toBeEnabled();
  release();
  const calls = llm.chats;
  await button(page, "Scan").click();
  await expect.poll(() => llm.chats).toBe(calls + 1);
});

test("what stays after an erase is named", async ({ page }) => {
  await pickable(page);
  await choose(page, "Folder…");
  await expect(status(page)).toHaveText("1 file is open.");
  await page.evaluate(() => {
    const clear = IDBObjectStore.prototype.clear;
    IDBObjectStore.prototype.clear = function () {
      IDBObjectStore.prototype.clear = clear;
      throw new DOMException("full", "QuotaExceededError");
    };
  });
  await erase(page);
  await expect(status(page)).toContainText("the names of the folders you opened");
  await expect(status(page)).toContainText("Erase everything once more");
  expect(await page.evaluate(() => localStorage.length)).toBe(0);
  await erase(page);
  await expect(status(page)).toHaveText(
    "Your records, settings and keys are erased from this browser.",
  );
});

test("records that are gone, with their space not cleared, are no failed erase", async ({ page }, info) => {
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  const [worker] = page.workers();
  // SQLite ends a change by cutting its journal short. From the end of the first the disk is full,
  // and no file can grow.
  await worker.evaluate(() => {
    const files = Reflect.get(globalThis, "FileSystemSyncAccessHandle").prototype;
    const { truncate, write } = files;
    files.truncate = function (...args: unknown[]) {
      files.write = function (bytes: Uint8Array, to: { at: number }) {
        if (to.at + bytes.byteLength > this.getSize()) {
          throw new DOMException("full", "QuotaExceededError");
        }
        return write.call(this, bytes, to);
      };
      return truncate.apply(this, args);
    };
    Object.assign(globalThis, { mend: () => Object.assign(files, { truncate, write }) });
  });
  await erase(page);
  await expect(status(page)).toContainText("traces of your records");
  await expect(status(page)).toContainText("Erase everything once more");
  await expect(rows(page)).toHaveCount(0);
  expect(await page.evaluate(() => localStorage.length)).toBe(0);
  await worker.evaluate(() => Reflect.get(globalThis, "mend")());
  await erase(page);
  await expect(status(page)).toHaveText(
    "Your records, settings and keys are erased from this browser.",
  );
});

test("an erase that the storage refuses keeps the settings, and says so", async ({ page }, info) => {
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  await page.workers()[0].evaluate(() => {
    Reflect.get(globalThis, "FileSystemSyncAccessHandle").prototype.write = () => {
      throw new DOMException("full", "QuotaExceededError");
    };
  });
  await erase(page);
  await expect(status(page)).toContainText(/erased.*Free some disk space/);
  await expect(status(page)).not.toContainText("are erased from this browser");
  expect(await page.evaluate(() => localStorage.length)).toBe(1);
});

test("a second tab forgets an erased key", async ({ page, context }) => {
  await button(page, "Settings").click();
  await page.locator("input[name=key]").fill("sk-secret");
  await saveSettings(page);
  const second = await context.newPage();
  await second.goto("/");
  await expect(second.getByRole("alert")).toContainText("open in another tab");
  const key = second.locator("input[name=key]");
  await button(second, "Settings").click();
  await expect(key).toHaveValue("sk-secret");
  await erase(page);
  await expect(status(page)).toContainText("are erased");
  // The box had the key, and Save there would keep it again.
  await expect(second.getByRole("dialog")).toHaveCount(0);
  await expect(status(second)).toContainText("in another tab");
  await button(second, "Settings").click();
  await expect(key).toHaveValue("");
  await saveSettings(second);
  expect(await second.evaluate(() => JSON.stringify({ ...localStorage }))).not.toContain("sk-secret");
});

test("a wording being written outlasts a new check of its file", async ({ page }, info) => {
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  let go = () => {};
  llm.hold = new Promise<void>((done) => {
    go = done;
  });
  await button(page, "Check Episode Again…").click();
  await button(page, "Yes").click();
  await expect(rows(page).first()).toContainText("Checking…");
  await button(page, "Edit Wording…").click();
  await wording(page).fill("Half a wor");
  // Neither makes sense in the middle of it.
  await expect(button(page, "Download Fixes")).toBeDisabled();
  await expect(opener(page)).toBeDisabled();
  go();
  await expect(button(page, "Scan")).toBeVisible();
  await expect(button(page, "Scan")).toBeDisabled();
  await expect(page.getByText(/Checking/)).toHaveCount(0);
  await expect(wording(page)).toHaveValue("Half a wor");
  await expect(wording(page)).toBeFocused();
  await expect(opener(page)).toBeDisabled();
  await button(page, "Records").click();
  await expect(button(page, "Import")).toBeDisabled();
  await button(page, "Close").click();
  await wording(page).focus();

  // One that ends an input method's composition is not the person's. Safari's Enter that does has the
  // number alone.
  for (const how of [{ isComposing: true }, { keyCode: 229 }]) {
    for (const key of ["Enter", "Escape"]) {
      await wording(page).evaluate(
        (e, init) => e.dispatchEvent(new KeyboardEvent("keydown", init)),
        { key, bubbles: true, ...how },
      );
    }
  }
  await page.keyboard.type("ding.");
  await page.keyboard.press("Enter");
  await expect(rows(page).first()).toContainText("Half a wording.");
  await expect(button(page, "Scan")).toBeEnabled();
  await expect(button(page, "Download Fixes")).toBeEnabled();
});

/** Scans two typos and has a wording of the first half written, as each way to lose it is tried. */
async function halfWritten(page: Page, under: string) {
  await scanned(page, folder(under, "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  await button(page, "Edit Wording…").click();
  await wording(page).fill("Half a wor");
}

/** The wording goes on where it was, and is the first finding's. */
async function goesOn(page: Page) {
  await page.keyboard.type("ding.");
  await page.keyboard.press("Enter");
  await expect(rows(page).first()).toContainText("Half a wording.");
  await expect(rows(page).first()).toContainText("✓ Accepted");
}

test("a reload asks before it loses a wording, and at no other time", async ({ page }, info) => {
  await page.addInitScript(() => {
    // How many listen for the page being left, which keeps it out of the back/forward cache.
    const counted = Object.assign(window, { listening: 0 });
    for (const [name, by] of [["addEventListener", 1], ["removeEventListener", -1]] as const) {
      const real = window[name].bind(window) as (type: string, ...rest: unknown[]) => void;
      window[name] = (type: string, ...rest: unknown[]) => {
        if (type === "beforeunload") counted.listening += by;
        real(type, ...rest);
      };
    }
  });
  await visit(page);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  const listening = () => page.evaluate(() => (window as unknown as { listening: number }).listening);
  const asked: string[] = [];
  page.on("dialog", async (dialog) => {
    asked.push(dialog.type());
    await dialog.dismiss();
  });
  // Playwright's own would wait for the page that does not come.
  const reload = () => page.evaluate(() => void setTimeout(() => location.reload()));
  /** Reloads, which nothing keeps from being done: the page that comes has no wording. */
  const reloads = async () => {
    expect(await listening()).toBe(0);
    await page.reload();
    await expect(rows(page)).toHaveCount(2);
    expect(asked).toEqual([]);
  };
  const edit = () => button(page, "Edit Wording…").click();

  await reloads();
  await edit();
  await expect(wording(page)).toBeFocused();
  await reloads();

  await edit();
  const begun = await wording(page).inputValue();
  await page.keyboard.type(" Half a wor");
  expect(await listening()).toBe(1);
  for (const leave of [reload, () => page.close({ runBeforeUnload: true })]) {
    await leave();
    await expect.poll(() => asked).toEqual(["beforeunload"]);
    await expect(wording(page)).toHaveValue(`${begun} Half a wor`);
    asked.length = 0;
  }
  // What the page saves is no way out of it.
  const to = info.outputPath("records.db");
  await export_(page, to);
  expect(asked).toEqual([]);
  await wording(page).fill(begun);
  await reloads();

  for (const end of ["Cancel", "Accept"]) {
    await edit();
    await wording(page).fill("Half a wor");
    expect(await listening()).toBe(1);
    await button(page, end).click();
    await expect(wording(page)).toHaveCount(0);
    await reloads();
  }
});

test("a click on a row leaves a wording being written alone, and says why", async ({ page }, info) => {
  await halfWritten(page, info.outputPath());
  for (const row of [rows(page).nth(1), rows(page).first()]) {
    await row.click();
    await expect(wording(page)).toBeFocused();
    await expect(status(page)).toHaveText("Accept or cancel your wording first");
    await expect(rows(page).first()).toHaveAttribute("aria-selected", "true");
  }
  await goesOn(page);
  // It is said no longer than it holds.
  await expect(status(page)).not.toContainText("Accept or cancel");
  await rows(page).first().click();
  await expect(rows(page).first()).toHaveAttribute("aria-selected", "true");
});

test("a row is not unfolded while a wording is being written", async ({ page }, info) => {
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv", "E02.mkv": "typos.mkv" });
  await scanned(page, show, 2, 2);
  await button(page, "Edit Wording…").click();
  await wording(page).fill("Half a wor");
  await rows(page).nth(1).locator(".fold").click();
  await expect(wording(page)).toBeFocused();
  await expect(status(page)).toHaveText("Accept or cancel your wording first");
  await goesOn(page);
  await expect(rows(page)).toHaveCount(2);
});

test("the Find box is off while a wording is being written", async ({ page }, info) => {
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  const find = page.getByRole("searchbox", { name: "Find" });
  // Words that an Enter there would go to the second finding for.
  await find.fill("trough");
  await button(page, "Edit Wording…").click();
  await wording(page).fill("Half a wor");
  await expect(find).toBeDisabled();
  await expect(find).toHaveAttribute("title", "Accept or cancel your wording first");
  const at = (await find.boundingBox())!;
  await page.mouse.click(at.x + at.width / 2, at.y + at.height / 2);
  await page.keyboard.press("Enter");
  await expect(find).not.toBeFocused();
  await expect(wording(page)).toHaveValue("Half a wor");
  await wording(page).focus();
  await page.keyboard.press("End");
  await goesOn(page);
  await expect(find).toBeEnabled();
  await find.press("Enter");
  await expect(rows(page).nth(1)).toHaveAttribute("aria-selected", "true");
});

test("a click beside the sidebar's entries leaves a wording being written alone", async ({ page }, info) => {
  await halfWritten(page, info.outputPath());
  const sidebar = page.getByRole("navigation", { name: "Sidebar" });
  const last = (await side(page, "Episodes").getByRole("button").last().boundingBox())!;
  const ways = [
    () => page.getByRole("heading", { name: "Episodes" }).click(),
    () => page.mouse.click(last.x + last.width / 2, last.y + last.height + 60),
  ];
  for (const click of ways) {
    await click();
    await expect(wording(page)).toBeFocused();
  }
  await goesOn(page);
  // With none being written the click leaves the keys to the list.
  await sidebar.getByRole("heading", { name: "Show" }).click();
  await expect(page.getByRole("listbox", { name: "Findings" })).toBeFocused();
});

// Each of these would decide the finding, take a decision back, leave the finding or the list, or
// have its file checked again.
const held = ["a", "r", "x", "u", "e", "f", "c", "n", "p", "j", "k", "g", "G", "Enter", "/"].concat([
  "ArrowDown",
  "ArrowUp",
  "PageDown",
  "PageUp",
  "Home",
  "End",
]);

test("the list's keys do nothing while a wording is being written", async ({ page }, info) => {
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv", "E02.mkv": "typos.mkv" });
  await scanned(page, show, 2, 2);
  await page.keyboard.press("Enter");
  await expect(rows(page)).toHaveCount(4);
  // One with a line above it and one below, and a decision before it to undo.
  const [before, row] = [rows(page).nth(1), rows(page).nth(2)];
  await before.click();
  await page.keyboard.press("a");
  await expect(before).toContainText("✓ Accepted");
  for (const key of held) {
    await test.step(key, async () => {
      await row.click();
      await button(page, "Edit Wording…").click();
      await wording(page).fill(`Not ${key}.`);
      await page.getByRole("heading", { level: 1 }).click();
      await expect(wording(page)).not.toBeFocused();
      await page.keyboard.press(key);
      await expect(page.getByRole("searchbox")).not.toBeFocused();
      // What the key would have asked for is done by the time the wording is saved.
      await wording(page).press("Enter");
      await expect(row).toContainText(`Not ${key}.`);
      await expect(row).toContainText("✓ Accepted");
      await expect(before).toContainText("✓ Accepted");
      await expect(rows(page)).toHaveCount(4);
      await expect(button(page, /^All/)).toHaveAttribute("aria-pressed", "true");
      await page.keyboard.press("u");
      await expect(row).toContainText("● To review");
    });
  }
});

/** Presses `e`, then the keys and the buttons of `next`, all before the worker can answer any of it. */
async function editAnd(page: Page, ...next: { key?: string; click?: string }[]) {
  await page.evaluate((next) => {
    for (const { key, click } of [{ key: "e", click: undefined }, ...next]) {
      if (click) document.querySelector<HTMLElement>(click)!.click();
      else window.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
    }
  }, next);
}

test("what is done before a wording's field is there neither ends it nor decides", async ({ page }, info) => {
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv", "E02.mkv": "typos.mkv" });
  await scanned(page, show, 2, 2);
  await page.keyboard.press("Enter");
  await expect(rows(page)).toHaveCount(4);
  const [before, row] = [rows(page).nth(1), rows(page).nth(2)];
  await before.click();
  await page.keyboard.press("a");
  await expect(before).toContainText("✓ Accepted");
  // The two left out take nothing from the wording.
  const keys = held.filter((key) => key !== "c" && key !== "/").map((key) => ({ key }));
  const clicks = [
    ".decisions .yes",
    ".decisions .no",
    ".decisions [title=u]",
    "#findings li:first-child",
    "#findings li:first-child .fold",
    '#sidebar [aria-pressed="false"]',
    "#reviews button",
    "#episodes button",
  ].map((click) => ({ click }));
  for (const way of [...keys, ...clicks]) {
    const name = Object.values(way)[0];
    await test.step(name, async () => {
      await row.click();
      if (name === "x") {
        // Of one to review it would take nothing back.
        await page.keyboard.press("r");
        await expect(row).toContainText("✕ Rejected");
        await row.click();
      }
      await expect(row).toHaveAttribute("aria-selected", "true");
      await editAnd(page, way);
      await wording(page).fill(`Not ${name}.`);
      await wording(page).press("Enter");
      await expect(row).toContainText(`Not ${name}.`);
      await expect(row).toContainText("✓ Accepted");
      await expect(before).toContainText("✓ Accepted");
      await expect(rows(page)).toHaveCount(4);
      await expect(button(page, /^All/)).toHaveAttribute("aria-pressed", "true");
      await row.click();
      await page.keyboard.press("x");
      await expect(row).toContainText("● To review");
    });
  }
});

test("a question that comes with a wording's field is answered, and the wording goes on", async ({ page }, info) => {
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  const question = page.locator("footer").getByRole("alert");
  let asked = llm.chats;
  for (const answer of ["No", "Yes"]) {
    await editAnd(page, { key: "c" });
    await expect(question).toContainText("again");
    await wording(page).fill("Half a wor");
    await button(page, answer).click();
    await expect(question).toHaveCount(0);
    if (answer === "Yes") asked += 1;
    await expect.poll(() => llm.chats).toBe(asked);
    await expect(button(page, "Scan")).toBeVisible();
    await expect(wording(page)).toHaveValue("Half a wor");
    await wording(page).press("Escape");
    await expect(wording(page)).toHaveCount(0);
  }
  // A filter lets the question go, as at any other time, and is itself for after the wording.
  await editAnd(page, { key: "c" }, { key: "f" });
  await wording(page).fill("Half a wor");
  await expect(question).toHaveCount(0);
  await expect(button(page, /^All/)).toHaveAttribute("aria-pressed", "true");
  await wording(page).press("End");
  await goesOn(page);
  expect(llm.chats).toBe(asked);
});

test("a click beside a wording being written leaves the cursor in it", async ({ page }, info) => {
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  await button(page, "Edit Wording…").click();
  await wording(page).fill("Half a wor");
  const label = page.getByRole("heading", { name: "+ With the fix" });
  await label.click();
  await expect(wording(page)).toBeFocused();
  await page.keyboard.type("ding");
  await expect(wording(page)).toHaveValue("Half a wording");
  // From elsewhere it brings the cursor back.
  await page.getByRole("heading", { level: 1 }).click();
  await expect(wording(page)).not.toBeFocused();
  await label.click();
  await expect(wording(page)).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(wording(page)).toHaveCount(0);
  await expect(rows(page).first()).toContainText("● To review");
});

/** Asks to check the episode shown again, which the footer then asks about. */
async function askAgain(page: Page) {
  await button(page, "Check Episode Again…").click();
  await expect(page.locator("footer").getByRole("alert")).toContainText("again");
}

test("what is asked for while a question stands is done, and the question let go", async ({ page }, info) => {
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  const other = folder(info.outputPath(), "Other", { "E05.mkv": "bench.mkv" });
  await open(page, other, 2);
  const question = page.locator("footer").getByRole("alert");
  const episodes = side(page, "Episodes").getByRole("button");
  let asked = llm.chats;
  await askAgain(page);
  await button(page, "Scan 2 Files").click();
  await expect(episode(page, "E05")).toBeVisible();
  await expect(button(page, "Scan 2 Files")).toBeVisible();
  await expect(question).toHaveCount(0);
  // Of the two files the new one alone: the question was not taken for answered.
  expect(llm.chats).toBe(asked + 1);

  await episode(page, "E01").click();
  await askAgain(page);
  await episode(page, "E05").click();
  await expect(page.getByText("What the check said of E05")).toBeVisible();
  await expect(question).toHaveCount(0);

  await askAgain(page);
  await button(page, /^To Review/).click();
  await expect(button(page, /^To Review/)).toHaveAttribute("aria-pressed", "true");
  await expect(question).toHaveCount(0);
  await button(page, /^All/).click();

  await episode(page, "E01").click();
  await askAgain(page);
  await review(page, "Show").click();
  await expect(episodes).toHaveCount(1);
  await expect(question).toHaveCount(0);

  await askAgain(page);
  await open(page, other, 2);
  await expect(episodes).toHaveCount(2);
  await expect(question).toHaveCount(0);

  await episode(page, "E01").click();
  await page.keyboard.press("a");
  await expect(button(page, /^Accepted/)).toContainText("1");
  await episode(page, "E01").click();
  asked = llm.chats;
  await askAgain(page);
  const saving = page.waitForEvent("download");
  await button(page, "Download Fixes").click();
  await saving;
  await expect(question).toHaveCount(0);
  expect(llm.chats).toBe(asked);

  // Asked for twice, it is asked about twice, and done at the yes.
  await button(page, "Close").click();
  await askAgain(page);
  await button(page, "Check Episode Again…").click();
  await page.waitForTimeout(300);
  await expect(question).toContainText("again");
  expect(llm.chats).toBe(asked);
  await button(page, "Yes").click();
  await expect.poll(() => llm.chats).toBe(asked + 1);
});

test("a question that stands is not answered by the one on what a scan replaces", async ({ page }, info) => {
  const { second } = await twoShows(page, info.outputPath());
  await open(page, folder(info.outputPath(), "Other", { "E05.mkv": "bench.mkv" }), 2);
  await button(page, "Scan 2 Files").click();
  await expect(side(page, "Episodes").getByRole("button")).toHaveCount(2);
  await expect(button(page, "Scan 2 Files")).toBeVisible();
  await open(page, second, 3);
  const question = page.locator("footer").getByRole("alert");
  await episode(page, "E05").click();
  await askAgain(page);
  const asked = llm.chats;
  const box = page.getByRole("dialog");
  await button(page, "Scan 3 Files").click();
  await expect(box).toContainText("Season 1: 2 decisions, on 1 file");
  await button(page, "Cancel").click();
  await expect(box).toHaveCount(0);
  await expect(question).toContainText("E05");
  expect(llm.chats).toBe(asked);

  await button(page, "Scan 3 Files").click();
  await button(page, "Leave It Out").click();
  await expect.poll(() => llm.chats).toBe(asked + 1);
  await expect(button(page, "Scan 3 Files")).toBeVisible();
  await expect(question).toHaveCount(0);
  await expect(button(page, /^Accepted/)).toContainText("2");
  expect(llm.chats).toBe(asked + 1);
});

test("a folder opened again has only what is in it now", async ({ page }, info) => {
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" });
  await open(page, show, 1);
  renameSync(join(show, "E01.mkv"), join(show, "E02.mkv"));
  await open(page, show, 1);
  await button(page, "Scan").click();
  await expect(rows(page)).toHaveCount(2);
  await expect(status(page)).not.toContainText("failed");
  await expect(rows(page).first()).toContainText("E02");

  rmSync(join(show, "E02.mkv"));
  writeFileSync(join(show, "notes.txt"), "");
  await page.locator("#folder").setInputFiles(show);
  await expect(status(page)).toContainText("There are no MKV files in Show.");
  await expect(button(page, "Scan")).toBeDisabled();
});

test("the findings of a file that is gone say that it is not open", async ({ page }, info) => {
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" });
  await scanned(page, show, 1, 2);
  rmSync(join(show, "E01.mkv"));
  writeFileSync(join(show, "notes.txt"), "");
  await page.locator("#folder").setInputFiles(show);
  await expect(status(page)).toContainText("There are no MKV files in Show.");
  await expect(rows(page).first()).toContainText("Not open");
});

test("what a scan skips in a folder is not opened, nor checked when a file is left out", async ({ page }, info) => {
  const { second } = await twoShows(page, info.outputPath());
  folder(join(second, ".."), "Season 1", { ".Trash-1000/files/E09.mkv": "typos.mkv" });
  writeFileSync(join(second, "._E02.mkv"), "what macOS leaves beside a file");
  await open(page, second, 2);
  const asked = llm.chats;
  await button(page, "Scan 2 Files").click();
  await button(page, "Leave It Out").click();
  await expect.poll(() => llm.chats).toBe(asked + 1);
  await expect(button(page, "Scan 2 Files")).toBeVisible();
  await expect(page.locator("footer")).not.toContainText("failed");
  await expect(side(page, "Episodes")).toContainText("E02");
  await expect(side(page, "Episodes")).not.toContainText("E09");
  expect(llm.chats).toBe(asked + 1);
});

test("the commands name a folder called fixed as it is", async ({ page }, info) => {
  const show = folder(info.outputPath(), "fixed", { "fixed/E01.mkv": "typos.mkv" });
  await scanned(page, show, 1, 2);
  await page.keyboard.press("a");
  await button(page, "Download Fixes").click();
  const commands = page.getByRole("dialog").locator("pre");
  await expect(commands).toContainText("'/fixed/fixed/E01.mkv'");
  await expect(commands).toContainText("'./E01.track0.ass'");
});

test("the page says so when a part of it does not load", async ({ context }) => {
  await context.route("**/start-worker.js", (route) => route.fulfill({ status: 404 }));
  const other = await context.newPage();
  await other.goto("/");
  await expect(other.getByRole("alert")).toContainText("did not load");
  await expect(other.getByRole("alert")).toContainText("reload");
});

/** Has the worker of every page to come start with `first` run in it. */
const startWorker = (page: Page, first: string) =>
  page.route("**/start-worker.js", async (route) => {
    const response = await route.fetch();
    await route.fulfill({ response, body: `${await response.text()}\n`.replace("await init()", `${first}\nawait init()`) });
  });

/** Has the browser's `call` fail with an error of the name `error`. */
const failing = (call: string, error: string) =>
  `${call} = async () => { throw new DOMException("held by another", "${error}"); };`;
const DIRECTORY = "navigator.storage.getDirectory";
const HANDLE = "FileSystemFileHandle.prototype.createSyncAccessHandle";

for (const [call, refusal] of [
  [DIRECTORY, "SecurityError"],
  [DIRECTORY, "UnknownError"],
  [HANDLE, "SecurityError"],
  [HANDLE, "NotAllowedError"],
]) {
  test(`a browser whose ${call} refuses with ${refusal} opens all the same, and that is said`, async ({ page }, info) => {
    await startWorker(page, failing(call, refusal));
    await visit(page);
    await expect(page.getByText("This browser keeps no files for the page")).toBeVisible();
    await open(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
  });
}

// An UnknownError is a refusal of the first call alone.
for (const error of ["NoModificationAllowedError", "QuotaExceededError", "UnknownError"]) {
  test(`storage that fails with ${error} is not taken for none`, async ({ page }, info) => {
    await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
    await startWorker(page, failing(HANDLE, error));
    await page.goto("/");
    const alert = page.getByRole("alert");
    await expect(alert).toContainText("storage could not be opened");
    await expect(alert).toContainText("held by another");
    await expect(alert).toContainText("reload");
    await expect(page.getByText("This browser keeps no files for the page")).toHaveCount(0);
    await expect(button(page, "Records")).toBeDisabled();

    await page.unroute("**/start-worker.js");
    await visit(page);
    await expect(rows(page)).toHaveCount(2);
  });
}

test("storage that works is used, whatever becomes of the file that tried it", async ({ page }, info) => {
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  await startWorker(page, failing("FileSystemDirectoryHandle.prototype.removeEntry", "NotAllowedError"));
  await visit(page);
  await expect(rows(page)).toHaveCount(2);
  await expect(page.getByText("This browser keeps no files for the page")).toHaveCount(0);
});

test("a key that no request can carry is not saved, and does not start a scan", async ({ page }, info) => {
  await button(page, "Settings").click();
  await pick(page, "LLM", "Claude");
  const [key, save] = [page.locator("input[name=key]"), button(page, "Save")];
  const why = page.getByRole("dialog").getByRole("alert");
  for (const wrong of ["sk-made up", "sk-madé-up"]) {
    await key.fill(wrong);
    await expect(why).toContainText("a space or a character no key has");
    await expect(why).not.toContainText("sk-");
    await expect(save).toBeDisabled();
  }
  // The space around it comes with a paste.
  await key.fill(" sk-made-up ");
  await expect(why).toHaveCount(0);
  await saveSettings(page);

  // One that the browser has all the same, as after a change to its storage by hand.
  await page.evaluate(() => {
    for (const [name, text] of Object.entries({ ...localStorage })) {
      localStorage.setItem(name, text.replace("sk-made-up", "sk-made up"));
    }
  });
  await visit(page);
  await open(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
  await button(page, "Scan").click();
  await expect(page.getByRole("dialog", { name: "Settings" })).toBeVisible();
  await expect(why).toContainText("a space or a character no key has");
});

test("a file that cannot be read does not keep the others out", async ({ page }) => {
  // A folder's box cannot be driven: this is what a page gets from one.
  const pick = (bytes: number[]) => {
    const file = (name: string) => ({
      kind: "file",
      name,
      getFile: async () => new File([new Uint8Array(bytes)], name),
    });
    const gone = async () => {
      throw new DOMException("gone", "NotFoundError");
    };
    // Its list breaks off: what came before is not all of it.
    const broken = {
      kind: "directory",
      name: "Extras",
      values: async function* () {
        yield file("E09.mkv");
        await gone();
      },
    };
    const show = {
      kind: "directory",
      name: "Show",
      values: async function* () {
        yield file("E01.mkv");
        yield { ...file("E02.mkv"), getFile: gone };
        yield file("._E01.mkv");
        yield { ...broken, name: ".Trash-1000" };
        yield broken;
      },
    };
    Object.assign(window, { showDirectoryPicker: async () => show });
  };
  await visit(page);
  await page.evaluate(pick, [...fixture("typos.mkv")]);
  await choose(page, "Folder…");
  await expect(status(page)).toContainText("1 file is open.");
  await expect(status(page)).toContainText("could not read Show/E02.mkv, Show/Extras, so");
  await button(page, "Scan").click();
  await expect(rows(page)).toHaveCount(2);
});

test("a folder that cannot be remembered is opened all the same", async ({ page }) => {
  // As on a full disk, where the storage takes the folder and then gives the change up.
  await pickable(page);
  await page.evaluate(() => {
    const put = IDBObjectStore.prototype.put;
    IDBObjectStore.prototype.put = function (...args) {
      const request = put.apply(this, args);
      request.onsuccess = () => this.transaction.abort();
      return request;
    };
  });
  await choose(page, "Folder…");
  await expect(status(page)).toHaveText("1 file is open.");
});

test("a remembered folder that has gone says how to open it", async ({ page }) => {
  await page.evaluate(() => {
    const show = {
      kind: "directory",
      name: "Show",
      values() {
        throw new DOMException("no such folder", "NotFoundError");
      },
    };
    Object.assign(window, { showDirectoryPicker: async () => show });
  });
  await choose(page, "Folder…");
  await expect(status(page)).toHaveText(
    "The folder Show could not be read. It may have been moved, renamed or deleted: " +
      "use Open… to find it again.",
  );
});

test("a folder's box closed with nothing chosen changes nothing", async ({ page }, info) => {
  await open(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
  await page.evaluate(() => {
    const showDirectoryPicker = async () => {
      document.title = "asked";
      throw new DOMException("The user aborted a request.", "AbortError");
    };
    Object.assign(window, { showDirectoryPicker });
  });
  await choose(page, "Folder…");
  await expect(page).toHaveTitle("asked");
  // What it would say is said by the time the scan is done.
  await button(page, "Scan").click();
  await expect(rows(page)).toHaveCount(2);
  await expect(page.locator("footer .failed")).toHaveCount(0);
});

test("the reviews wait for the scan", async ({ page }, info) => {
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  await open(page, folder(info.outputPath(), "Other", { "E05.mkv": "typos.mkv" }), 2);
  await button(page, "Scan 2 Files").click();
  const other = review(page, "Show");
  await expect(episode(page, "E05")).toHaveText("E05 Checked");
  await expect(button(page, "Scan 2 Files")).toBeVisible();
  await expect(other).toBeEnabled();
  llm.hold = new Promise(() => {});
  await open(page, folder(info.outputPath(), "Third", { "E07.mkv": "srt.mkv" }), 3);
  await button(page, "Scan 3 Files").click();
  await expect(button(page, "Cancel")).toBeVisible();
  await expect(other).toBeDisabled();
  await expect(other).toHaveAttribute("title", "Wait for the scan to end, or cancel it, first");
  await button(page, "Cancel").click();
  await expect(other).toBeEnabled();
  await other.click();
  await expect(other).toHaveAttribute("aria-current", "true");
  await expect(side(page, "Episodes").getByRole("button")).toHaveText([/^E01/]);
});

test("a scan whose files failed does not say that nothing was found", async ({ page }, info) => {
  llm.broken = true;
  await open(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
  await button(page, "Scan").click();
  await expect(page.locator(".none")).toContainText("could not be checked");
  await expect(page.getByText("No findings in this run")).toHaveCount(0);
  await button(page, "See why").click();
  await expect(page.getByRole("region", { name: "Selected" })).toContainText("no such model");
});

test("a scan cancelled after a file failed says that it did not get to the end", async ({ page }, info) => {
  await button(page, "Settings").click();
  await page.locator("input[type=number]").first().fill("1");
  await saveSettings(page);
  const show = folder(info.outputPath(), "Show", { "E02.mkv": "typos.mkv", "E03.mkv": "typos.mkv" });
  writeFileSync(join(show, "E01.mkv"), "no video");
  llm.hold = new Promise(() => {});
  await open(page, show, 3);
  await button(page, "Scan 3 Files").click();
  await expect.poll(() => llm.chats).toBe(1);
  await button(page, "Cancel").click();
  await expect(page.locator(".none")).toContainText("did not get to the end");
  await expect(button(page, "See why")).toBeVisible();
});

test("an import names the records it left out, and takes them once their folder is open", async ({ page }, info) => {
  const { first, second } = await twoShows(page, info.outputPath());
  const records = info.outputPath("first.db");
  await export_(page, records);
  // What was recorded here once is known again: it takes a browser that never had it.
  await erase(page);
  await expect(status(page)).toContainText("are erased");
  await useServer(page, llm.url);
  await open(page, second, 2);
  await button(page, "Scan 2 Files").click();
  await expect(page.locator(".none")).toHaveText("No findings in this run");
  await expect(button(page, "Scan 2 Files")).toBeVisible();
  await button(page, "Records").click();
  await page.locator("#import").setInputFiles(records);
  const box = page.getByRole("dialog", { name: "Left out of the import" });
  await expect(box).toContainText("/Season 1/E01.mkv");
  await expect(box).toContainText("another file");
  await expect(box).toContainText("import again");
  await button(page, "Close").click();

  await open(page, first, 1);
  await button(page, "Records").click();
  await page.locator("#import").setInputFiles(records);
  await expect(status(page)).toContainText("Imported 1 file");
  await expect(button(page, /^Accepted/)).toContainText("2");
  await expect(page.getByText("file changed")).toHaveCount(0);
});

test("the site's policy holds in the page, in the worker and in a frame", async ({ page }) => {
  // In a turn of its own: what the test runs directly is not held to the policy.
  const refused = () =>
    new Promise<boolean>((done) =>
      setTimeout(() => {
        try {
          (0, eval)("1");
          done(false);
        } catch {
          done(true);
        }
      }),
    );
  expect(await page.evaluate(refused)).toBe(true);
  const [worker] = page.workers();
  expect(await worker.evaluate(refused)).toBe(true);

  // Another site's page with this one in a frame, to have its buttons pressed unseen.
  const site = createServer((_, response) => {
    const frame = `<iframe src="${new URL("/", page.url())}"></iframe>`;
    response.writeHead(200, { "content-type": "text/html" }).end(frame);
  });
  await new Promise<void>((done) => site.listen(0, "127.0.0.1", done));
  try {
    const other = await page.context().newPage();
    const asked: string[] = [];
    other.on("request", (request) => asked.push(request.url()));
    await other.goto(`http://127.0.0.1:${(site.address() as AddressInfo).port}/`);
    await expect.poll(() => asked).toContain(new URL("/", page.url()).href);
    // Shown, it would ask for its script at once.
    await other.waitForTimeout(1000);
    expect(asked).not.toContain(new URL("/start-page.js", page.url()).href);
  } finally {
    site.close();
  }
});
