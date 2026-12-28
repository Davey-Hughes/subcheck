// Opening files: the header's button with its menu, and folders and files dropped on the page.
import { mkdirSync, readdirSync, readFileSync, symlinkSync, writeFileSync } from "node:fs";
import { basename, join } from "node:path";
import { expect, type Page } from "@playwright/test";
import {
  choose,
  contrast,
  episode,
  FakeServer,
  fixture,
  folder,
  open,
  opener,
  rows,
  scanned,
  test,
  useServer,
  visit,
} from "./helpers.js";

let llm: FakeServer;
test.beforeEach(async ({ page }) => {
  llm = await FakeServer.start();
  await visit(page);
});
test.afterEach(() => llm.stop());

const button = (page: Page, name: string) => page.getByRole("button", { name, exact: true });
const menu = (page: Page) => page.getByRole("menu", { name: "Open…" });
const entry = (page: Page, name: string) => page.getByRole("menuitem", { name, exact: true });
const status = (page: Page) => page.locator("footer").getByRole("status");
const wording = (page: Page) => page.getByRole("textbox", { name: "Your wording" });
const hint = (page: Page) => page.getByText("Drop to open");
const counts = (page: Page) => page.getByRole("banner").locator("p");

/** Has the browser give the folder `name`, with E01.mkv, where a folder is asked for. */
async function pickable(page: Page, name: string) {
  await page.evaluate(
    async ([name, bytes]) => {
      const root = await navigator.storage.getDirectory();
      const show = await root.getDirectoryHandle(name, { create: true });
      const out = await (await show.getFileHandle("E01.mkv", { create: true })).createWritable();
      await out.write(new Uint8Array(bytes));
      await out.close();
      const showDirectoryPicker = async () => {
        // A browser opens its box only for something the person has just done.
        if (!navigator.userActivation.isActive) throw new Error("nobody asked");
        return show;
      };
      Object.assign(window, { showDirectoryPicker });
    },
    [name, [...fixture("typos.mkv")]] as const,
  );
}

/** A file or a folder on the disk, as a test hands it to a browser that takes no path. */
type Thing = { name: string; bytes?: number[]; inside?: Thing[] };

const thing = (path: string): Thing => {
  const name = basename(path);
  try {
    return { name, inside: readdirSync(path).map((inside) => thing(join(path, inside))) };
  } catch {
    return { name, bytes: [...readFileSync(path)] };
  }
};

/**
 * A drag of what is at `paths`, or of `text`, from outside the page. Chromium is handed the paths
 * themselves, and does the rest as for any drag. Firefox has no way to be handed any: the events are
 * made up, with a list of files as the browser itself makes it of Files where only files are dragged,
 * and with stand-ins for its entries where a folder is.
 */
async function drag(page: Page, dragged: { paths?: string[]; text?: string }) {
  const { paths = [], text } = dragged;
  if (page.context().browser()!.browserType().name() === "chromium") {
    const session = await page.context().newCDPSession(page);
    const items = text === undefined ? [] : [{ mimeType: "text/plain", data: text }];
    const data = { items, files: paths, dragOperationsMask: 1 };
    const send = (type: "dragEnter" | "dragOver" | "drop", x: number, y: number) =>
      session.send("Input.dispatchDragEvent", { type, x, y, data });
    return {
      over: async (x: number, y: number) => {
        await send("dragEnter", x, y);
        await send("dragOver", x, y);
      },
      drop: (x: number, y: number) => send("drop", x, y),
    };
  }
  const things = paths.map(thing);
  const send = (types: string[], x: number, y: number) =>
    page.evaluate(
      ([types, x, y, things, text]) => {
        type Entry = { name: string; bytes?: number[]; inside?: Entry[] };
        const file = ({ name, bytes }: Entry) => new File([new Uint8Array(bytes!)], name);
        const standIn = (of: Entry): object => ({
          name: of.name,
          isFile: !of.inside,
          isDirectory: !!of.inside,
          file: (done: (file: File) => void) => done(file(of)),
          createReader: () => {
            const left = (of.inside ?? []).map(standIn);
            // A browser gives a hundred at a time.
            return { readEntries: (done: (some: object[]) => void) => done(left.splice(0, 100)) };
          },
        });
        const at = document.elementFromPoint(x, y)!;
        const state = window as unknown as { over?: Element };
        for (const type of types) {
          const init = { bubbles: true, cancelable: true };
          let event: Event;
          if (things.some((thing) => thing.inside)) {
            const items = things.map((thing) => ({
              kind: "file",
              getAsFile: () => new File([], thing.name),
              webkitGetAsEntry: () => standIn(thing),
            }));
            const dataTransfer = { types: ["Files"], items };
            event = Object.defineProperty(new Event(type, init), "dataTransfer", { value: dataTransfer });
          } else {
            const dataTransfer = new DataTransfer();
            for (const thing of things) dataTransfer.items.add(file(thing));
            if (text !== null) dataTransfer.setData("text/plain", text);
            event = new DragEvent(type, { ...init, dataTransfer });
          }
          const taken = !at.dispatchEvent(event);
          // One not taken has the browser open the file in place of the page.
          if (type === "drop" && things.length > 0 && !taken) location.href = "about:blank";
          if (type === "dragenter" && state.over !== at) {
            state.over?.dispatchEvent(new DragEvent("dragleave", { bubbles: true, relatedTarget: at }));
            state.over = at;
          }
        }
      },
      [types, x, y, things, text ?? null] as const,
    );
  return {
    over: (x: number, y: number) => send(["dragenter", "dragover"], x, y),
    drop: (x: number, y: number) => send(["drop"], x, y),
  };
}

