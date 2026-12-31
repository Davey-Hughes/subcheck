import { expect, type BrowserContext, type Page } from "@playwright/test";
import { dropdown, FakeServer, fixture, folder, open as openFiles, palettes, pick, rows, saveSettings as save, scanned, test as base, visit } from "./helpers.js";

const test = base.extend<{ delayPrimarySettingsEvents: boolean }>({
  delayPrimarySettingsEvents: [false, { option: true }],
});

const entry = "subcheck-settings";
const button = (page: Page, name: string) => page.getByRole("button", { name, exact: true });
const settings = (page: Page) => page.getByRole("dialog", { name: "Settings" });
const modelField = (page: Page) => settings(page).getByRole("combobox", { name: "Model" });
const key = (page: Page) => settings(page).locator("input[name=key]");
const langs = (page: Page) => settings(page).locator("input[name=langs]");
const status = (page: Page) => page.locator("footer").getByRole("status");
const stored = (page: Page) => page.evaluate((name) => localStorage.getItem(name), entry);

async function open(page: Page) {
  await button(page, "Settings").click();
  await expect(modelField(page)).toBeEditable();
}

async function secondTab(context: BrowserContext, { delayStorage = false } = {}) {
  const second = await context.newPage();
  if (delayStorage) await delaySettingsEvents(second);
  await second.goto("/");
  await expect(second.getByRole("alert")).toContainText("open in another tab");
  return second;
}

async function erase(page: Page) {
  await button(page, "Records").click();
  await button(page, "Erase Everything").click();
  await button(page, "Erase It All").click();
}

async function holdLock(page: Page) {
  await page.evaluate((name) => new Promise<void>((held) => {
    void navigator.locks.request(name, () => new Promise<void>((release) => {
      Object.assign(window, { releaseSettingsLock: release });
      held();
    }));
  }), entry);
  return () => page.evaluate(() => Reflect.get(window, "releaseSettingsLock")());
}

async function queued(page: Page, count: number) {
  await expect.poll(() => page.evaluate(async (name) =>
    (await navigator.locks.query()).pending?.filter((lock) => lock.name === name).length, entry),
  ).toBe(count);
}

async function delaySettingsEvents(page: Page) {
  // Install before the app's listener so the browser cannot deliver an event to it first.
  await page.addInitScript((name) => {
    const events: StorageEvent[] = [];
    const delay = (event: StorageEvent) => {
      if (event.key === name || event.key === null) {
        events.push(event);
        event.stopImmediatePropagation();
      }
    };
    window.addEventListener("storage", delay, true);
    Object.assign(window, {
      hasDelayedSettingsWrite: () => events.some((event) => event.newValue !== null),
      deliverSettingsEvents: (writesOnly: boolean) => {
        window.removeEventListener("storage", delay, true);
        events.filter((event) => !writesOnly || event.newValue !== null)
          .forEach((event) => window.dispatchEvent(new StorageEvent("storage", {
            key: event.key,
            oldValue: event.oldValue,
            newValue: event.newValue,
            storageArea: event.storageArea,
            url: event.url,
          })));
      },
    });
  }, entry);
}

function deliverSettingsEvents(page: Page, writesOnly = false) {
  return page.evaluate((writesOnly) => Reflect.get(window, "deliverSettingsEvents")(writesOnly), writesOnly);
}

test.beforeEach(async ({ page, delayPrimarySettingsEvents }) => {
  if (delayPrimarySettingsEvents) await delaySettingsEvents(page);
  await visit(page);
});

test("a saved palette leaves the other tab typing its model", async ({ page, context }) => {
  const second = await secondTab(context);
  await open(page);
  await open(second);
  const model = modelField(second);
  await model.fill("draft-model");
  await pick(page, "Palette", palettes.tritan);
  await save(page);
  await expect(second.locator("html")).toHaveAttribute("data-palette", "tritan");
  await expect(model).toHaveValue("draft-model");
  await expect(model).toBeFocused();
  await save(second);
  await open(page);
  await expect(modelField(page)).toHaveValue("draft-model");
  await expect(dropdown(page, "Palette")).toHaveAccessibleName(`Palette ${palettes.tritan}`);
});

test("conflict choices apply to one field and Save rechecks the reviewed values", async ({ page, context }) => {
  const second = await secondTab(context);
  await open(page);
  await open(second);
  await modelField(second).fill("mine-model");
  await key(second).fill("sk-mine-fake");
  await langs(second).fill("jpn");
  await modelField(page).fill("saved-model");
  await key(page).fill("sk-saved-fake");
  await save(page);
  await button(second, "Save").click();

  const model = second.getByRole("group", { name: /Claude.*model/i });
  const access = second.getByRole("group", { name: /Claude.*key/i });
  await expect(model).toBeVisible();
  await expect(access).toBeVisible();
  await expect(settings(second)).not.toContainText(/sk-(mine|saved)-fake/);
  await model.getByRole("button", { name: "Keep mine" }).click();
  await access.getByRole("button", { name: "Use saved" }).click();
  await expect(key(second)).toHaveValue("sk-saved-fake");
  await expect(modelField(second)).toHaveValue("mine-model");

  await open(page);
  await modelField(page).fill("even-newer-model");
  await save(page);
  await button(second, "Save").click();
  await expect(model).toBeVisible();
  await expect(access).toHaveCount(0);
  await model.getByRole("button", { name: "Use saved" }).click();
  await save(second);
  await open(page);
  await expect(modelField(page)).toHaveValue("even-newer-model");
  await expect(key(page)).toHaveValue("sk-saved-fake");
  await expect(langs(page)).toHaveValue("jpn");
});

test("cancel discards the conflicting draft without saving its other edits", async ({ page, context }) => {
  const second = await secondTab(context);
  await open(page);
  await open(second);
  await modelField(second).fill("cancel-model");
  await langs(second).fill("jpn");
  await modelField(page).fill("saved-model");
  await save(page);
  await button(second, "Save").click();
  await expect(second.getByRole("group", { name: /Claude.*model/i })).toBeVisible();
  await second.mouse.click(1, 1);
  await expect(settings(second)).toBeVisible();
  await second.keyboard.press("Escape");
  await expect(settings(second)).toHaveCount(0);
  await open(second);
  await expect(modelField(second)).toHaveValue("saved-model");
  await expect(langs(second)).not.toHaveValue("jpn");
});

test("an edited server address conflicts with an edited key for that server", async ({ page, context }) => {
  await open(page);
  await pick(page, "LLM", "Another server");
  await settings(page).getByLabel("Address").fill("https://old.invalid/v1");
  await key(page).fill("old-fake-key");
  await save(page);
  const second = await secondTab(context);
  await open(page);
  await open(second);
  await settings(page).getByLabel("Address").fill("https://new.invalid/v1");
  await key(second).fill("new-fake-key");
  await save(page);
  await button(second, "Save").click();
  const access = second.getByRole("group", { name: /Another server.*key/i });
  await expect(access).toBeVisible();
  await expect(await stored(page)).not.toContain("new-fake-key");
  await access.getByRole("button", { name: "Keep mine" }).click();
  await save(second);
  await open(page);
  await expect(settings(page).getByLabel("Address")).toHaveValue("https://old.invalid/v1");
  await expect(key(page)).toHaveValue("new-fake-key");
});

test("independent models survive when their providers are hidden on Save", async ({ page, context }) => {
  const second = await secondTab(context);
  await open(page);
  await open(second);
  await modelField(page).fill("hidden-claude");
  await pick(second, "LLM", "OpenRouter");
  await modelField(second).fill("hidden-openrouter");
  await pick(page, "LLM", "Ollama on this computer");
  await pick(second, "LLM", "Ollama on this computer");
  await save(page);
  await save(second);
  await open(page);
  await expect(dropdown(page, "LLM")).toHaveAccessibleName("LLM Ollama on this computer");
  await pick(page, "LLM", "Claude");
  await expect(modelField(page)).toHaveValue("hidden-claude");
  await pick(page, "LLM", "OpenRouter");
  await expect(modelField(page)).toHaveValue("hidden-openrouter");
});

test("queued independent saves read storage when the lock is granted", async ({ page, context }) => {
  const second = await secondTab(context);
  await open(page);
  await open(second);
  await modelField(page).fill("queued-model");
  await langs(second).fill("jpn");
  const release = await holdLock(page);
  await button(page, "Save").click();
  await button(second, "Save").click();
  await queued(page, 2);
  await release();
  await expect(settings(page)).toHaveCount(0);
  await expect(settings(second)).toHaveCount(0);
  await open(page);
  await expect(modelField(page)).toHaveValue("queued-model");
  await expect(langs(page)).toHaveValue("jpn");
});

for (const close of ["Close", "Escape"]) {
  test(`${close} cancels a queued save even if Settings is reopened`, async ({ page }) => {
    await open(page);
    await modelField(page).fill("cancel-queued-model");
    const release = await holdLock(page);
    await button(page, "Save").click();
    await queued(page, 1);
    if (close === "Escape") await page.keyboard.press(close);
    else await button(page, close).click();
    await expect(settings(page)).toHaveCount(0);
    await button(page, "Settings").click();
    await release();
    await expect(modelField(page)).toBeEditable();
    await expect(modelField(page)).not.toHaveValue("cancel-queued-model");
    expect(await stored(page)).not.toContain("cancel-queued-model");
  });
}