/** Drops what is at `paths` in the middle of the page. */
async function drop(page: Page, ...paths: string[]) {
  const { width, height } = page.viewportSize()!;
  const files = await drag(page, { paths });
  await files.over(width / 2, height / 2);
  await files.drop(width / 2, height / 2);
}

/**
 * Counts the drops that the page leaves to the browser, which then opens the file in its place: a
 * made-up drag may not get that far.
 */
const watch = (page: Page) =>
  page.evaluate(() => {
    const state = Object.assign(window, { left: 0 });
    for (const type of ["dragover", "drop"]) {
      window.addEventListener(type, (event) => {
        state.left += Number(!event.defaultPrevented);
      });
    }
  });
/** Whether the page is the one that was watched still, and has left none to the browser. */
const isSafe = (page: Page) => page.evaluate(() => (window as { left?: number }).left === 0);

test("Open… is beside the name, and a menu of the ways to open files", async ({ page }, info) => {
  const first = page.getByRole("banner").getByRole("button").first();
  await expect(first).toHaveAccessibleName("Open…");
  await expect(first).toHaveAttribute("aria-haspopup", "menu");
  await expect(first).toHaveAttribute("aria-expanded", "false");
  await expect(menu(page)).toBeHidden();
  await opener(page).click();
  await expect(first).toHaveAttribute("aria-expanded", "true");
  await expect(menu(page).getByRole("menuitem")).toHaveText(["Folder…", "Files…"]);
  // Its button closes it too.
  await opener(page).click();
  await expect(menu(page)).toBeHidden();

  // Right of the name, at the same place whatever the words under that say.
  const name = page.getByRole("heading", { level: 1 });
  const beside = async () => {
    const [of, at] = [(await name.boundingBox())!, (await opener(page).boundingBox())!];
    expect(at.x - (of.x + of.width)).toBeGreaterThanOrEqual(0);
    expect(at.x - (of.x + of.width)).toBeLessThan(16);
    expect(Math.abs(at.y + at.height / 2 - (of.y + of.height / 2))).toBeLessThan(3);
  };
  await beside();
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  await beside();
  await page.setViewportSize({ width: 900, height: 700 });
  await beside();
  await expect(page.getByRole("banner").getByRole("button")).toHaveText([
    "Sidebar",
    /^Open…/,
    "Scan",
    "Download Fixes",
    "Records",
    "Settings",
    "?",
  ]);
});

test("the menu is used by the keys", async ({ page }) => {
  const [folders, files] = [entry(page, "Folder…"), entry(page, "Files…")];
  for (const key of ["Enter", "Space", "ArrowDown"]) {
    await opener(page).focus();
    await page.keyboard.press(key);
    await expect(folders).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(menu(page)).toBeHidden();
    await expect(opener(page)).toBeFocused();
  }
  await page.keyboard.press("ArrowDown");
  await expect(folders).toBeFocused();
  for (const [key, to] of [
    ["ArrowDown", files],
    ["ArrowDown", folders],
    ["ArrowUp", files],
    ["ArrowUp", folders],
    ["End", files],
    ["Home", folders],
  ] as const) {
    await page.keyboard.press(key);
    await expect(to).toBeFocused();
  }
  // On to what is after the button in the header: Scan is off while nothing is open.
  await page.keyboard.press("Tab");
  await expect(menu(page)).toBeHidden();
  await expect(button(page, "Records")).toBeFocused();

  await opener(page).focus();
  await page.keyboard.press("Enter");
  await expect(folders).toBeFocused();
  await page.keyboard.press("ArrowDown");
  let boxes = 0;
  page.on("filechooser", () => {
    boxes += 1;
  });
  for (const [n, key] of ["Enter", "Space"].entries()) {
    await expect(files).toBeFocused();
    await page.keyboard.press(key);
    await expect.poll(() => boxes).toBe(n + 1);
    await expect(menu(page)).toBeHidden();
    await expect(opener(page)).toBeFocused();
    await page.keyboard.press("ArrowDown");
    await expect(folders).toBeFocused();
    await page.keyboard.press("End");
  }
});

test("the list's keys wait while the menu is open", async ({ page }, info) => {
  await page.setViewportSize({ width: 900, height: 700 });
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  await opener(page).click();
  await expect(entry(page, "Folder…")).toBeFocused();
  for (const key of ["j", "a", "r", "c", "e", "?", "/"]) await page.keyboard.press(key);
  await page.waitForTimeout(300);
  await expect(menu(page)).toBeVisible();
  await expect(counts(page)).toContainText("2 to review · 0 accepted · 0 rejected");
  await expect(rows(page).first()).toHaveAttribute("aria-selected", "true");
  await expect(page.locator("footer").getByRole("alert")).toHaveCount(0);
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(wording(page)).toHaveCount(0);
  await page.keyboard.press("Escape");
  await page.keyboard.press("a");
  await expect(counts(page)).toContainText("1 to review · 1 accepted");

  // A press beside it closes it, and does what it is for.
  await opener(page).click();
  await expect(menu(page)).toBeVisible();
  await rows(page).first().click({ position: { x: 300, y: 10 } });
  await expect(menu(page)).toBeHidden();
  await expect(rows(page).first()).toHaveAttribute("aria-selected", "true");
  // It lies over the sidebar, which closes as it opens.
  await button(page, "Sidebar").click();
  await expect(page.locator("#sidebar")).toBeFocused();
  await opener(page).click();
  await expect(menu(page)).toBeVisible();
  await expect(page.locator("#sidebar")).toBeHidden();
});

test("the menu closes as a wording begins", async ({ page }, info) => {
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  // At once, so that the menu is open before the page hears that the wording is.
  await page.evaluate(() => {
    const press = (name: string) =>
      [...document.querySelectorAll("button")].find((b) => b.textContent!.startsWith(name))!.click();
    press("Edit Wording…");
    press("Open…");
  });
  await expect(wording(page)).toBeFocused();
  await expect(menu(page)).toBeHidden();
  await expect(opener(page)).toBeDisabled();
  await expect(opener(page)).toHaveAttribute("title", "Accept or cancel your wording first");
  await expect(opener(page)).toHaveAttribute("aria-expanded", "false");
  // It is not open again with the button on again.
  await page.keyboard.press("Escape");
  await expect(opener(page)).toBeEnabled();
  await expect(menu(page)).toBeHidden();
});

test("the menu marks the one entry that the mouse or a key is on", async ({ page }) => {
  const [folders, files] = [entry(page, "Folder…"), entry(page, "Files…")];
  const ground = (of: typeof files) => of.evaluate((it) => getComputedStyle(it).backgroundColor);
  for (const colorScheme of ["light", "dark"] as const) {
    await page.emulateMedia({ colorScheme });
    await opener(page).click();
    await files.hover();
    await expect(files).toBeFocused();
    expect(await ground(files)).not.toBe(await ground(folders));
    expect(await contrast(files)).toBeGreaterThanOrEqual(4.5);
    // A key goes on from there, and takes the mark with it.
    await page.keyboard.press("ArrowUp");
    await expect(folders).toBeFocused();
    expect(await ground(folders)).not.toBe(await ground(files));
    await page.keyboard.press("Escape");
    // For the mouse to come to the entry again.
    await page.mouse.move(0, 0);
  }
});