test("edits made while Save waits remain in the draft for the next Save", async ({ page }) => {
  await open(page);
  await modelField(page).fill("submitted-model");
  const release = await holdLock(page);
  await button(page, "Save").click();
  await queued(page, 1);
  await modelField(page).fill("still-typing");
  await release();
  await expect(button(page, "Save")).toBeEnabled();
  await expect(modelField(page)).toHaveValue("still-typing");
  expect(await stored(page)).not.toMatch(/submitted-model|still-typing/);
  await save(page);
  expect(await stored(page)).toContain("still-typing");
});

test("a Save queued behind erase cannot restore a key with notifications delayed", async ({ page, context }) => {
  await open(page);
  await key(page).fill("sk-queued-erase-fake");
  await save(page);
  const second = await secondTab(context, { delayStorage: true });
  await open(second);
  await modelField(second).fill("queued-erased-draft");
  const release = await holdLock(page);
  await erase(page);
  await queued(page, 1);
  await button(second, "Save").click();
  await queued(page, 2);
  await release();
  await expect(status(page)).toContainText("are erased");
  const dialog = settings(second);
  await expect(dialog).toHaveCount(0);
  const absent = await second.evaluate((name) => localStorage.getItem(name) === null, entry);
  expect(absent, "the queued Save must leave the erased entry absent").toBe(true);
  await expect(status(second)).toContainText(/erased/i);
  expect(await stored(page)).toBeNull();
});

test("a stale Save cannot restore an erased key after the entry is recreated", async ({ page, context }) => {
  await open(page);
  await key(page).fill("sk-erased-fake");
  await save(page);
  const second = await secondTab(context, { delayStorage: true });
  await open(second);
  await expect(key(second)).toHaveValue("sk-erased-fake");
  await modelField(second).fill("erased-draft-model");
  const releaseErase = await holdLock(page);
  await erase(page);
  await queued(page, 1);
  await releaseErase();
  await expect(status(page)).toContainText("are erased");
  await open(page);
  await key(page).fill("sk-new-fake");
  await save(page);

  const releaseSave = await holdLock(page);
  await button(second, "Save").click();
  await queued(page, 1);
  await releaseSave();
  const dialog = settings(second);
  await expect(dialog).toHaveCount(0);
  await expect(status(second)).toContainText(/erased/i);
  const after = await stored(page);
  expect(after).toContain("sk-new-fake");
  expect(after).not.toMatch(/sk-erased-fake|erased-draft-model/);
  await open(second);
  await deliverSettingsEvents(second);
  await expect(key(second)).toHaveValue("sk-new-fake");
});

test("Erase Everything recovers Settings after localStorage.clear()", async ({ page, context }) => {
  await open(page);
  await key(page).fill("sk-stored-before-clear-fake");
  await save(page);
  const second = await secondTab(context);
  await open(second);
  await key(second).fill("sk-cleared-fake");
  await page.evaluate(() => localStorage.clear());
  const dialog = settings(second);
  await expect(dialog).toHaveCount(0);
  await expect(status(second)).toContainText(/erased/i);
  expect(await stored(page)).toBeNull();
  const restore = await denySettingsWrites(page);
  await erase(page);
  await expect(status(page)).toContainText("Not everything could be erased");
  await restore();
  await erase(page);
  await expect(status(page)).toContainText("are erased");
  await open(page);
  await expect(key(page)).toHaveValue("");
  await modelField(page).fill("model-after-clear");
  await save(page);
  expect(await stored(page)).toContain("model-after-clear");
});

async function denySettingsWrites(page: Page) {
  await page.evaluate((entry) => {
    const setItem = Storage.prototype.setItem;
    Storage.prototype.setItem = function (name, value) {
      if (name === entry) throw new DOMException("full", "QuotaExceededError");
      setItem.call(this, name, value);
    };
    Object.assign(window, { restoreSettingsWrite: () => { Storage.prototype.setItem = setItem; } });
  }, entry);
  return () => page.evaluate(() => Reflect.get(window, "restoreSettingsWrite")());
}

async function nextSettingsRefresh(page: Page) {
  await page.evaluate((entry) => {
    const refreshed = new Promise<void>((done) => {
      window.addEventListener("storage", function onStorage(event) {
        if (event.key !== entry) return;
        window.removeEventListener("storage", onStorage);
        done();
      });
    }).then(() => navigator.locks.request(entry, () => {}));
    Object.assign(window, { settingsRefreshed: refreshed });
  }, entry);
  // Wait behind the app's refresh without holding back the event or its listener.
  return () => page.evaluate(() => Reflect.get(window, "settingsRefreshed"));
}

const withServer = test.extend<{ server: FakeServer }>({
  server: async ({}, use) => {
    const server = await FakeServer.start();
    try {
      await use(server);
    } finally {
      server.stop();
    }
  },
});

async function saveServer(page: Page, url: string, apiKey = "starting-fake-key") {
  await open(page);
  await pick(page, "LLM", "Another server");
  await settings(page).getByLabel("Address").fill(url);
  await modelField(page).fill("fake");
  await key(page).fill(apiKey);
  await save(page);
}

/** The key that the first call after `click` carries. */
async function keySent(page: Page, server: FakeServer, click: () => Promise<void>) {
  const [request] = await Promise.all([
    page.waitForRequest((request) => request.url() === `${server.url}/chat/completions` && request.method() === "POST"),
    click(),
  ]);
  return (await request.allHeaders()).authorization?.replace("Bearer ", "");
}

withServer("visit-only sync uses a cleared key on the next scan", async ({ page, context, server }, info) => {
  await saveServer(page, server.url);
  const second = await secondTab(context);
  await openFiles(page, folder(info.outputPath(), "Show", { "E01.mkv": "multi.mkv" }), 1);
  const restore = await denySettingsWrites(page);
  await open(page);
  await langs(page).fill("jpn");
  await save(page);
  await expect(status(page)).toContainText("they last until you leave");

  await open(second);
  await key(second).fill("");
  const refreshed = await nextSettingsRefresh(page);
  await save(second);
  await refreshed();
  const [request] = await Promise.all([
    page.waitForRequest((request) => request.url() === `${server.url}/chat/completions` && request.method() === "POST"),
    button(page, "Scan").click(),
  ]);
  expect((await request.allHeaders()).authorization !== undefined, "scan sends an Authorization header").toBe(false);
  expect(request.postData()).toContain("Hello");

  await restore();
  await open(page);
  await expect(langs(page)).toHaveValue("jpn");
  await expect(key(page)).toHaveValue("");
  await save(page);
  await open(second);
  await expect(langs(second)).toHaveValue("jpn");
  await expect(key(second)).toHaveValue("");
});