test("a mouse at rest leaves the menu to the keys", async ({ page }) => {
  await pickable(page, "Show");
  await choose(page, "Folder…");
  await expect(status(page)).toHaveText("1 file is open.");
  // Low enough for the menu to scroll, which brings another entry under the mouse.
  await page.setViewportSize({ width: 900, height: 110 });
  const [folders, again] = [entry(page, "Folder…"), entry(page, "Open Show Again")];
  const settle = () => page.evaluate(() => new Promise((done) => setTimeout(done, 200)));
  await opener(page).click();
  await folders.hover();
  await page.keyboard.press("End");
  await settle();
  await expect(again).toBeFocused();
  await page.keyboard.press("Escape");

  // Nor does an entry that appears under it take the focus from the first.
  await page.setViewportSize({ width: 900, height: 700 });
  await opener(page).click();
  const at = (await entry(page, "Files…").boundingBox())!;
  await page.keyboard.press("Escape");
  await page.mouse.move(at.x + 20, at.y + at.height / 2);
  await opener(page).focus();
  await page.keyboard.press("Enter");
  await settle();
  await expect(folders).toBeFocused();
});

test("a press between the menu's entries keeps the keys in it", async ({ page }) => {
  await opener(page).click();
  await expect(entry(page, "Folder…")).toBeFocused();
  const { x, y, width } = (await menu(page).boundingBox())!;
  await page.mouse.click(x + width / 2, y + 3);
  await expect(menu(page)).toBeVisible();
  await page.keyboard.press("ArrowDown");
  await expect(entry(page, "Files…")).toBeFocused();
  // Firefox has a find box of its own on this key, which would take the next ones and the focus.
  for (const key of ["/", "f", "e", "Home"]) await page.keyboard.press(key);
  await expect(entry(page, "Folder…")).toBeFocused();
});

test("the menu's mark is there with the system's own colors", async ({ page }) => {
  await page.emulateMedia({ forcedColors: "active" });
  await opener(page).click();
  const files = entry(page, "Files…");
  await files.hover();
  await expect(files).toBeFocused();
  await expect(files).toHaveCSS("outline-style", "solid");
});

test("a long name does not take the menu past the page", async ({ page }, info) => {
  const name = "Show".padEnd(100, "e");
  await pickable(page, name);
  await choose(page, "Folder…");
  await expect(status(page)).toHaveText("1 file is open.");
  // The review's own name is as long, and the button comes after it.
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), name, { "E01.mkv": "typos.mkv" }), 1, 2);
  const again = entry(page, `Open ${name} Again`);
  for (const width of [360, 768, 769, 960, 961, 1440]) {
    await page.setViewportSize({ width, height: 740 });
    await opener(page).click();
    await expect(again).toHaveAttribute("title", `Open ${name} Again`);
    await expect(menu(page)).toBeInViewport({ ratio: 1 });
    await expect(again).toBeInViewport({ ratio: 1 });
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(width);
    await page.keyboard.press("Escape");
  }
});

test("both entries reach the browser's box", async ({ page }, info) => {
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv", "S/E02.mkv": "srt.mkv" });
  let chosen = page.waitForEvent("filechooser");
  await choose(page, "Files…");
  await (await chosen).setFiles(join(show, "E01.mkv"));
  await expect(status(page)).toHaveText("1 file is open.");
  // The box of a browser that has none for folders alone.
  await page.evaluate(() => Reflect.deleteProperty(window, "showDirectoryPicker"));
  chosen = page.waitForEvent("filechooser");
  await choose(page, "Folder…");
  await (await chosen).setFiles(show);
  await expect(status(page)).toHaveText("3 files are open.");
  await pickable(page, "Other");
  await choose(page, "Folder…");
  await expect(status(page)).toHaveText("4 files are open.");
});

test("a dropped file is opened", async ({ page }, info) => {
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" });
  await watch(page);
  await drop(page, join(show, "E01.mkv"));
  await expect(status(page)).toHaveText("1 file is open.");
  // By the path it has when it is picked: it is the same file.
  await page.locator("#files").setInputFiles(join(show, "E01.mkv"));
  await useServer(page, llm.url);
  await button(page, "Scan").click();
  await expect(rows(page)).toHaveCount(2);
  await expect(episode(page, "E01")).toHaveAttribute("title", "/E01.mkv");
  expect(await isSafe(page)).toBe(true);
});

test("dropped folders and files are opened as one, by the paths they have when picked", async ({ page, browserName }, info) => {
  await useServer(page, llm.url);
  const show = folder(info.outputPath(), "Show", {
    "E01.mkv": "typos.mkv",
    "Extras/E02.mkv": "srt.mkv",
    "._E03.mkv": "typos.mkv",
    ".Trash-1000/E04.mkv": "typos.mkv",
  });
  writeFileSync(join(show, "notes.txt"), "");
  const film = folder(info.outputPath(), "Films", { "Film.mkv": "typos.mkv" });
  await drop(page, show, join(film, "Film.mkv"), join(show, "notes.txt"));
  await expect(status(page)).toHaveText("3 files are open.");
  await button(page, "Scan 3 Files").click();
  await expect(episode(page, "E01")).toHaveAttribute("title", "/Show/E01.mkv");
  await expect(episode(page, "E02")).toHaveAttribute("title", "/Show/Extras/E02.mkv");
  await expect(episode(page, "Film")).toHaveAttribute("title", "/Film.mkv");
  await expect(button(page, "Scan 3 Files")).toBeVisible();

  // The records are found again by a box.
  await visit(page);
  await open(page, show, 2);
  await expect(rows(page)).toHaveCount(2);

  // As a picked one is, where a folder can be remembered.
  if (browserName !== "chromium") return;
  await choose(page, "Open Show Again");
  await expect(status(page)).toHaveText("2 files are open.");
});

test("all of a large folder is opened, where a browser gives it in parts", async ({ page }, info) => {
  const names = Array.from({ length: 230 }, (_, n) => [`E${n + 1}.mkv`, "typos.mkv"]);
  const show = folder(info.outputPath(), "Show", Object.fromEntries(names));
  // Chrome and Edge have another way, which gives it whole.
  await page.evaluate(() => {
    Reflect.deleteProperty(DataTransferItem.prototype, "getAsFileSystemHandle");
  });
  await drop(page, show);
  await expect(status(page)).toHaveText("230 files are open.");
});

test("two of one name dropped together are not opened, and that is said", async ({ page }, info) => {
  const first = folder(info.outputPath("A"), "Season 1", { "E01.mkv": "typos.mkv" });
  const second = folder(info.outputPath("B"), "Season 1", { "E01.mkv": "bench.mkv" });
  await open(page, folder(info.outputPath(), "Show", { "E05.mkv": "typos.mkv" }), 1);
  for (const [one, other, name] of [
    [first, second, "Season 1"],
    [join(first, "E01.mkv"), join(second, "E01.mkv"), "E01.mkv"],
  ]) {
    await drop(page, one, other);
    await expect(status(page)).toHaveText(
      `Nothing was opened: two of what you dropped seem to have one name, ${name}, and the page ` +
        "could not tell their files apart. Open and scan one, then the other.",
    );
    // What was open still is, and no more.
    await expect(button(page, "Scan")).toBeEnabled();
  }
  await drop(page, first);
  await expect(status(page)).toHaveText("2 files are open.");
});

/** Has the page be without handles of folders, as Brave is, which is made of Chromium. */
const withoutHandles = (page: Page) =>
  page.addInitScript(() => {
    Reflect.deleteProperty(DataTransferItem.prototype, "getAsFileSystemHandle");
    Reflect.deleteProperty(window, "showDirectoryPicker");
  });