withServer.describe("with delayed notifications", () => {
  withServer.use({ delayPrimarySettingsEvents: true });

  for (const kind of ["Scan", "AnswerYes"] as const) {
    withServer(`delayed settings events cannot leave a cleared key in ${kind}`, async ({ page, context, server }, info) => {
      await saveServer(page, server.url);
      const second = await secondTab(context);
      const files = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" });
      if (kind === "AnswerYes") {
        await scanned(page, files, 1, 2);
        await button(page, "Check Episode Again…").click();
        await expect(page.locator("footer").getByRole("alert")).toContainText("Check E01 again");
      } else {
        await openFiles(page, files, 1);
      }
      await open(second);
      await key(second).fill("");
      await save(second);
      await expect.poll(() => page.evaluate(() => Reflect.get(window, "hasDelayedSettingsWrite")())).toBe(true);

      const [request] = await Promise.all([
        page.waitForRequest((request) => request.url() === `${server.url}/chat/completions` && request.method() === "POST"),
        button(page, kind === "Scan" ? "Scan" : "Yes").click(),
      ]);
      expect((await request.allHeaders()).authorization !== undefined, "the request must omit the cleared key").toBe(false);
    });
  }

  withServer("delayed settings events cannot bypass a failed dispatch verification", async ({ page, context, server }, info) => {
    await saveServer(page, server.url);
    const second = await secondTab(context);
    await openFiles(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
    await open(second);
    await key(second).fill("");
    await save(second);
    await expect.poll(() => page.evaluate(() => Reflect.get(window, "hasDelayedSettingsWrite")())).toBe(true);
    await page.evaluate(denySettingsCoordinator, entry);

    const scans = await countWorkerRequests(page, "Scan");
    await button(page, "Scan").click();
    const blocked = status(page).filter({ hasText: /could not verify.*settings/i });
    await expect.poll(async () => await scans() > 0 || await blocked.isVisible()).toBe(true);
    expect(await scans(), "verification failure must block the worker dispatch").toBe(0);
    expect(server.chats).toBe(0);
    await expect(blocked).toBeVisible();

    await page.evaluate(() => Reflect.get(window, "restoreSettingsCoordinator")());
    const [request] = await Promise.all([
      page.waitForRequest((request) => request.url() === `${server.url}/chat/completions` && request.method() === "POST"),
      button(page, "Scan").click(),
    ]);
    expect((await request.allHeaders()).authorization !== undefined, "the retry must omit the cleared key").toBe(false);
  });
});

withServer("a competing visit key stays inactive when the saved key is cleared", async ({ page, context, server }, info) => {
  await saveServer(page, server.url);
  await open(page);
  await key(page).fill("");
  await save(page);
  const second = await secondTab(context);
  await openFiles(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
  const restore = await denySettingsWrites(page);
  await open(page);
  await key(page).fill("visit-fake-key");
  await save(page);
  await expect(status(page)).toContainText("they last until you leave");

  await open(second);
  await key(second).fill("saved-fake-key");
  const refreshed = await nextSettingsRefresh(page);
  await save(second);
  await refreshed();
  await clearKeyFrom(second, page);
  const [request] = await Promise.all([
    page.waitForRequest((request) => request.url() === `${server.url}/chat/completions` && request.method() === "POST"),
    button(page, "Scan").click(),
  ]);
  expect((await request.allHeaders()).authorization !== undefined, "the cleared key must not reactivate the visit key").toBe(false);

  await restore();
  await open(page);
  expect(await key(page).inputValue() === "visit-fake-key", "the edit remains available for explicit Save").toBe(true);
  await save(page);
  await open(second);
  expect(await key(second).inputValue() === "visit-fake-key", "explicit Save can activate the visit key").toBe(true);
});

withServer("visit-only sync uses the saved access pair pending conflict review", async ({ page, context, server }, info) => {
  const saved = await FakeServer.start();
  try {
    await saveServer(page, server.url);
    const second = await secondTab(context);
    await openFiles(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
    const restore = await denySettingsWrites(page);
    await open(page);
    await key(page).fill("visit-fake-key");
    await save(page);
    await expect(status(page)).toContainText("they last until you leave");

    await open(second);
    await settings(second).getByLabel("Address").fill(saved.url);
    await key(second).fill("saved-fake-key");
    const refreshed = await nextSettingsRefresh(page);
    await save(second);
    await refreshed();
    const [request] = await Promise.all([
      page.waitForRequest((request) => request.url().endsWith("/chat/completions") && request.method() === "POST"),
      button(page, "Scan").click(),
    ]);
    expect(request.url()).toBe(`${saved.url}/chat/completions`);
    expect((await request.allHeaders()).authorization === "Bearer saved-fake-key", "scan uses the saved key").toBe(true);

    await restore();
    await open(page);
    await expect(settings(page).getByLabel("Address")).toHaveValue(server.url);
    await expect(key(page)).toHaveValue("visit-fake-key");
    await button(page, "Save").click();
    const conflict = settings(page).getByRole("group", { name: /Another server.*key/i });
    await expect(conflict).toBeVisible();
    await conflict.getByRole("button", { name: "Keep mine" }).click();
    await save(page);
    await open(second);
    await expect(settings(second).getByLabel("Address")).toHaveValue(server.url);
    await expect(key(second)).toHaveValue("visit-fake-key");
  } finally {
    saved.stop();
  }
});

test("visit-only sync applies an unrelated save while preserving temporary edits", async ({ page, context }) => {
  const second = await secondTab(context);
  await open(second);
  const restore = await denySettingsWrites(page);
  await open(page);
  await modelField(page).fill("visit-only-model");
  await save(page);
  await expect(status(page)).toContainText("they last until you leave");

  await open(page);
  await langs(page).fill("jpn");
  await pick(second, "Palette", palettes.tritan);
  await save(second);
  await expect(page.locator("html")).toHaveAttribute("data-palette", "tritan");
  await expect(modelField(page)).toHaveValue("visit-only-model");
  await expect(langs(page)).toHaveValue("jpn");
  await expect(langs(page)).toBeFocused();

  await restore();
  await save(page);
  await open(second);
  await expect(modelField(second)).toHaveValue("visit-only-model");
  await expect(langs(second)).toHaveValue("jpn");
  await expect(dropdown(second, "Palette")).toHaveAccessibleName(`Palette ${palettes.tritan}`);
});

withServer("visit-only edits survive a coordination outage without dispatching a scan", async ({ page, context, server }, info) => {
  await saveServer(page, server.url);
  const second = await secondTab(context);
  await openFiles(page, folder(info.outputPath(), "Show", { "E01.mkv": "multi.mkv" }), 1);
  await page.evaluate(() => {
    Object.defineProperty(navigator, "locks", { configurable: true, value: undefined });
  });
  await open(page);
  await langs(page).fill("jpn");
  await save(page);
  await expect(status(page)).toContainText("they last until you leave");
  const scans = await countWorkerRequests(page, "Scan");
  await button(page, "Scan").click();
  await expect(status(page)).toContainText(/could not verify.*settings/i);
  expect(await scans()).toBe(0);
  expect(server.chats).toBe(0);

  await page.evaluate(() => Reflect.deleteProperty(navigator, "locks"));
  const [request] = await Promise.all([
    page.waitForRequest((request) => request.url() === `${server.url}/chat/completions` && request.method() === "POST"),
    button(page, "Scan").click(),
  ]);
  expect(request.postData()).toContain("Hello");

  await open(page);
  await expect(langs(page)).toHaveValue("jpn");
  await save(page);
  await expect(status(page)).toContainText("they last until you leave");
  await open(second);
  await expect(langs(second)).not.toHaveValue("jpn");
});

withServer("an unverified settings update is retried before the next scan", async ({ page, context, server }, info) => {
  await saveServer(page, server.url);
  const second = await secondTab(context);
  await openFiles(page, folder(info.outputPath(), "Show", { "E01.mkv": "multi.mkv" }), 1);
  await denySettingsWrites(page);
  await open(page);
  await langs(page).fill("jpn");
  await save(page);
  await expect(status(page)).toContainText("they last until you leave");

  await page.evaluate(denySettingsCoordinator, entry);
  await clearKeyFrom(second, page);
  await page.evaluate(() => Reflect.get(window, "restoreSettingsCoordinator")());
  const [request] = await Promise.all([
    page.waitForRequest((request) => request.url() === `${server.url}/chat/completions` && request.method() === "POST"),
    button(page, "Scan").click(),
  ]);
  expect((await request.allHeaders()).authorization !== undefined, "scan sends an Authorization header").toBe(false);
  expect(request.postData()).toContain("Hello");
});

withServer("an unverified settings update holds a scan while refresh is in progress", async ({ page, context, server }, info) => {
  await saveServer(page, server.url);
  const second = await secondTab(context);
  await openFiles(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
  const release = await holdSettingsRefresh(page, second);

  await button(page, "Scan").click();
  const waiting = status(page).filter({ hasText: /verifying saved settings/i });
  await expect.poll(async () => server.chats > 0 || await waiting.isVisible()).toBe(true);
  expect(server.chats, "the scan must wait for verification").toBe(0);
  const [request] = await Promise.all([
    page.waitForRequest((request) => request.url() === `${server.url}/chat/completions` && request.method() === "POST"),
    release(),
  ]);
  expect((await request.allHeaders()).authorization !== undefined, "scan sends an Authorization header").toBe(false);
});

async function holdSettingsRefresh(page: Page, second: Page) {
  await page.evaluate((entry) => {
    const locks = navigator.locks;
    const request = locks.request;
    let start!: () => void;
    const started = new Promise<void>((done) => { start = done; });
    let release!: () => void;
    const waiting = new Promise<void>((done) => { release = done; });
    Object.assign(locks, {
      request(name: string, options: LockOptions, action: LockGrantedCallback<unknown>) {
        if (name !== entry) return Reflect.apply(request, locks, [name, options, action]);
        Object.assign(locks, { request });
        return request.call(locks, name, options, async (lock) => {
          start();
          await waiting;
          return action(lock);
        });
      },
    });
    Object.assign(window, { refreshStarted: started, allowRefresh: release });
  }, entry);
  await open(second);
  await key(second).fill("");
  await save(second);
  await page.evaluate(() => Reflect.get(window, "refreshStarted"));
  return () => page.evaluate(() => Reflect.get(window, "allowRefresh")());
}

async function countWorkerRequests(page: Page, kind: "Scan" | "AnswerYes") {
  await page.evaluate((kind) => {
    const post = Worker.prototype.postMessage;
    let count = 0;
    Worker.prototype.postMessage = function (message, ...options) {
      const ask = JSON.parse(message[0]);
      if (kind === "Scan" ? ask.Scan !== undefined : ask.Act?.Answer === true) count++;
      Reflect.apply(post, this, [message, ...options]);
    };
    Object.assign(window, { countedWorkerRequests: () => count });
  }, kind);
  return () => page.evaluate<number>(() => Reflect.get(window, "countedWorkerRequests")());
}

/** The settings sent to the worker from here on. */
async function recordWorkerSettings(page: Page) {
  await page.evaluate(() => {
    const post = Worker.prototype.postMessage;
    const sent: unknown[] = [];
    Worker.prototype.postMessage = function (message, ...options) {
      const ask = JSON.parse(message[0]);
      if (ask.Settings !== undefined) sent.push(ask.Settings);
      Reflect.apply(post, this, [message, ...options]);
    };
    Object.assign(window, { sentWorkerSettings: () => sent });
  });
  return () => page.evaluate<unknown[]>(() => Reflect.get(window, "sentWorkerSettings")());
}

for (const { name, files, change } of [
  { name: "E02.mkv", files: 2, change: "adding E02" },
  { name: "E01.mkv", files: 1, change: "replacing E01 at the same count" },
]) {
  withServer(`a scan waiting for Settings needs a fresh click after ${change}`, async ({ page, context, server }) => {
    await saveServer(page, server.url);
    const second = await secondTab(context);
    const input = page.locator("#files");
    await input.setInputFiles({ name: "E01.mkv", mimeType: "video/x-matroska", buffer: fixture("typos.mkv") });
    await expect(status(page)).toHaveText("1 file is open.");

    const scans = await countWorkerRequests(page, "Scan");
    const release = await holdSettingsRefresh(page, second);
    await button(page, "Scan").click();
    await expect(status(page)).toHaveText("Verifying saved settings…");
    await input.setInputFiles({ name, mimeType: "video/x-matroska", buffer: fixture("srt.mkv") });
    await expect(status(page)).toContainText(files === 1 ? "1 file is open." : "2 files are open.");
    expect(await scans()).toBe(0);
    expect(server.chats).toBe(0);

    await release();
    const retry = status(page).filter({ hasText: /click Scan again/i });
    await expect.poll(async () => await scans() > 0 || await retry.isVisible()).toBe(true);
    expect(await scans(), "the waiting Scan must not reach the worker with different files open").toBe(0);
    expect(server.chats, "the waiting Scan must not call the provider").toBe(0);
    await expect(retry).toBeVisible();

    const scan = button(page, files === 1 ? "Scan" : "Scan 2 Files");
    const [request] = await Promise.all([
      page.waitForRequest((request) =>
        request.url() === `${server.url}/chat/completions` &&
        request.method() === "POST" && request.postData()?.includes("Hello") === true),
      scan.click(),
    ]);
    expect((await request.allHeaders()).authorization !== undefined, "the fresh scan uses the verified settings").toBe(false);
    await expect.poll(() => server.chats).toBe(files);
    await expect(scan).toBeVisible();
    expect(await scans()).toBe(1);
  });
}

withServer("a recheck waiting for Settings shows progress beside its question", async ({ page, context, server }, info) => {
  await saveServer(page, server.url);
  const second = await secondTab(context);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  const footer = page.locator("footer");
  const recheck = button(page, "Check Episode Again…");
  const yes = footer.getByRole("button", { name: "Yes", exact: true });
  const no = footer.getByRole("button", { name: "No", exact: true });
  const question = footer.getByRole("alert").filter({ hasText: /Check E01 again/ });
  const answers = await countWorkerRequests(page, "AnswerYes");
  const baseline = server.chats;

  await recheck.click();
  await expect(question).toBeVisible();
  const release = await holdSettingsRefresh(page, second);
  await yes.click();
  await expect.soft(footer.getByRole("status").filter({ hasText: /verifying saved settings/i })).toBeVisible();
  await expect(question).toBeVisible();
  expect(await answers()).toBe(0);
  expect(server.chats).toBe(baseline);
  await no.click();
  await expect(question).toHaveCount(0);
  await release();
  // Wait behind both the notification and the verification before opening a new question.
  await page.evaluate((entry) => navigator.locks.request(entry, () => {}), entry);
  expect(await answers(), "No must discard the waiting Yes").toBe(0);
  expect(server.chats).toBe(baseline);

  await recheck.click();
  await expect(question).toBeVisible();
  const [request] = await Promise.all([
    page.waitForRequest((request) => request.url() === `${server.url}/chat/completions` && request.method() === "POST"),
    yes.click(),
  ]);
  expect((await request.allHeaders()).authorization !== undefined, "the fresh recheck uses the verified settings").toBe(false);
  await expect.poll(() => server.chats).toBe(baseline + 1);
  expect(await answers()).toBe(1);
});

withServer("an Open that dismisses a recheck question explains why its waiting Yes was canceled", async ({ page, context, server }, info) => {
  await saveServer(page, server.url);
  const second = await secondTab(context);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  const footer = page.locator("footer");
  const question = footer.getByRole("alert").filter({ hasText: /Check E01 again/ });
  const answers = await countWorkerRequests(page, "AnswerYes");
  const baseline = server.chats;

  await button(page, "Check Episode Again…").click();
  await expect(question).toBeVisible();
  const release = await holdSettingsRefresh(page, second);
  await footer.getByRole("button", { name: "Yes", exact: true }).click();
  await expect(footer.getByRole("status")).toHaveText("Verifying saved settings…");

  await page.locator("#files").setInputFiles({
    name: "E02.mkv", mimeType: "video/x-matroska", buffer: fixture("srt.mkv"),
  });
  await expect(question).toHaveCount(0);
  await expect(status(page)).toContainText("2 files are open.");
  await release();
  // The worker closed the question before Settings verification could finish.
  await page.evaluate((entry) => navigator.locks.request(entry, () => {}), entry);
  expect(await answers(), "Open must discard the waiting Yes").toBe(0);
  expect(server.chats, "the discarded Yes must not call the provider").toBe(baseline);
  await expect(status(page)).toContainText(/open files changed.*check episode again/i);
});

withServer("an unverified settings update blocks a scan while an older refresh finishes", async ({ page, context, server }, info) => {
  await saveServer(page, server.url);
  const second = await secondTab(context);
  await openFiles(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
  await page.evaluate((entry) => {
    const locks = navigator.locks;
    const request = locks.request;
    let finish!: () => void;
    const finished = new Promise<void>((done) => { finish = done; });
    let release!: () => void;
    const waiting = new Promise<void>((done) => { release = done; });
    Object.assign(locks, {
      request(name: string, ...args: unknown[]) {
        const result: Promise<unknown> = Reflect.apply(request, locks, [name, ...args]);
        if (name !== entry) return result;
        // Let Settings verify the first update and release the real lock, but
        // keep its completion pending while the second notification is handled.
        Object.assign(locks, { request });
        return result.then(async (value) => {
          finish();
          await waiting;
          return value;
        });
      },
    });
    Object.assign(window, { firstRefreshFinished: finished, releaseFirstRefresh: release });
  }, entry);
  await open(second);
  await key(second).fill("sk-first-update-fake");
  await save(second);
  await page.evaluate(() => Reflect.get(window, "firstRefreshFinished"));
  await page.evaluate(denySettingsCoordinator, entry);
  await clearKeyFrom(second, page);
  await page.evaluate(() => Reflect.get(window, "releaseFirstRefresh")());

  const blocked = status(page).filter({ hasText: /could not verify.*settings/i });
  await button(page, "Scan").click();
  await expect.poll(async () => server.chats > 0 || await blocked.isVisible()).toBe(true);
  expect(server.chats, "the scan must not call the provider while access is denied").toBe(0);
  await expect(blocked).toBeVisible();

  await page.evaluate(() => Reflect.get(window, "restoreSettingsCoordinator")());
  const [request] = await Promise.all([
    page.waitForRequest((request) => request.url() === `${server.url}/chat/completions` && request.method() === "POST"),
    button(page, "Scan").click(),
  ]);
  expect((await request.allHeaders()).authorization !== undefined, "scan sends an Authorization header").toBe(false);
});

async function clearKeyFrom(second: Page, first: Page) {
  await open(second);
  await key(second).fill("");
  const refreshed = await nextSettingsRefresh(first);
  await save(second);
  await refreshed();
}

for (const action of ["start", "confirm"] as const) {
  withServer(`an unverified settings update blocks recheck ${action} until recovery`, async ({ page, context, server }, info) => {
    await saveServer(page, server.url);
    const second = await secondTab(context);
    await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
    const recheck = button(page, "Check Episode Again…");
    const yes = button(page, "Yes");
    if (action === "confirm") {
      await recheck.click();
      await expect(yes).toBeVisible();
    }
    await page.evaluate(denySettingsCoordinator, entry);
    await clearKeyFrom(second, page);

    const baseline = server.chats;
    const blocked = page.locator("footer").getByText(/could not verify.*settings/i);
    const requestCheck = action === "start" ? recheck : yes;
    await requestCheck.click();
    await expect.poll(async () =>
      (action === "start" && await yes.isVisible()) || server.chats > baseline || await blocked.isVisible()
    ).toBe(true);
    expect(action === "start" && await yes.isVisible(), "a blocked recheck must not ask for confirmation").toBe(false);
    expect(server.chats, "a blocked recheck must not call the provider").toBe(baseline);
    await expect(blocked).toBeVisible();

    await page.evaluate(() => Reflect.get(window, "restoreSettingsCoordinator")());
    if (action === "start") await recheck.click();
    const [request] = await Promise.all([
      page.waitForRequest((request) => request.url() === `${server.url}/chat/completions` && request.method() === "POST"),
      yes.click(),
    ]);
    expect((await request.allHeaders()).authorization !== undefined, "recheck sends an Authorization header").toBe(false);
  });
}

for (const outage of ["locks recover before Save", "locks stay unavailable", "storage reads fail on open"] as const) {
  test(`a visit-only retry opened without verification cannot persist a new key (${outage})`, async ({ page, context }) => {
    const savedKey = "sk-verified-fake";
    const draftKey = "sk-unverified-retry-fake";
    await open(page);
    await key(page).fill(savedKey);
    await save(page);
    const second = await secondTab(context);
    const restoreWrites = await denySettingsWrites(page);
    await open(page);
    await langs(page).fill("jpn");
    await save(page);
    await expect(status(page)).toContainText("they last until you leave");
    await restoreWrites();

    await page.evaluate(({ entry, outage }) => {
      if (outage === "storage reads fail on open") {
        const getItem = Storage.prototype.getItem;
        Storage.prototype.getItem = function (name) {
          if (name === entry) throw new DOMException("denied", "SecurityError");
          return getItem.call(this, name);
        };
        Object.assign(window, { restoreVerification: () => { Storage.prototype.getItem = getItem; } });
      } else {
        Object.defineProperty(navigator, "locks", { configurable: true, value: undefined });
        Object.assign(window, { restoreVerification: () => Reflect.deleteProperty(navigator, "locks") });
      }
    }, { entry, outage });
    const restoreVerification = () => page.evaluate(() => Reflect.get(window, "restoreVerification")());
    await open(page);
    await expect(langs(page)).toHaveValue("jpn");
    await key(page).fill(draftKey);
    if (outage !== "locks stay unavailable") await restoreVerification();
    await button(page, "Save").click();
    if (outage === "locks stay unavailable") {
      await expect(settings(page).getByRole("alert").or(status(page)).filter({ hasText: /verified|last until you leave/ })).toBeVisible();
      await restoreVerification();
      // Even if the outage Save closed Settings, it must not have staged the new key for retry.
      if (!(await settings(page).isVisible())) await open(page);
      await button(page, "Save").click();
    }
    await expect.poll(async () =>
      !(await settings(page).isVisible()) || await settings(page).getByRole("alert").isVisible()
    ).toBe(true);

    await open(second);
    expect(await key(second).inputValue() === savedKey, "the other tab still sees the saved key").toBe(true);
    await expect(settings(page).getByRole("alert")).toContainText("could not be verified");
    await expect(key(page)).toHaveValue(draftKey);
    await button(page, "Close").click();
    await open(page);
    await expect(langs(page)).toHaveValue("jpn");
    await expect(key(page)).toHaveValue(savedKey);
    await save(page);
    await button(second, "Close").click();
    await open(second);
    await expect(langs(second)).toHaveValue("jpn");
    await expect(key(second)).toHaveValue(savedKey);
  });
}

test("Erase Everything closes an unbound draft even with no settings entry", async ({ page, context }) => {
  const second = await secondTab(context);
  await denySettingsWrites(second);
  await open(second);
  await key(second).fill("sk-unbound-fake");
  expect(await stored(page)).toBeNull();
  await erase(page);
  await expect(status(page)).toContainText("are erased");
  await expect(settings(second)).toHaveCount(0);
  await expect(status(second)).toContainText(/erased/i);
  await open(second);
  await expect(key(second)).toHaveValue("");
});

test("an unbound Save rejects a second erase even after the entry is recreated", async ({ page, context }) => {
  await erase(page);
  await expect(status(page)).toContainText("are erased");
  const second = await secondTab(context, { delayStorage: true });
  await denySettingsWrites(second);
  await open(second);
  await key(second).fill("sk-visit-before-next-erase-fake");
  await save(second);
  await expect(status(second)).toContainText("they last until you leave");
  await open(second);
  await expect(key(second)).toHaveValue("sk-visit-before-next-erase-fake");
  await erase(page);
  await expect(status(page)).toContainText("are erased");
  await open(page);
  await key(page).fill("sk-recreated-fake");
  await save(page);
  await button(second, "Save").click();
  await expect(settings(second)).toHaveCount(0);
  await expect(status(second)).toContainText(/erased/i);
  await open(second);
  await expect(key(second)).toHaveValue("sk-recreated-fake");
});

test("opening Settings in another tab preserves a visit-only model", async ({ page, context }) => {
  const second = await secondTab(context);
  await denySettingsWrites(second);
  await open(second);
  await modelField(second).fill("visit-only-model");
  await save(second);
  await expect(status(second)).toContainText("they last until you leave");
  await second.evaluate((entry) => {
    const notified = new Promise<void>((done) => {
      window.addEventListener("storage", function onStorage(event) {
        if (event.key !== entry) return;
        window.removeEventListener("storage", onStorage);
        done();
      });
    });
    Object.assign(window, { settingsNotification: notified });
  }, entry);
  await open(page);
  await second.evaluate(() => Reflect.get(window, "settingsNotification"));
  await open(second);
  await expect(modelField(second)).toHaveValue("visit-only-model");
});

test("Erase Everything removes a present key even when settings writes are denied", async ({ page }) => {
  await open(page);
  await key(page).fill("sk-remove-only-fake");
  await save(page);
  await denySettingsWrites(page);
  await erase(page);
  await expect(status(page)).toContainText("are erased");
  expect(await stored(page)).toBeNull();
});

test("Erase Everything closes even a first-ever draft with an unsaved key", async ({ page, context }) => {
  const second = await secondTab(context);
  await open(second);
  await key(second).fill("sk-never-saved-fake");
  expect(await stored(page) ?? "").not.toContain("sk-never-saved-fake");
  await erase(page);
  const dialog = settings(second);
  await expect(dialog).toHaveCount(0);
  await expect(status(second)).toContainText(/erased/i);
  expect(await stored(page)).toBeNull();
});

withServer("erasure waiting for Settings blocks scans and closes a reopened draft", async ({ page, server }, info) => {
  await saveServer(page, server.url);
  await openFiles(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
  const scans = await countWorkerRequests(page, "Scan");
  const release = await holdLock(page);
  await erase(page);
  await queued(page, 1);
  await expect(status(page)).toContainText("Erasing");
  await button(page, "Scan").click();
  expect(await scans(), "an erase in progress must block the worker dispatch").toBe(0);
  expect(server.chats).toBe(0);
  await button(page, "Settings").click();
  const dialog = settings(page);
  await expect(dialog).toBeVisible();
  await release();
  await expect(dialog).toHaveCount(0);
  await expect(status(page)).toContainText("are erased");
  expect(await stored(page)).toBeNull();
  expect(await scans()).toBe(0);
  expect(server.chats).toBe(0);
});

withServer("erasure cancels a scan already waiting for verification", async ({ page, context, server }, info) => {
  await saveServer(page, server.url);
  const second = await secondTab(context);
  await openFiles(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
  const scans = await countWorkerRequests(page, "Scan");
  const release = await holdSettingsRefresh(page, second);
  await button(page, "Scan").click();
  await expect(status(page)).toHaveText("Verifying saved settings…");
  await queued(page, 1);
  await erase(page);
  await queued(page, 2);
  await release();
  await expect(status(page)).toContainText("are erased");
  expect(await scans(), "verification queued before erase must not issue the scan").toBe(0);
  expect(server.chats).toBe(0);
});

withServer("a partial erase does not reload a key that the browser kept", async ({ page, server }, info) => {
  await saveServer(page, server.url);
  await open(page);
  await pick(page, "Palette", palettes.tritan);
  await save(page);
  await expect(page.locator("html")).toHaveAttribute("data-palette", "tritan");
  await openFiles(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
  const scans = await countWorkerRequests(page, "Scan");
  const restore = await denySettingsWrites(page);
  await page.evaluate(() => {
    const { removeItem } = Storage.prototype;
    Storage.prototype.removeItem = () => { throw new DOMException("denied", "SecurityError"); };
    Object.assign(window, { restoreSettingsRemoval: () => { Storage.prototype.removeItem = removeItem; } });
  });
  await erase(page);
  await expect(status(page)).toContainText("your settings and keys");
  await restore();
  await page.evaluate(() => Reflect.get(window, "restoreSettingsRemoval")());
  const published = await recordWorkerSettings(page);

  await button(page, "Scan").click();
  await expect(status(page)).toContainText("Settings may not have been erased");
  expect(await scans()).toBe(0);
  expect(server.chats).toBe(0);
  expect(await published(), "the kept entry must stay out of the worker").toEqual([]);
  await expect(page.locator("html")).toHaveAttribute("data-palette", "default");

  // The box shows what the browser still has, for the person to change, and closing it uses none of it.
  await open(page);
  await expect(key(page)).toHaveValue("starting-fake-key");
  await button(page, "Close").click();
  expect(await published(), "looking at the kept entry must not publish it").toEqual([]);
  await expect(page.locator("html")).toHaveAttribute("data-palette", "default");

  await open(page);
  await key(page).fill("");
  await save(page);
  const [request] = await Promise.all([
    page.waitForRequest((request) => request.url() === `${server.url}/chat/completions` && request.method() === "POST"),
    button(page, "Scan").click(),
  ]);
  expect((await request.allHeaders()).authorization !== undefined, "an explicit save can unblock a scan").toBe(false);
});

/** What some browsers never allow a page. Each runs in the page before its own scripts. */
const refusals = {
  // As at an http address other than localhost, where browsers leave out both.
  "no Web Locks": () => {
    Object.defineProperty(navigator, "locks", { configurable: true, value: undefined });
    Object.defineProperty(crypto, "randomUUID", { configurable: true, value: undefined });
  },
  "site storage refused": () => {
    const refuse = () => { throw new DOMException("denied", "SecurityError"); };
    const local = Object.getOwnPropertyDescriptor(window, "localStorage")!;
    const { open } = IDBFactory.prototype;
    const { request } = LockManager.prototype;
    Object.defineProperty(window, "localStorage", { configurable: true, get: refuse });
    IDBFactory.prototype.open = refuse;
    LockManager.prototype.request = () => Promise.reject(new DOMException("denied", "SecurityError"));
    Object.assign(window, { allowStorage: () => {
      Object.defineProperty(window, "localStorage", local);
      IDBFactory.prototype.open = open;
      LockManager.prototype.request = request;
    } });
  },
  "localStorage refused": () => {
    const get = () => { throw new DOMException("denied", "SecurityError"); };
    Object.defineProperty(window, "localStorage", { configurable: true, get });
  },
};

for (const [name, refuse] of Object.entries(refusals)) {
  withServer(`checks use this visit's settings where the browser never coordinates them (${name})`, async ({ page, server }, info) => {
    await page.addInitScript(refuse);
    await visit(page);
    await saveServer(page, server.url);
    await expect(status(page)).toContainText("they last until you leave");
    await openFiles(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
    expect(await keySent(page, server, () => button(page, "Scan").click())).toBe("starting-fake-key");
    await expect(rows(page)).toHaveCount(2);
    await expect(button(page, "Scan")).toBeVisible();
    await button(page, "Check Episode Again…").click();
    expect(await keySent(page, server, () => button(page, "Yes").click())).toBe("starting-fake-key");
    await expect(button(page, "Scan")).toBeVisible();

    await erase(page);
    // Only a browser that shows the page its storage can say that nothing is left there.
    await expect(status(page)).toContainText(name === "no Web Locks" ? "settings and keys are erased" : "would not show");
    await expect(status(page)).not.toContainText("still has your settings");
    const chats = server.chats;
    await button(page, "Scan").click();
    await expect(settings(page)).toBeVisible();
    await expect(key(page)).toHaveValue("");
    expect(server.chats, "the erased key must not reach the provider").toBe(chats);
    await button(page, "Close").click();
    await saveServer(page, server.url, "second-fake-key");
    expect(await keySent(page, server, () => button(page, "Scan").click())).toBe("second-fake-key");
  });
}

for (const refusal of ["no Web Locks", "no revision database"] as const) {
  withServer(`stored settings that were never verified block checks until they are erased (${refusal})`, async ({ page, server }, info) => {
    await saveServer(page, server.url);
    if (refusal === "no Web Locks") await page.addInitScript(refusals[refusal]);
    else await page.addInitScript(denySettingsCoordinator, entry);
    await visit(page);
    await openFiles(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
    const scans = await countWorkerRequests(page, "Scan");
    await button(page, "Scan").click();
    await expect(status(page)).toContainText(/could not verify the saved settings.*erase everything.*enter the settings again/i);
    expect(await scans()).toBe(0);
    expect(server.chats).toBe(0);

    await erase(page);
    await expect(status(page)).toHaveText("Your records, settings and keys are erased from this browser.");
    expect(await stored(page)).toBeNull();
    await saveServer(page, server.url, "second-fake-key");
    expect(await keySent(page, server, () => button(page, "Scan").click())).toBe("second-fake-key");
    expect(await stored(page)).toBeNull();
  });
}

withServer("storage that comes back after an erase could not reach it does not bring the key back", async ({ page, server }, info) => {
  await saveServer(page, server.url);
  await page.addInitScript(refusals["site storage refused"]);
  await visit(page);
  await openFiles(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
  await erase(page);
  await expect(status(page)).toContainText("would not show");
  await page.evaluate(() => Reflect.get(window, "allowStorage")());
  const scans = await countWorkerRequests(page, "Scan");
  await button(page, "Scan").click();
  await expect(status(page)).toContainText("Settings may not have been erased");
  expect(await scans()).toBe(0);
  expect(server.chats).toBe(0);
  await erase(page);
  await expect(status(page)).toContainText("are erased");
  expect(await stored(page)).toBeNull();
});

withServer("an erase in an outage removes the key, and checks resume once the outage ends", async ({ page, context, server }, info) => {
  await saveServer(page, server.url);
  await openFiles(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
  const second = await secondTab(context, { delayStorage: true });
  await open(second);
  await langs(second).fill("jpn");
  await page.evaluate(denySettingsCoordinator, entry);
  await erase(page);
  await expect(status(page)).toHaveText("Your records, settings and keys are erased from this browser.");
  expect(await stored(page)).toBeNull();
  // This tab's draft still has the key, and has not heard of the erase.
  await button(second, "Save").click();
  await expect(settings(second).getByRole("alert")).toContainText("could not be verified");
  expect(await stored(page), "a late Save must not restore the key").toBeNull();

  await saveServer(page, server.url, "second-fake-key");
  await button(page, "Scan").click();
  await expect(status(page)).toContainText(/could not verify the saved settings/i);
  expect(server.chats, "an outage blocks checks in a tab that had verified settings").toBe(0);

  await page.evaluate(() => Reflect.get(window, "restoreSettingsCoordinator")());
  expect(await keySent(page, server, () => button(page, "Scan").click())).toBe("second-fake-key");
  await button(second, "Save").click();
  await expect(settings(second)).toHaveCount(0);
  await expect(status(second)).toContainText(/erased/i);
  expect(await stored(page)).toBeNull();
});

test("a worker that fails during an erase ends it without calling it done", async ({ page }) => {
  await open(page);
  await key(page).fill("sk-failed-erase-fake");
  await save(page);
  await page.evaluate(() => {
    const post = Worker.prototype.postMessage;
    Worker.prototype.postMessage = function (message, ...options) {
      if (message[0] === '"Erase"') {
        setTimeout(() => this.dispatchEvent(new ErrorEvent("error", { message: "out of memory" })));
      } else {
        Reflect.apply(post, this, [message, ...options]);
      }
    };
  });
  await erase(page);
  const stopped = page.getByRole("alert").filter({ hasText: "out of memory" });
  await expect(stopped).toBeVisible();
  await expect(status(page)).not.toContainText(/eras/i);
  await expect(stopped).toContainText(/erase.*broke off/i);
  await expect(stopped).not.toContainText("your records are kept");
  expect(await stored(page)).toContain("sk-failed-erase-fake");
});

withServer("an older erase is not reported as new when settings are first verified", async ({ page, server }, info) => {
  await erase(page);
  await expect(status(page)).toContainText("are erased");
  await saveServer(page, server.url);
  await page.addInitScript(denySettingsCoordinator, entry);
  await visit(page);
  await openFiles(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
  await page.evaluate(() => Reflect.get(window, "restoreSettingsCoordinator")());
  expect(await keySent(page, server, () => button(page, "Scan").click())).toBe("starting-fake-key");
});

withServer("visit edits that an older erase may have meant stay out of checks and say what to do", async ({ page, server }, info) => {
  await erase(page);
  await expect(status(page)).toContainText("are erased");
  await page.addInitScript(denySettingsCoordinator, entry);
  await visit(page);
  await saveServer(page, server.url);
  await openFiles(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
  await page.evaluate(() => Reflect.get(window, "restoreSettingsCoordinator")());
  await button(page, "Scan").click();
  await expect(status(page)).toContainText(/reload the page, then enter the settings again/i);
  expect(server.chats).toBe(0);
});

withServer("a box opened while a scan waits for Settings says that the scan did not start", async ({ page, context, server }, info) => {
  await saveServer(page, server.url);
  const second = await secondTab(context);
  await openFiles(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
  const scans = await countWorkerRequests(page, "Scan");
  const release = await holdSettingsRefresh(page, second);
  await button(page, "Scan").click();
  await expect(status(page)).toHaveText("Verifying saved settings…");
  await button(page, "Records").click();
  await release();
  await expect(status(page)).toContainText("The check was not started");
  expect(await scans()).toBe(0);
  expect(server.chats).toBe(0);
  await button(page, "Close").click();
  expect(await keySent(page, server, () => button(page, "Scan").click())).toBeUndefined();
});

test("only the saved palette shows before the settings are verified", async ({ page }) => {
  await open(page);
  await key(page).fill("sk-not-for-display-fake");
  await pick(page, "Palette", palettes.tritan);
  await save(page);
  let start!: () => void;
  const held = new Promise<void>((done) => { start = done; });
  await page.route("**/start-worker.js", async (route) => {
    await held;
    await route.continue();
  });
  await page.addInitScript(denySettingsCoordinator, entry);
  await page.goto("/", { waitUntil: "domcontentloaded" });
  await expect(page.locator("html")).toHaveAttribute("data-palette", "tritan");
  await open(page);
  await expect(key(page)).toHaveValue("");
  await expect(dropdown(page, "Palette")).toHaveAccessibleName(`Palette ${palettes.default}`);
  await button(page, "Close").click();
  start();
  await expect(status(page)).toContainText("saved settings could not be verified");
  await expect(page.locator("html")).toHaveAttribute("data-palette", "tritan");
});

test("edits from a draft opened in an outage say that only a reload can keep them", async ({ page }) => {
  await page.evaluate(denySettingsCoordinator, entry);
  await open(page);
  await modelField(page).fill("outage-model");
  await save(page);
  const reload = /they last until you leave.*reload the page.*enter them again/i;
  await expect(status(page)).toContainText(reload);
  await page.evaluate(() => Reflect.get(window, "restoreSettingsCoordinator")());
  await open(page);
  await expect(modelField(page)).toHaveValue("outage-model");
  await save(page);
  await expect(status(page)).toContainText(reload);
  expect(await stored(page)).not.toContain("outage-model");
  await visit(page);
  await open(page);
  await modelField(page).fill("outage-model");
  await save(page);
  expect(await stored(page)).toContain("outage-model");
});

test("blocked safe coordination keeps changes for this visit only", async ({ page }) => {
  await page.evaluate(() => {
    Object.defineProperty(navigator, "locks", { configurable: true, value: undefined });
  });
  await open(page);
  await modelField(page).fill("visit-only-model");
  await save(page);
  await expect(status(page)).toContainText("they last until you leave");
  expect(await stored(page)).toBeNull();
  await open(page);
  await expect(modelField(page)).toHaveValue("visit-only-model");
});

test("blocked persistence keeps changes for this visit only", async ({ page }) => {
  await denySettingsWrites(page);
  await open(page);
  await modelField(page).fill("visit-only-model");
  await save(page);
  await expect(status(page)).toContainText("they last until you leave");
  expect(await stored(page)).toBeNull();
  await open(page);
  await expect(modelField(page)).toHaveValue("visit-only-model");
});

test("a visit-only model can be saved after writes recover on a fresh origin", async ({ page }) => {
  const restore = await denySettingsWrites(page);
  await open(page);
  await modelField(page).fill("retry-first-model");
  await save(page);
  expect(await stored(page)).toBeNull();
  await restore();
  await open(page);
  await expect(modelField(page)).toHaveValue("retry-first-model");
  await save(page);
  await visit(page);
  await open(page);
  await expect(modelField(page)).toHaveValue("retry-first-model");
});

test("retrying a failed save preserves later edits to a field already merged for the visit", async ({ page, context }) => {
  await open(page);
  await modelField(page).fill("starting-model");
  await save(page);
  const second = await secondTab(context, { delayStorage: true });
  const restore = await denySettingsWrites(second);
  await open(second);
  await langs(second).fill("jpn");
  await open(page);
  await modelField(page).fill("model-merged-on-failure");
  await save(page);
  await save(second);
  await expect(status(second)).toContainText("they last until you leave");
  await open(second);
  await expect(modelField(second)).toHaveValue("model-merged-on-failure");
  await button(second, "Close").click();
  await open(page);
  await modelField(page).fill("latest-model");
  await save(page);
  await restore();
  await open(second);
  await expect(modelField(second)).toHaveValue("latest-model");
  await expect(langs(second)).toHaveValue("jpn");
  await save(second);
  await open(page);
  await expect(modelField(page)).toHaveValue("latest-model");
  await expect(langs(page)).toHaveValue("jpn");
});

test("retrying a visit-only key conflicts with a new server address", async ({ page, context }) => {
  await open(page);
  await pick(page, "LLM", "Another server");
  await settings(page).getByLabel("Address").fill("https://old.invalid/v1");
  await key(page).fill("old-fake-key");
  await save(page);
  const second = await secondTab(context, { delayStorage: true });
  const restore = await denySettingsWrites(second);
  await open(second);
  await key(second).fill("visit-fake-key");
  await save(second);
  await open(page);
  await settings(page).getByLabel("Address").fill("https://new.invalid/v1");
  await save(page);
  await restore();
  await open(second);
  await button(second, "Save").click();
  const conflict = second.getByRole("group", { name: /Another server.*key/i });
  await expect(conflict).toBeVisible();
  expect(await stored(page)).not.toContain("visit-fake-key");
  await conflict.getByRole("button", { name: "Keep mine" }).click();
  await save(second);
  await open(page);
  await expect(settings(page).getByLabel("Address")).toHaveValue("https://old.invalid/v1");
  await expect(key(page)).toHaveValue("visit-fake-key");
});

for (const snapshot of ["older", "missing"] as const) {
  test(`a localStorage snapshot (${snapshot}) cannot overwrite a newer revision`, async ({ page, context }) => {
    await open(page);
    await modelField(page).fill("starting-model");
    await save(page);
    const older = await stored(page);
    const second = await secondTab(context);
    await open(second);
    await langs(second).fill("jpn");
    await open(page);
    await modelField(page).fill("newer-model");
    await save(page);
    await second.evaluate(({ name, value }) => {
      const getItem = Storage.prototype.getItem;
      Storage.prototype.getItem = function (key) {
        return key === name ? value : getItem.call(this, key);
      };
      Object.assign(window, { restoreSettingsRead: () => { Storage.prototype.getItem = getItem; } });
    }, { name: entry, value: snapshot === "older" ? older : null });
    await button(second, "Save").click();
    await expect(settings(second).getByRole("alert")).toContainText("Save again");
    await expect(langs(second)).toHaveValue("jpn");
    expect(await stored(page)).toContain("newer-model");
    expect(await stored(page)).not.toContain('"langs":"jpn"');

    await second.evaluate(() => Reflect.get(window, "restoreSettingsRead")());
    await save(second);
    await open(page);
    await expect(modelField(page)).toHaveValue("newer-model");
    await expect(langs(page)).toHaveValue("jpn");
  });
}

test("a rejected revision write leaves existing settings untouched", async ({ page }) => {
  await open(page);
  await modelField(page).fill("stored-before-refusal");
  await save(page);
  await page.evaluate(() => {
    const put = IDBObjectStore.prototype.put;
    IDBObjectStore.prototype.put = function (value, key) {
      const request = put.call(this, value, key);
      if (this.transaction.db.name === "subcheck-settings") this.transaction.abort();
      return request;
    };
  });
  await open(page);
  await modelField(page).fill("visit-only-after-refusal");
  await save(page);
  await expect(status(page)).toContainText("they last until you leave");
  expect(await stored(page)).toContain("stored-before-refusal");
  expect(await stored(page)).not.toContain("visit-only-after-refusal");
  await open(page);
  await expect(modelField(page)).toHaveValue("visit-only-after-refusal");
});

test("settings stay visit-only when their revision database is denied", async ({ page }) => {
  await page.evaluate(denySettingsCoordinator, entry);
  await open(page);
  await modelField(page).fill("visit-only-without-revision");
  await save(page);
  await expect(status(page)).toContainText("they last until you leave");
  expect(await stored(page)).toBeNull();
});

function denySettingsCoordinator(entry: string) {
  const open = IDBFactory.prototype.open;
  IDBFactory.prototype.open = function (name, version) {
    if (name === entry) throw new DOMException("denied", "SecurityError");
    return open.call(this, name, version);
  };
  Object.assign(window, { restoreSettingsCoordinator: () => { IDBFactory.prototype.open = open; } });
}

test("coordinator recovery keeps a draft opened after a verified erase", async ({ page }) => {
  await erase(page);
  await expect(status(page)).toContainText("are erased");
  await page.evaluate(denySettingsCoordinator, entry);
  await open(page);
  await key(page).fill("sk-after-verified-erase-fake");
  await page.evaluate(() => Reflect.get(window, "restoreSettingsCoordinator")());
  await save(page);
  await expect(status(page)).toContainText("they last until you leave");
  expect(await stored(page)).toBeNull();
  await open(page);
  await expect(key(page)).toHaveValue("sk-after-verified-erase-fake");
});

test("coordinator recovery leaves an unknown-epoch draft open for review", async ({ page, context }) => {
  await erase(page);
  await expect(status(page)).toContainText("are erased");
  const second = await context.newPage();
  await second.addInitScript(denySettingsCoordinator, entry);
  await second.goto("/");
  await expect(second.getByRole("alert")).toContainText("open in another tab");
  await open(second);
  await key(second).fill("sk-unknown-draft-fake");
  await second.evaluate(() => Reflect.get(window, "restoreSettingsCoordinator")());
  await button(second, "Save").click();
  await expect(settings(second).getByRole("alert")).toContainText("could not be verified");
  await expect(key(second)).toHaveValue("sk-unknown-draft-fake");
  expect(await stored(page)).toBeNull();
});

test("reopening after coordinator recovery preserves an unknown-epoch visit-only key", async ({ page, context }) => {
  await erase(page);
  await expect(status(page)).toContainText("are erased");
  const second = await context.newPage();
  await second.addInitScript(denySettingsCoordinator, entry);
  await second.goto("/");
  await expect(second.getByRole("alert")).toContainText("open in another tab");
  await open(second);
  await key(second).fill("sk-unknown-visit-fake");
  await save(second);
  await expect(status(second)).toContainText("they last until you leave");
  await second.evaluate(() => Reflect.get(window, "restoreSettingsCoordinator")());
  await open(second);
  await expect(key(second)).toHaveValue("sk-unknown-visit-fake");
  await button(second, "Save").click();
  await expect(settings(second).getByRole("alert")).toContainText("could not be verified");
  await expect(key(second)).toHaveValue("sk-unknown-visit-fake");
  expect(await stored(page) ?? "").not.toContain("sk-unknown-visit-fake");
});

test("a later app erase invalidates an unknown-epoch key after coordinator recovery", async ({ page, context }) => {
  const second = await context.newPage();
  await second.addInitScript(denySettingsCoordinator, entry);
  await second.goto("/");
  await expect(second.getByRole("alert")).toContainText("open in another tab");
  await open(second);
  await key(second).fill("sk-unknown-before-later-erase-fake");
  await save(second);
  await expect(status(second)).toContainText("they last until you leave");
  await second.evaluate(() => Reflect.get(window, "restoreSettingsCoordinator")());
  await open(second);
  await expect(key(second)).toHaveValue("sk-unknown-before-later-erase-fake");
  await modelField(second).fill("unknown-before-erase-draft");
  await erase(page);
  await expect(status(page)).toContainText("are erased");
  await expect(settings(second)).toHaveCount(0);
  await expect(status(second)).toContainText(/erased/i);
  await open(second);
  await expect(key(second)).toHaveValue("");
  await expect(modelField(second)).not.toHaveValue("unknown-before-erase-draft");
});

test("an erase delivered on the first verified read invalidates an older unknown-epoch draft", async ({ page, context }) => {
  const second = await context.newPage();
  await delaySettingsEvents(second);
  await second.addInitScript(denySettingsCoordinator, entry);
  await second.goto("/");
  await expect(second.getByRole("alert")).toContainText("open in another tab");
  await open(second);
  await key(second).fill("sk-unknown-before-notification-fake");
  await save(second);
  await open(second);
  await expect(key(second)).toHaveValue("sk-unknown-before-notification-fake");
  await erase(page);
  await expect(status(page)).toContainText("are erased");
  // The marker write can arrive without its later removal.
  await expect.poll(() => second.evaluate(() => Reflect.get(window, "hasDelayedSettingsWrite")())).toBe(true);
  await second.evaluate(() => Reflect.get(window, "restoreSettingsCoordinator")());
  await deliverSettingsEvents(second, true);
  await expect(settings(second)).toHaveCount(0);
  await open(second);
  await expect(key(second)).toHaveValue("");
});

test("startup warns when saved settings cannot be verified and opening Settings retries", async ({ page }) => {
  await open(page);
  await modelField(page).fill("saved-before-reload");
  await save(page);
  const saved = await stored(page);
  await page.addInitScript(denySettingsCoordinator, entry);
  await visit(page);
  await expect(status(page)).toContainText("saved settings could not be verified");
  expect(await stored(page)).toBe(saved);
  await open(page);
  await expect(modelField(page)).not.toHaveValue("saved-before-reload");
  await button(page, "Close").click();
  await page.evaluate(() => Reflect.get(window, "restoreSettingsCoordinator")());
  await open(page);
  await expect(modelField(page)).toHaveValue("saved-before-reload");
  await expect(status(page)).not.toContainText("saved settings could not be verified");
});

test("a raw clear after an app erase clears a visit-only key and draft", async ({ page, context }) => {
  await erase(page);
  await expect(status(page)).toContainText("are erased");
  const second = await secondTab(context);
  await denySettingsWrites(second);
  await open(second);
  await key(second).fill("sk-visit-before-clear-fake");
  await save(second);
  await expect(status(second)).toContainText("they last until you leave");
  await open(second);
  await expect(key(second)).toHaveValue("sk-visit-before-clear-fake");
  await modelField(second).fill("draft-before-raw-clear");
  await page.evaluate(() => {
    localStorage.setItem("subcheck-rows", "compact");
    localStorage.clear();
  });
  await expect(settings(second)).toHaveCount(0);
  await expect(status(second)).toContainText(/erased/i);
  await open(second);
  await expect(key(second)).toHaveValue("");
  await expect(modelField(second)).not.toHaveValue("draft-before-raw-clear");
});

test("a browser removal of the current settings entry closes the other tab’s draft", async ({ page, context }) => {
  await open(page);
  await key(page).fill("sk-before-removal-fake");
  await save(page);
  const second = await secondTab(context);
  await open(second);
  await expect(key(second)).toHaveValue("sk-before-removal-fake");
  await page.evaluate((name) => localStorage.removeItem(name), entry);
  await expect(settings(second)).toHaveCount(0);
  await expect(status(second)).toContainText(/erased/i);
});

test("a browser removal invalidates the other tab’s draft when IndexedDB is denied", async ({ page, context }) => {
  await open(page);
  await key(page).fill("sk-before-unverified-removal-fake");
  await save(page);
  const second = await secondTab(context);
  await open(second);
  await expect(key(second)).toHaveValue("sk-before-unverified-removal-fake");
  await second.evaluate(denySettingsCoordinator, entry);
  await page.evaluate((name) => localStorage.removeItem(name), entry);
  await expect(settings(second)).toHaveCount(0);
  await open(second);
  await expect(key(second)).toHaveValue("");
});

for (const outage of ["from the start", "later on"] as const) {
  withServer(`a removal that cannot be verified leaves settings entered after it (revision database lost ${outage})`, async ({ page, context, server }, info) => {
    await saveServer(page, server.url);
    const second = await secondTab(context);
    if (outage === "from the start") {
      await second.close();
      await page.addInitScript(denySettingsCoordinator, entry);
      await visit(page);
    } else {
      await page.evaluate(denySettingsCoordinator, entry);
    }
    const remover = outage === "from the start" ? await secondTab(context) : second;
    await openFiles(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
    const refreshed = await nextSettingsRefresh(page);
    await remover.evaluate((name) => localStorage.removeItem(name), entry);
    await refreshed();
    await open(page);
    await expect(key(page)).toHaveValue("");
    await button(page, "Close").click();
    await saveServer(page, server.url, "second-fake-key");
    await expect(status(page)).toContainText("they last until you leave");

    if (outage === "from the start") {
      expect(await keySent(page, server, () => button(page, "Scan").click())).toBe("second-fake-key");
    } else {
      // The database worked before, so another tab may have changed a key since: no check may start.
      for (let scan = 0; scan < 2; scan++) {
        await button(page, "Scan").click();
        await expect(status(page)).toContainText("Could not verify the saved settings");
      }
      expect(server.chats).toBe(0);
    }
    await open(page);
    await expect(key(page)).toHaveValue("second-fake-key");
  });
}

test("a delayed keyed removal leaves a verified newer draft intact", async ({ page, context }) => {
  await open(page);
  await key(page).fill("sk-before-delayed-removal-fake");
  await save(page);
  const second = await secondTab(context, { delayStorage: true });
  await page.evaluate((name) => localStorage.removeItem(name), entry);
  await erase(page);
  await expect(status(page)).toContainText("are erased");
  await open(page);
  await key(page).fill("sk-newer-than-removal-fake");
  await save(page);
  await open(second);
  await modelField(second).fill("draft-newer-than-removal");
  await deliverSettingsEvents(second);
  await second.evaluate((name) => navigator.locks.request(name, () => {}), entry);
  await expect(key(second)).toHaveValue("sk-newer-than-removal-fake");
  await expect(modelField(second)).toHaveValue("draft-newer-than-removal");
});

test("delayed app erase events preserve a visit-only draft opened after that erase", async ({ page, context }) => {
  const second = await secondTab(context, { delayStorage: true });
  await erase(page);
  await expect(status(page)).toContainText("are erased");
  await denySettingsWrites(second);
  await open(second);
  await key(second).fill("sk-visit-after-erase-fake");
  await save(second);
  await open(second);
  await modelField(second).fill("draft-after-app-erase");
  await deliverSettingsEvents(second);
  // Let the handlers for those notifications finish before inspecting the draft.
  await second.evaluate((name) => navigator.locks.request(name, () => {}), entry);
  await expect(key(second)).toHaveValue("sk-visit-after-erase-fake");
  await expect(modelField(second)).toHaveValue("draft-after-app-erase");
});

test("a revision left by an interrupted write cannot reopen an older entry", async ({ page }) => {
  await open(page);
  await key(page).fill("sk-before-interruption-fake");
  await save(page);
  await page.evaluate((name) => new Promise<void>((resolve, reject) => {
    const request = indexedDB.open(name, 1);
    request.onerror = () => reject(request.error);
    request.onsuccess = () => {
      const db = request.result;
      const transaction = db.transaction("revision", "readwrite");
      transaction.objectStore("revision").put(crypto.randomUUID(), "current");
      transaction.oncomplete = () => {
        db.close();
        resolve();
      };
      transaction.onabort = () => reject(transaction.error);
    };
  }), entry);
  await visit(page);
  await button(page, "Settings").click();
  await expect(status(page)).toContainText("The saved settings could not be verified");
  await expect(settings(page)).toHaveCount(0);
  await erase(page);
  await expect(status(page)).toContainText("are erased");
  expect(await stored(page)).toBeNull();
  await open(page);
  await expect(key(page)).toHaveValue("");
});