for (const [where, handles] of [["", true], [", in a browser without handles", false]] as const) {
  test(`a name that Chrome gives to a second of one name is told from a real one${where}`, async ({ page, browserName }, info) => {
    if (!handles) {
      await withoutHandles(page);
      await visit(page);
    }
    const copy = { "Film.mkv": "typos.mkv" };
    const real = folder(info.outputPath("A"), "Films", {
      ...copy,
      "Film (1).mkv": "srt.mkv",
      "Film (2).mkv": "srt.mkv",
      "Film (1999).mkv": "srt.mkv",
      "Other.mkv": "srt.mkv",
    });
    const [film, first, second, year, other] = [
      "Film.mkv",
      "Film (1).mkv",
      "Film (2).mkv",
      "Film (1999).mkv",
      "Other.mkv",
    ].map((name) => join(real, name));
    const again = join(folder(info.outputPath("B"), "Films", copy), "Film.mkv");
    const third = join(folder(info.outputPath("C"), "Films", copy), "Film.mkv");
    const refused = async (...paths: string[]) => {
      await drop(page, ...paths);
      await expect(status(page)).toContainText("seem to have one name, Film.mkv, and");
      await visit(page);
    };
    const opened = async (...paths: string[]) => {
      await drop(page, ...paths);
      await expect(status(page)).toHaveText(`${paths.length} files are open.`);
      await visit(page);
    };
    await refused(film, again, third);
    // The browser goes past a number that is taken.
    await refused(film, first, again);
    await refused(film, second, again);
    // It starts at 1, so these are the files' own.
    await opened(film, second, other);
    await opened(film, year);
    // This one could be either, in a browser that numbers them.
    if (browserName === "chromium") await refused(film, first);
    else await opened(film, first);
  });

  test(`a folder dropped with a file of its name is not opened by a name it does not have${where}`, async ({ page, browserName }, info) => {
    if (!handles) {
      await withoutHandles(page);
      await visit(page);
    }
    const show = folder(info.outputPath("A"), "Show", { "E01.mkv": "typos.mkv" });
    const file = info.outputPath("B", "Show");
    mkdirSync(info.outputPath("B"));
    writeFileSync(file, "");
    await drop(page, file, show);
    if (browserName === "chromium") {
      await expect(status(page)).toContainText("Nothing was opened: two of what you dropped seem to have one name, Show,");
    } else {
      // Its own name is what it comes by.
      await expect(status(page)).toHaveText("1 file is open.");
    }
    await opener(page).click();
    await expect(menu(page).getByRole("menuitem")).toHaveText(["Folder…", "Files…"]);

    // Two that would not be opened in any case are in nobody's way.
    await visit(page);
    const notes = ["C", "D"].map((at) => {
      mkdirSync(info.outputPath(at));
      writeFileSync(info.outputPath(at, "notes.txt"), "");
      return info.outputPath(at, "notes.txt");
    });
    await drop(page, ...notes, show);
    await expect(status(page)).toHaveText("1 file is open.");

    // A link that leads nowhere takes the name too, and there is no more of it than that.
    if (browserName !== "chromium") return;
    await visit(page);
    const [link, film] = [info.outputPath("C", "Show"), info.outputPath("C", "Film.mkv")];
    for (const path of [link, film]) symlinkSync(info.outputPath("nowhere"), path);
    await drop(page, link, show);
    await expect(status(page)).toContainText("Nothing was opened: two of what you dropped seem to have one name, Show,");
    await drop(page, film);
    await expect(status(page)).toHaveText(/^The browser could not read Film\.mkv, so that is left out\./);
  });
}

test("a drop is opened on a page that came by plain http", async ({ page, baseURL }, info) => {
  // A browser gives such a page less, and Chromium ends one that asks a dropped thing for its handle.
  await page.context().route("http://plain.test/**", async (route) => {
    const url = route.request().url().replace("http://plain.test", baseURL!);
    await route.fulfill({ response: await route.fetch({ url }) });
  });
  await page.goto("http://plain.test/");
  await expect(opener(page)).toBeEnabled();
  expect(await page.evaluate(() => isSecureContext)).toBe(false);
  const show = folder(info.outputPath("A"), "Show", { "E01.mkv": "typos.mkv" });
  await drop(page, show, folder(info.outputPath("B"), "Show", { "E01.mkv": "typos.mkv" }));
  await expect(status(page)).toContainText("Nothing was opened: two of what you dropped seem to have one name, Show,");
  await drop(page, show);
  await expect(status(page)).toHaveText("1 file is open.");
});

test("a drop closes the menu, whatever comes of it", async ({ page }, info) => {
  await useServer(page, llm.url);
  const show = folder(info.outputPath("A"), "Show", { "E01.mkv": "typos.mkv" });
  await scanned(page, show, 1, 2);
  const other = folder(info.outputPath("B"), "Show", { "E01.mkv": "srt.mkv" });
  await opener(page).click();
  await expect(entry(page, "Folder…")).toBeFocused();
  await drop(page, show, other);
  await expect(status(page)).toContainText("Nothing was opened");
  await expect(menu(page)).toBeHidden();
  await expect(opener(page)).toBeFocused();
  // The list has its keys again.
  await page.keyboard.press("a");
  await expect(counts(page)).toContainText("1 to review · 1 accepted");

  await opener(page).click();
  await expect(menu(page)).toBeVisible();
  await drop(page, folder(info.outputPath(), "Third", { "E03.mkv": "srt.mkv" }));
  await expect(status(page)).toHaveText("2 files are open.");
  await expect(menu(page)).toBeHidden();
});

test("a drop with no MKV file in it says so", async ({ page }, info) => {
  const show = info.outputPath("Show");
  mkdirSync(show);
  writeFileSync(join(show, "notes.txt"), "");
  await watch(page);
  await drop(page, join(show, "notes.txt"));
  await expect(status(page)).toHaveText("There are no MKV files there.");
  await drop(page, show);
  await expect(status(page)).toHaveText("There are no MKV files in Show.");
  expect(await isSafe(page)).toBe(true);
});

test("what cannot be read of a drop is named, and the rest is opened", async ({ page, browserName }, info) => {
  test.skip(browserName !== "chromium", "there the folder is a stand-in in any case");
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" });
  // As of a folder the browser gives no handle for, on a disk that has gone.
  await page.evaluate(() => {
    const item = DataTransferItem.prototype;
    const get = item.webkitGetAsEntry;
    const gone = (_: unknown, failed: (error: DOMException) => void) =>
      failed(new DOMException("gone", "NotFoundError"));
    Object.assign(item, {
      getAsFileSystemHandle: () => Promise.reject(new DOMException("not this one", "AbortError")),
      webkitGetAsEntry(this: DataTransferItem) {
        const entry = get.call(this);
        if (!entry?.isDirectory) return entry;
        return { isDirectory: true, name: entry.name, createReader: () => ({ readEntries: gone }) };
      },
    });
  });
  const film = folder(info.outputPath(), "Films", { "Film.mkv": "typos.mkv" });
  const unread = "The browser could not read Show, so that is left out.";
  await drop(page, show);
  await expect(status(page)).toHaveText(new RegExp(`^${unread}`));
  await drop(page, show, join(film, "Film.mkv"));
  await expect(status(page)).toHaveText(new RegExp(`^1 file is open\\. ${unread}`));
});

test("the page shows that files can be dropped while they are over it", async ({ page }, info) => {
  await useServer(page, llm.url);
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" });
  await scanned(page, show, 1, 2);
  // How often it came and went.
  await page.evaluate(() => {
    const state = Object.assign(window, { changes: 0 });
    new MutationObserver((changes) => {
      const nodes = changes.flatMap((change) => [...change.addedNodes, ...change.removedNodes]);
      state.changes += nodes.filter((n) => n instanceof Element && n.matches(".drop")).length;
    }).observe(document.body, { childList: true, subtree: true });
  });
  const changes = () => page.evaluate(() => (window as unknown as { changes: number }).changes);
  const files = await drag(page, { paths: [show] });
  await expect(hint(page)).toHaveCount(0);
  for (const [x, y] of [[30, 20], [100, 300], [600, 100], [600, 105], [1000, 300], [600, 715]]) {
    await files.over(x, y);
    await expect(hint(page)).toBeVisible();
  }
  expect(await changes()).toBe(1);
  await files.drop(600, 300);
  await expect(hint(page)).toHaveCount(0);

  // The last thing a page hears of a drag that leaves the window, or that Escape ends.
  await files.over(600, 300);
  await expect(hint(page)).toBeVisible();
  await page.evaluate(() => {
    const at = document.elementFromPoint(600, 300)!;
    at.dispatchEvent(new DragEvent("dragleave", { bubbles: true }));
  });
  await expect(hint(page)).toHaveCount(0);

  // It hears nothing where what the drag was over has gone from it.
  await files.over(600, 310);
  await files.over(600, 300);
  await expect(hint(page)).toBeVisible();
  await page.mouse.move(500, 300);
  await expect(hint(page)).toHaveCount(0);
});

test("a drop while a wording is written opens nothing, keeps it and says why", async ({ page }, info) => {
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  const other = folder(info.outputPath(), "Other", { "E05.mkv": "srt.mkv" });
  await watch(page);
  await button(page, "Edit Wording…").click();
  await wording(page).fill("Half a wor");
  const { x, y } = (await wording(page).boundingBox())!;
  const files = await drag(page, { paths: [other] });
  // The field would take a file's name, or the browser the file.
  await files.over(x + 20, y + 10);
  await expect(hint(page)).toHaveCount(0);
  await files.drop(x + 20, y + 10);
  await expect(status(page)).toHaveText("Accept or cancel your wording first");
  await expect(wording(page)).toHaveValue("Half a wor");
  await expect(wording(page)).toBeFocused();
  expect(await isSafe(page)).toBe(true);
  await page.keyboard.press("Enter");
  await expect(counts(page)).toContainText("1 to review · 1 accepted");
  await expect(status(page)).not.toHaveText("Accept or cancel your wording first");
  await expect(button(page, "Scan")).toBeVisible();
});

test("a drop while a scan runs opens nothing, and says why until it ends", async ({ page }, info) => {
  await useServer(page, llm.url);
  await open(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
  let go = () => {};
  llm.hold = new Promise<void>((done) => {
    go = done;
  });
  await button(page, "Scan").click();
  await expect.poll(() => llm.chats).toBe(1);
  await drop(page, folder(info.outputPath(), "Other", { "E05.mkv": "srt.mkv" }));
  await expect(status(page)).toHaveText("Wait for the scan to end, or cancel it, first");
  go();
  await expect(rows(page)).toHaveCount(2);
  await expect(button(page, "Scan")).toBeVisible();
  await expect(status(page)).not.toHaveText("Wait for the scan to end, or cancel it, first");
});

test("a drop does not wait for a scan that broke off", async ({ page }, info) => {
  await useServer(page, llm.url);
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" });
  await open(page, show, 1);
  let go = () => {};
  llm.hold = new Promise<void>((done) => {
    go = done;
  });
  await button(page, "Scan").click();
  await expect.poll(() => llm.chats).toBe(1);
  const [worker] = page.workers();
  await worker.evaluate(() => {
    const clearTimeout = () => {
      throw new Error("broken");
    };
    Object.assign(globalThis, { clearTimeout });
  });
  go();
  await expect(page.getByRole("alert")).toContainText("Reload the page: your records are kept.");
  await watch(page);
  await drop(page, show);
  await expect(status(page)).not.toContainText("Wait for the scan to end");
  expect(await isSafe(page)).toBe(true);
});

test("a drop over a box opens nothing, and does not leave the page", async ({ page }, info) => {
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" });
  await watch(page);
  await button(page, "Records").click();
  const box = page.getByRole("dialog", { name: "Records" });
  await expect(box).toBeVisible();
  const { x, y } = (await box.boundingBox())!;
  const files = await drag(page, { paths: [join(show, "E01.mkv")] });
  // In the box, and beside it.
  for (const [left, top] of [[x + 40, y + 20], [10, 10]]) {
    await files.over(left, top);
    await files.drop(left, top);
    await page.waitForTimeout(300);
    await expect(hint(page)).toHaveCount(0);
    await expect(box).toBeVisible();
    await expect(status(page)).toHaveText("");
    expect(await isSafe(page)).toBe(true);
  }
  await button(page, "Close").click();
  await expect(button(page, "Scan")).toBeDisabled();
});

test("a file input takes what is dropped on it itself", async ({ page, browserName }, info) => {
  test.skip(browserName !== "chromium", "only a drag of the browser's own fills an input");
  await button(page, "Records").click();
  const input = page.locator("#import");
  await input.evaluate((e: HTMLInputElement) => {
    e.hidden = false;
  });
  const { x, y } = (await input.boundingBox())!;
  const path = info.outputPath("records.db");
  writeFileSync(path, "no database");
  const files = await drag(page, { paths: [path] });
  await files.over(x + 5, y + 5);
  await files.drop(x + 5, y + 5);
  // The import has it, and says what is wrong with it.
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(page.locator("footer .failed")).not.toBeEmpty();
});

test("text dragged into a field goes there", async ({ page, browserName }, info) => {
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  const find = page.getByRole("searchbox", { name: "Find" });
  const { x, y } = (await find.boundingBox())!;
  // A page that takes it for itself says so by preventing what a browser does with it.
  await page.evaluate(() => {
    const state = Object.assign(window, { taken: 0 });
    for (const type of ["dragenter", "dragover", "drop"]) {
      window.addEventListener(type, (event) => {
        state.taken += Number(event.defaultPrevented);
      });
    }
  });
  const text = await drag(page, { text: "before" });
  await text.over(x + 20, y + 10);
  await expect(hint(page)).toHaveCount(0);
  await text.drop(x + 20, y + 10);
  expect(await page.evaluate(() => (window as unknown as { taken: number }).taken)).toBe(0);
  if (browserName === "chromium") await expect(find).toHaveValue("before");
});
