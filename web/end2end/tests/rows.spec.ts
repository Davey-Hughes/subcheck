// The styles that the list's rows can be drawn in: how one is chosen and kept, and what a row shows in
// each, and how a click survives a live redraw. What a row says as Two Lines is look.spec.ts's.
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { expect, type Locator, type Page } from "@playwright/test";
import {
  FakeServer,
  fixture,
  folder,
  import_,
  leastOnTint,
  open,
  opener,
  readable,
  rows,
  saveSettings,
  scanned,
  test,
  useServer,
  visit,
} from "./helpers.js";
import {
  appliedRecords,
  manyRecords,
  namedTrackRecords,
  repeatedTypoRecords,
  timingRecords,
  typoRecords,
  unlikeTimingRecords,
  unreasonedRecords,
} from "./records.js";

let llm: FakeServer;
test.beforeEach(async ({ page }) => {
  llm = await FakeServer.start();
  await visit(page);
});
test.afterEach(() => llm.stop());

const button = (page: Page, name: string) => page.getByRole("button", { name, exact: true });
const menu = (page: Page) => page.getByRole("menu", { name: "Rows" });
const entry = (page: Page, name: string) => page.getByRole("menuitemradio", { name, exact: true });
/** The style that the menu says is in use, open or not. */
const inUse = (page: Page) => page.locator('#rows-menu [aria-checked="true"]');
const list = (page: Page) => page.getByRole("listbox", { name: "Findings" });
const status = (page: Page) => page.locator("footer").getByRole("status");
const counts = (page: Page) => page.getByRole("banner").locator("p");
const kept = (page: Page) => page.evaluate(() => localStorage.getItem("subcheck-rows"));

/** Has the list draw its rows as `name`. */
async function draw(page: Page, name: string) {
  await button(page, "Rows").click();
  await entry(page, name).click();
  await expect(inUse(page)).toHaveText(`✓${name}`);
}

/** Waits until what was asked of the page is drawn, and its list is scrolled for it. */
const drawn = (page: Page) =>
  page.evaluate(
    () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(() => done(null)))),
  );

const box = async (of: Locator) => (await of.boundingBox())!;

async function pressOn(page: Page, part: Locator) {
  const { x, y, width, height } = await box(part);
  const at = { x: x + width / 2, y: y + height / 2 };
  await page.mouse.move(at.x, at.y);
  await page.mouse.down();
  return at;
}

async function holdLine(page: Page) {
  await button(page, "Settings").click();
  await page.getByLabel(/^Subtitle lines per call/).fill("1");
  await saveSettings(page);
  let go!: () => void;
  const held = new Promise<void>((done) => {
    go = done;
  });
  await page.route(`${llm.url}/chat/completions`, async (route) => {
    if (route.request().postData()?.includes("Nothing amiss here.")) await held;
    await route.continue();
  });
  return go;
}

async function startHeldScan(page: Page, under: string) {
  await useServer(page, llm.url);
  const show = folder(under, "Show", { "E01.mkv": "typos.mkv", "E02.mkv": "typos.mkv" });
  const own = fixture("typos.mkv").toString("latin1").replace("Nothing wrong here.", "Nothing amiss here.");
  writeFileSync(join(show, "E02.mkv"), own, "latin1");
  const go = await holdLine(page);
  await open(page, show, 2);
  await button(page, "Scan 2 Files").click();
  await expect(rows(page)).toHaveCount(2);
  await expect(rows(page).nth(1)).not.toContainText("In 2 places");
  return go;
}

test("releasing a finding selects it after another episode joins its row", async ({ page }, info) => {
  const go = await startHeldScan(page, info.outputPath());
  const second = rows(page).nth(1);
  await expect(second).toContainText("E01");
  const original = await second.elementHandle();
  const id = await second.getAttribute("id");
  await pressOn(page, second.locator(".where"));
  await expect(second).toHaveAttribute("aria-selected", "false");
  go();
  await expect(second).toContainText("In 2 places");
  await expect(second).not.toHaveAttribute("id", id!);
  expect(await original.evaluate((row) => row.isConnected)).toBe(false);
  await page.mouse.up();
  await expect(second).toHaveAttribute("aria-selected", "true");
  await expect(list(page)).toHaveAttribute("aria-activedescendant", (await second.getAttribute("id"))!);
  await expect(rows(page)).toHaveCount(2);
});

async function startRecheck(page: Page, under: string) {
  await useServer(page, llm.url);
  const show = folder(under, "Show", { "E01.mkv": "typos.mkv", "E02.mkv": "typos.mkv" });
  await scanned(page, show, 2, 2);
  llm.hold = new Promise(() => {});
  await button(page, "Check Episode Again…").click();
  await button(page, "Yes").click();
  await expect(rows(page).first()).toContainText("Checking…");
}

async function finishRecheck(page: Page) {
  await button(page, "Cancel").evaluate((it: HTMLElement) => it.click());
  await expect(rows(page).first()).not.toContainText("Checking…");
}

const foldOf = (row: Locator) => row.getByRole("button", { name: "Show Each Episode" });

test("releasing a fold button after a recheck redraw unfolds its members once", async ({ page }, info) => {
  await startRecheck(page, info.outputPath());
  const first = rows(page).first();
  const fold = foldOf(first);
  const original = await fold.elementHandle();
  await pressOn(page, fold);
  await expect(fold).toHaveAttribute("aria-expanded", "false");
  await finishRecheck(page);
  expect(await original.evaluate((it) => it.isConnected)).toBe(false);
  await page.mouse.up();
  await expect(fold).toHaveAttribute("aria-expanded", "true");
  await expect(list(page).locator(".member")).toHaveCount(2);
  await expect(list(page)).toHaveAttribute("aria-activedescendant", (await first.getAttribute("id"))!);
});

test("moving the mouse after release does not lose the recovered fold click", async ({ page }, info) => {
  await startRecheck(page, info.outputPath());
  const fold = foldOf(rows(page).first());
  await pressOn(page, fold);
  await finishRecheck(page);
  await page.evaluate(() => {
    window.addEventListener("pointerup", (up) => {
      queueMicrotask(() => {
        window.dispatchEvent(new PointerEvent("pointermove", {
          pointerId: up.pointerId,
          pointerType: "mouse",
          buttons: 0,
          clientX: up.clientX + 40,
          clientY: up.clientY,
        }));
      });
    }, { once: true });
  });
  await page.mouse.up();
  await drawn(page);
  await expect(fold).toHaveAttribute("aria-expanded", "true");
  await expect(list(page).locator(".member")).toHaveCount(2);
});

test("a second redraw after release does not lose the recovered fold click", async ({ page }, info) => {
  await startRecheck(page, info.outputPath());
  const first = rows(page).first();
  const fold = foldOf(first);
  await pressOn(page, fold);
  await finishRecheck(page);
  const atRelease = await fold.elementHandle();
  // Let the worker redraw again before the page runs its deferred click.
  const now = Date.now();
  await page.clock.install({ time: now });
  await page.clock.pauseAt(now + 60_000);
  await page.mouse.up();
  await button(page, "Accept").evaluate((it: HTMLElement) => it.click());
  await expect(first.locator(".tone-accepted")).toBeVisible();
  expect(await atRelease.evaluate((it) => it.isConnected)).toBe(false);
  await expect(fold).toHaveAttribute("aria-expanded", "false");
  await page.clock.resume();
  await drawn(page);
  await expect(fold).toHaveAttribute("aria-expanded", "true");
  await expect(list(page).locator(".member")).toHaveCount(2);
});

test("a second press lets the accepted fold click finish before its own release", async ({ page }, info) => {
  await startRecheck(page, info.outputPath());
  const fold = foldOf(rows(page).first());
  await pressOn(page, fold);
  await finishRecheck(page);
  const now = Date.now();
  await page.clock.install({ time: now });
  await page.clock.pauseAt(now + 60_000);
  await page.mouse.up();
  await expect(fold).toHaveAttribute("aria-expanded", "false");
  await pressOn(page, fold);
  await expect(fold).toHaveAttribute("aria-expanded", "true");
  await expect(list(page).locator(".member")).toHaveCount(2);
  await page.mouse.up();
  await page.clock.resume();
  await drawn(page);
  await expect(fold).toHaveAttribute("aria-expanded", "false");
  await expect(list(page).locator(".member")).toHaveCount(0);
});

test("a recovered fold click works with text already selected elsewhere", async ({ page }, info) => {
  await startRecheck(page, info.outputPath());
  const fold = foldOf(rows(page).first());
  const original = await fold.elementHandle();
  await page.getByRole("banner").getByRole("heading", { name: "Show", exact: true }).evaluate((it) => {
    window.getSelection()!.selectAllChildren(it);
  });
  // Keep the pre-existing selection through the native press.
  await fold.evaluate((it) => it.addEventListener("mousedown", (event) => event.preventDefault(), { once: true }));
  await pressOn(page, fold);
  await finishRecheck(page);
  expect(await original.evaluate((it) => it.isConnected)).toBe(false);
  expect(await page.evaluate(() => window.getSelection()!.toString())).toBe("Show");
  await page.mouse.up();
  await drawn(page);
  await expect(fold).toHaveAttribute("aria-expanded", "true");
  await expect(list(page).locator(".member")).toHaveCount(2);
});

test("dragging across a finding's text does not select its replacement", async ({ page }, info) => {
  await startRecheck(page, info.outputPath());
  const second = rows(page).nth(1);
  const original = await second.elementHandle();
  const { x, y, width, height } = await box(second.locator(".where"));
  await page.mouse.move(x + 1, y + height / 2);
  await page.mouse.down();
  await page.mouse.move(x + width - 1, y + height / 2, { steps: 5 });
  expect(await page.evaluate(() => window.getSelection()!.toString())).not.toBe("");
  await finishRecheck(page);
  expect(await original.evaluate((it) => it.isConnected)).toBe(false);
  await page.mouse.up();
  await drawn(page);
  await expect(second).toHaveAttribute("aria-selected", "false");
});

test("a review reset cancels a press even when the same finding comes back", async ({ page }, info) => {
  const records = repeatedTypoRecords(info);
  await import_(page, records);
  const first = rows(page).first();
  const fold = foldOf(first);
  await expect(fold).toBeVisible();
  const original = await fold.elementHandle();
  const id = await first.getAttribute("id");
  const at = await pressOn(page, fold);
  await button(page, "Records").evaluate((it: HTMLElement) => it.click());
  await page.locator("#import").setInputFiles(records);
  await expect.poll(() => original.evaluate((it) => it.isConnected)).toBe(false);
  await expect(first).toHaveAttribute("id", id!);
  expect(await underMouse(fold, at)).toBe(true);
  await page.mouse.up();
  await drawn(page);
  await expect(fold).toHaveAttribute("aria-expanded", "false");
  await expect(list(page).locator(".member")).toHaveCount(0);
});

/** The element under the stationary mouse after a redraw. */
const underMouse = (part: Locator, at: { x: number; y: number }) =>
  part.evaluate((it, { x, y }) => it.contains(document.elementFromPoint(x, y)), at);

test("a new fold button under a press on the row does not unfold or select it", async ({ page }, info) => {
  const go = await startHeldScan(page, info.outputPath());
  const second = rows(page).nth(1);
  const at = await pressOn(page, second.locator(".fold"));
  go();
  const fold = foldOf(second);
  await expect(fold).toBeVisible();
  expect(await underMouse(fold, at)).toBe(true);
  await page.mouse.up();
  await drawn(page);
  await expect(fold).toHaveAttribute("aria-expanded", "false");
  await expect(second).toHaveAttribute("aria-selected", "false");
});

test("a release on the same finding beside its old fold button does nothing", async ({ page }, info) => {
  await startRecheck(page, info.outputPath());
  const [first, second] = [rows(page).first(), rows(page).nth(1)];
  await second.click();
  const at = await pressOn(page, foldOf(first));
  await finishRecheck(page);
  // Change the hit area without moving the pointer or changing the finding.
  await foldOf(first).evaluate((it) => (it.style.transform = "translateX(40px)"));
  expect(await underMouse(first, at)).toBe(true);
  expect(await underMouse(foldOf(first), at)).toBe(false);
  await page.mouse.up();
  await drawn(page);
  await expect(foldOf(first)).toHaveAttribute("aria-expanded", "false");
  await expect(second).toHaveAttribute("aria-selected", "true");
});

test("a different finding that moves under the mouse is not selected", async ({ page }, info) => {
  await startRecheck(page, info.outputPath());
  const [first, second] = [rows(page).first(), rows(page).nth(1)];
  await second.click();
  await expect(second).toHaveAttribute("aria-selected", "true");
  await drawn(page);
  const original = await second.elementHandle();
  const at = await pressOn(page, second.locator(".where"));
  await finishRecheck(page);
  expect(await original.evaluate((it) => it.isConnected)).toBe(false);
  // Swap their visual positions while keeping the mouse still.
  const { height } = await box(first);
  await first.evaluate((it, h) => (it.style.transform = `translateY(${h}px)`), height);
  await second.evaluate((it, h) => (it.style.transform = `translateY(-${h}px)`), height);
  expect(await underMouse(first, at)).toBe(true);
  await page.mouse.up();
  await drawn(page);
  await expect(first).toHaveAttribute("aria-selected", "false");
  await expect(second).toHaveAttribute("aria-selected", "true");
});

test("a release on a parent does not select it in place of its vanished member", async ({ page }, info) => {
  await startRecheck(page, info.outputPath());
  const parent = rows(page).first();
  const fold = foldOf(parent);
  await fold.click();
  const member = list(page).locator(".member").first();
  await expect(member).toBeVisible();
  await drawn(page);
  const { height } = await box(parent);
  const at = await pressOn(page, member.locator(".where"));
  await fold.evaluate((it: HTMLElement) => it.click());
  await expect(member).toHaveCount(0);
  const other = rows(page).nth(1);
  await other.evaluate((it: HTMLElement) => it.click());
  await expect(other).toHaveAttribute("aria-selected", "true");
  await parent.evaluate((it, height) => (it.style.transform = `translateY(${height}px)`), height);
  await other.evaluate((it) => (it.style.pointerEvents = "none"));
  expect(await underMouse(parent, at)).toBe(true);
  await page.mouse.up();
  await drawn(page);
  await expect(parent).toHaveAttribute("aria-selected", "false");
  await expect(other).toHaveAttribute("aria-selected", "true");
});

for (const reason of ["blur", "pointer cancellation", "a drag back to its start"]) {
  test(`a redraw does not unfold a held button after ${reason}`, async ({ page }, info) => {
    await startRecheck(page, info.outputPath());
    const [first, second] = [rows(page).first(), rows(page).nth(1)];
    await second.click();
    await expect(second).toHaveAttribute("aria-selected", "true");
    await drawn(page);
    if (reason === "a drag back to its start") {
      await list(page).evaluate((it) => {
        it.style.maxHeight = "80px";
        it.scrollTop = 12;
      });
    }
    const offset = await list(page).evaluate((it) => it.scrollTop);
    if (reason === "a drag back to its start") expect(offset).toBeGreaterThan(0);
    const fold = foldOf(first);
    if (reason === "pointer cancellation") {
      await fold.evaluate((it: HTMLElement) => {
        it.addEventListener("pointerdown", (press) => (it.dataset.pressedPointer = String(press.pointerId)), {
          once: true,
        });
      });
    }
    const at = await pressOn(page, fold);
    expect(await list(page).evaluate((it) => it.scrollTop)).toBe(offset);
    if (reason === "blur") {
      await page.evaluate(() => window.dispatchEvent(new FocusEvent("blur")));
    } else if (reason === "pointer cancellation") {
      const pointer = await fold.getAttribute("data-pressed-pointer");
      expect(pointer).toMatch(/^\d+$/);
      await fold.evaluate((it, pointerId) => {
        it.dispatchEvent(new PointerEvent("pointercancel", { bubbles: true, pointerId }));
      }, Number(pointer));
    } else {
      await page.mouse.move(at.x + 30, at.y);
      await page.mouse.move(at.x, at.y);
    }
    await finishRecheck(page);
    expect(await underMouse(fold, at)).toBe(true);
    await page.mouse.up();
    await drawn(page);
    await expect(fold).toHaveAttribute("aria-expanded", "false");
    await expect(second).toHaveAttribute("aria-selected", "true");
    expect(await list(page).evaluate((it) => it.scrollTop)).toBe(offset);
  });
}

test("Enter and a native click each toggle a fold button once", async ({ page }, info) => {
  await import_(page, repeatedTypoRecords(info));
  const fold = foldOf(rows(page).first());
  await list(page).focus();
  await page.keyboard.press("Home");
  await page.keyboard.press("Enter");
  await expect(fold).toHaveAttribute("aria-expanded", "true");
  await expect(list(page).locator(".member")).toHaveCount(2);
  await fold.click();
  await expect(fold).toHaveAttribute("aria-expanded", "false");
  await expect(list(page).locator(".member")).toHaveCount(0);
  // The next Enter goes through the list's existing keyboard path.
  await list(page).focus();
  await page.keyboard.press("Enter");
  await expect(fold).toHaveAttribute("aria-expanded", "true");
  await expect(list(page).locator(".member")).toHaveCount(2);
});

/** Whether some of its text is cut off. */
const cut = (of: Locator) => of.evaluate((e) => e.scrollWidth > e.clientWidth);

test("Rows offers three styles, and says which is in use", async ({ page }, info) => {
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  await button(page, "Rows").click();
  await expect(menu(page).getByRole("menuitemradio")).toHaveText(["Compact", "✓Two Lines", "Rich"]);
  for (const name of ["Compact", "Two Lines", "Rich"]) {
    await expect(entry(page, name)).toHaveAttribute("aria-checked", String(name === "Two Lines"));
  }
  // The button takes its height from the room around the heading, and nothing from the list.
  const heading = page.locator(".list").getByRole("heading");
  const above = heading.locator("..");
  expect((await box(above)).height).toBe((await box(heading)).height);
  // At the right of the list, where the page can have no room for it but to the left.
  const [at, over] = [await box(button(page, "Rows")), await box(menu(page))];
  expect(over.x + over.width).toBeCloseTo(at.x + at.width, 0);
  await expect(menu(page)).toBeInViewport({ ratio: 1 });

  // It lies over the list, where nothing is decided unseen.
  for (const key of ["j", "a", "e"]) await page.keyboard.press(key);
  await expect(menu(page)).toBeVisible();
  await expect(counts(page)).toContainText("2 to review");
  await expect(rows(page).first()).toHaveAttribute("aria-selected", "true");
  await page.keyboard.press("Escape");
  await expect(menu(page)).toBeHidden();
  await expect(button(page, "Rows")).toBeFocused();

  // By the mouse the keys go on in the list, where Enter is a row's.
  await draw(page, "Compact");
  await expect(menu(page)).toBeHidden();
  await expect(list(page)).toBeFocused();
  // By a key they stay where they are.
  await button(page, "Rows").focus();
  await page.keyboard.press("ArrowDown");
  await expect(entry(page, "Compact")).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(inUse(page)).toHaveText("✓Two Lines");
  await expect(menu(page)).toBeHidden();
  await expect(button(page, "Rows")).toBeFocused();
});

test("one menu is open at a time", async ({ page }, info) => {
  await import_(page, timingRecords(info));
  const files = page.getByRole("menu", { name: "Open…" });
  await button(page, "Rows").click();
  await expect(entry(page, "Compact")).toBeFocused();
  await opener(page).click();
  await expect(menu(page)).toBeHidden();
  await expect(files).toBeVisible();
  await button(page, "Rows").click();
  await expect(files).toBeHidden();
  await expect(menu(page)).toBeVisible();
});

test("a menu that goes with its list does not hold the page's keys", async ({ page }, info) => {
  await import_(page, timingRecords(info));
  await expect(rows(page)).toHaveCount(2);
  await button(page, "Records").click();
  await button(page, "Erase Everything").click();
  // At once, so that the menu is open before the page hears that the records are gone.
  await page.evaluate(() => {
    const press = (name: string) =>
      [...document.querySelectorAll("button")].find((b) => b.textContent!.startsWith(name))!.click();
    press("Erase It All");
    press("Rows");
  });
  await expect(status(page)).toContainText("are erased from this browser");
  await expect(button(page, "Rows")).toHaveCount(0);
  await page.keyboard.press("?");
  await expect(page.getByRole("dialog", { name: "Keyboard Shortcuts" })).toBeVisible();
});

test("a Compact row is one line with its state's mark, its place and its change", async ({ page }, info) => {
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  const row = rows(page).first();
  const { height } = await box(row);
  const name = "Typo, E01 · 0:01, We should leave befor, now before it rains., To review";
  await expect(row).toHaveAccessibleName(name);
  await draw(page, "Compact");
  await expect(row).toHaveText("●E01 0:01befor → before");
  await expect(row.locator("s")).toHaveText("befor");
  await expect(row.locator("b")).toHaveText("before");
  await expect(row.locator(".badge")).toHaveCount(0);
  await expect(row).toHaveAccessibleName(name);
  for (const part of ["●", "E01 0:01"]) {
    await expect(row.getByText(part, { exact: true })).toHaveAttribute("title", "Typo, To review");
  }
  expect((await box(row)).height).toBeLessThan(height * 0.75);
  await page.keyboard.press("a");
  await expect(row).toHaveText("✓E01 0:01befor → before");
  await expect(row.getByText("✓")).toHaveAttribute("title", "Typo, Accepted");
  await draw(page, "Two Lines");
  await expect(row).toHaveText("TypoE01 · 0:01✓ AcceptedWe should leave befor before it rains.");
  expect((await box(row)).height).toBe(height);
});

for (const [line, corrected, shown] of [
  ["Befor", "", "Befor →"],
  ["", "Before", "→ Before"],
  // Another space between two words is not marked.
  ["We  left it", "We left it", "We left it"],
  // Within a line a word beside the change is marked with it, so that each side of the arrow has one.
  ["We left befor it", "We left it", "left befor → left"],
]) {
  test(`a Compact row says ${shown} of "${line}" for "${corrected}"`, async ({ page }, info) => {
    await import_(page, typoRecords(info, line, corrected));
    await draw(page, "Compact");
    await expect(rows(page).locator(".change")).toHaveText(shown);
  });
}

test("a Compact row of several unfolds, and its episodes sit further in", async ({ page }, info) => {
  await import_(page, unlikeTimingRecords(info));
  await draw(page, "Compact");
  await expect(rows(page)).toHaveCount(2);
  const row = rows(page).filter({ hasText: "×" });
  const members = row.locator("~ .member");
  await expect(row.locator(".change")).toHaveText("1 frame late × 1 · 2 frames late × 1");
  await expect(row).toHaveAccessibleName(/^Timing, In 2 places, E01 · Dialogue a frame late, 1 frame late × 1/);
  await row.getByRole("button", { name: "Show Each Episode" }).click();
  await expect(rows(page)).toHaveCount(4);
  await expect(members.locator(".where")).toHaveText(["E01 Dialogue a frame late", "E02 Dialogue a frame late"]);
  await expect(members.first().locator(".change")).toHaveText("1 frame late → shift 1 frame earlier");
  const [mark, further] = [row, members.first()].map((one) => one.locator(".state"));
  expect((await box(further)).x).toBeGreaterThan((await box(mark)).x + 5);
  await row.getByRole("button", { name: "Show Each Episode" }).click();
  await expect(rows(page)).toHaveCount(2);
});

/** That `words` are at the right end of `row`, past its padding. */
async function atTheRight(row: Locator, words: string) {
  const note = row.locator(".aside");
  await expect(note).toHaveText(words);
  const [whole, at] = [await box(row), await box(note)];
  const left = whole.x + whole.width - at.x - at.width;
  expect(left).toBeGreaterThan(0);
  expect(left).toBeLessThan(20);
}

test("a Compact row's note is at its right", async ({ page }, info) => {
  await import_(page, timingRecords(info));
  await draw(page, "Compact");
  await atTheRight(rows(page).first(), "Not open");
});

test("what apply did is at a Compact row's right", async ({ page }, info) => {
  const { records, show } = appliedRecords(info);
  await open(page, show, 1);
  await import_(page, records);
  await draw(page, "Compact");
  await atTheRight(rows(page).first(), "Applied");
  await expect(rows(page).nth(1).locator(".aside")).toHaveCount(0);
});

test("a Compact row says at its right that it is being checked", async ({ page }, info) => {
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  await draw(page, "Compact");
  llm.hold = new Promise(() => {});
  await page.keyboard.press("c");
  await expect(page.locator("footer").getByRole("alert")).toContainText("E01");
  await page.keyboard.press("y");
  await atTheRight(rows(page).first(), "Checking…");
});

test("the style is kept, and one the page does not know is Two Lines", async ({ page }, info) => {
  await import_(page, timingRecords(info));
  await expect(rows(page)).toHaveCount(2);
  expect(await kept(page)).toBeNull();
  await draw(page, "Compact");
  expect(await kept(page)).toBe("compact");
  await page.reload();
  await expect(rows(page).first().locator(".change")).toBeVisible();
  await expect(inUse(page)).toHaveText("✓Compact");

  await page.evaluate(() => localStorage.setItem("subcheck-rows", "sepia"));
  await page.reload();
  await expect(rows(page).first().locator(".badge")).toBeVisible();
  await expect(inUse(page)).toHaveText("✓Two Lines");
});

async function erase(page: Page) {
  await button(page, "Records").click();
  await button(page, "Erase Everything").click();
  await button(page, "Erase It All").click();
}

test("an erase takes the style with it, or says that it could not", async ({ page }, info) => {
  const records = timingRecords(info);
  await import_(page, records);
  await draw(page, "Compact");
  await erase(page);
  await expect(status(page)).toHaveText("Your records, settings and keys are erased from this browser.");
  expect(await kept(page)).toBeNull();
  await import_(page, records);
  await expect(rows(page).first().locator(".badge")).toBeVisible();

  await draw(page, "Compact");
  await page.evaluate(() => {
    const remove = Storage.prototype.removeItem;
    Storage.prototype.removeItem = function (name) {
      if (name === "subcheck-rows") throw new DOMException("no", "SecurityError");
      remove.call(this, name);
    };
  });
  await erase(page);
  await expect(status(page)).toContainText("The browser still has your settings and keys. Erase");
  // What it does give up is gone all the same.
  expect(await page.evaluate(() => localStorage.getItem("subcheck-settings"))).toBeNull();
});

test("a style that the browser would not keep lasts until the page is left", async ({ page }, info) => {
  await import_(page, timingRecords(info));
  await expect(rows(page)).toHaveCount(2);
  await page.evaluate(() => {
    Storage.prototype.setItem = () => {
      throw new DOMException("full", "QuotaExceededError");
    };
  });
  await draw(page, "Compact");
  await expect(rows(page).first().locator(".change")).toBeVisible();
  await expect(status(page)).toHaveText(
    "The browser would not keep the row style: it lasts until you leave.",
  );
  await page.reload();
  await expect(rows(page).first().locator(".badge")).toBeVisible();
});

test("the selected finding stays so, and in sight, through every change of style", async ({ page }, info) => {
  await import_(page, manyRecords(info, 60));
  await expect(rows(page)).toHaveCount(60);
  for (const at of [59, 40]) {
    const row = rows(page).nth(at);
    await page.keyboard.press("End");
    for (let up = 59; up > at; up -= 1) await page.keyboard.press("k");
    await expect(row).toHaveAttribute("aria-selected", "true");
    for (const name of ["Compact", "Two Lines", "Rich", "Compact", "Two Lines"]) {
      await draw(page, name);
      await drawn(page);
      await expect(row).toHaveAttribute("aria-selected", "true");
      await expect(row, `${at} as ${name}`).toBeInViewport({ ratio: 0.99 });
    }
  }
});

test("the style waits while a wording is written", async ({ page }, info) => {
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  await expect(button(page, "Rows")).toBeEnabled();
  await expect(button(page, "Rows")).not.toHaveAttribute("title");
  await button(page, "Edit Wording…").click();
  await expect(button(page, "Rows")).toBeDisabled();
  await expect(button(page, "Rows")).toHaveAttribute("title", "Accept or cancel your wording first");
  await page.keyboard.press("Escape");
  await expect(button(page, "Rows")).toBeEnabled();
});

test("a change of style leaves another tab's Settings box as it is", async ({ page, context }, info) => {
  await import_(page, timingRecords(info));
  await expect(rows(page)).toHaveCount(2);
  const second = await context.newPage();
  await second.goto("/");
  await expect(second.getByRole("alert")).toContainText("open in another tab");
  await button(second, "Settings").click();
  await second.getByLabel("API key").fill("sk-made-up");
  const heard = second.evaluate(
    () => new Promise((done) => addEventListener("storage", (event) => done(event.key), { once: true })),
  );
  await draw(page, "Compact");
  expect(await heard).toBe("subcheck-rows");
  await drawn(second);
  await expect(second.getByRole("dialog", { name: "Settings" })).toBeVisible();
  await expect(second.getByLabel("API key")).toHaveValue("sk-made-up");
});

test("a narrow Compact row keeps its mark, then its place, and does not widen the page", async ({ page }, info) => {
  await page.setViewportSize({ width: 360, height: 740 });
  const width = () => page.evaluate(() => document.documentElement.scrollWidth);
  await import_(page, typoRecords(info, "One ".repeat(60), "Two ".repeat(60)));
  await draw(page, "Compact");
  // The first of them, and then the one with the long name.
  const row = rows(page).filter({ hasText: /One|Dialogue Dialogue/ });
  const parts = [".state", ".where", ".change", ".aside"].map((part) => row.locator(part));
  const [mark, place, change, note] = parts;
  const { width: whole } = await box(mark);
  // The change gives way first.
  expect(await Promise.all(parts.map(cut))).toEqual([false, false, true, false]);
  expect((await box(change)).width).toBeGreaterThan(0);
  expect(await width()).toBe(360);

  // A name with no end takes the room of all but the mark.
  await import_(page, namedTrackRecords(info, "Dialogue ".repeat(20).trim()));
  await expect(place).toContainText("Dialogue Dialogue");
  expect(await cut(place)).toBe(true);
  expect((await box(change)).width).toBe(0);
  expect((await box(note)).width).toBeLessThan(1);
  expect((await box(mark)).width).toBe(whole);
  const [all, at] = [await box(row), await box(place)];
  expect(at.x + at.width).toBeLessThanOrEqual(all.x + all.width);
  expect(all.x + all.width).toBeLessThanOrEqual(360);
  expect(await width()).toBe(360);
});

test("a Compact row's words can be read in every palette, selected and not", async ({ page }, info) => {
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv", "E02.mkv": "typos.mkv" }), 2, 2);
  await rows(page).first().locator(".fold").click();
  await expect(rows(page)).toHaveCount(4);
  await draw(page, "Compact");
  const [mixed, accepted, rejected, review] = [0, 1, 2, 3].map((at) => rows(page).nth(at));
  await accepted.click();
  await page.keyboard.press("a");
  await rejected.click();
  await page.keyboard.press("r");
  const looks = [
    [mixed, "◐", "mixed"],
    [accepted, "✓", "accepted"],
    [rejected, "✕", "rejected"],
    [review, "●", "review"],
  ] as const;
  for (const [row, mark, state] of looks) {
    await expect(row.locator(".state")).toHaveText(mark);
    await row.click();
    await expect(row).toHaveAttribute("aria-selected", "true");
    await readable(page, [
      [row.locator(".state"), (at) => leastOnTint[at]?.[state]],
      [row.locator("s"), (at) => leastOnTint[at]?.rejected],
      [row.locator("b"), (at) => leastOnTint[at]?.accepted],
      [row.locator(".where"), () => undefined],
      [row.locator(".change"), () => undefined],
    ]);
  }
  for (const [row] of looks.slice(0, 3)) {
    await expect(row).toHaveAttribute("aria-selected", "false");
    const parts = [".state", "s", "b", ".where", ".change"].map((part) => row.locator(part));
    await readable(page, parts.map((part) => [part, () => undefined]));
  }
});

test("a Compact row's note can be read in every palette, selected and not", async ({ page }, info) => {
  await import_(page, timingRecords(info));
  await draw(page, "Compact");
  const [first, second] = [rows(page).first(), rows(page).nth(1)];
  await first.click();
  await expect(first).toHaveAttribute("aria-selected", "true");
  await expect(second).toHaveAttribute("aria-selected", "false");
  const notes = [first, second].map((row) => row.getByText("Not open"));
  await readable(page, notes.map((part) => [part, () => undefined]));
});

test("a Rich row adds its reason and a tile with its line, the change struck", async ({ page }, info) => {
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  const row = rows(page).first();
  const { height } = await box(row);
  await draw(page, "Rich");
  await expect(row.locator(".first")).toHaveText("TypoE01 · 0:01● To review");
  await expect(row.locator(".line")).toHaveText("We should leave befor before it rains.");
  await expect(row.locator(".reason")).toHaveText("planted typo");
  await expect(row.locator(".tile")).toHaveText("We should leave befor it rains.");
  await expect(row.locator(".tile s")).toHaveText("befor");
  await expect(row).toHaveAccessibleName(
    "Typo, E01 · 0:01, We should leave befor, now before it rains., planted typo, To review",
  );
  expect((await box(row)).height).toBeGreaterThan(height * 1.3);
});

test("a Rich row of several has its fixes, counted, in its tile", async ({ page }, info) => {
  await import_(page, unlikeTimingRecords(info));
  await draw(page, "Rich");
  const row = rows(page).filter({ hasText: "×" });
  await expect(row.locator(".tile")).toHaveText("1 frame late × 1 · 2 frames late × 1");
  await expect(row.locator("s")).toHaveCount(0);
  await row.getByRole("button", { name: "Show Each Episode" }).click();
  await expect(rows(page)).toHaveCount(4);
  // Each member has a tile of its own, further in than the row's, as its other parts are.
  const member = row.locator("~ .member").first();
  await expect(member.locator(".tile s")).toHaveText("1 frame late");
  expect((await box(member.locator(".tile"))).x).toBeGreaterThan((await box(row.locator(".tile"))).x + 5);
});

/** How far the tile of `row` is from 16:9, and how wide it is of the row. */
async function tiled(row: Locator) {
  const [whole, tile] = [await box(row), await box(row.locator(".tile"))];
  return { ...tile, off: Math.abs(tile.height - (tile.width * 9) / 16), quarter: whole.width / 4 };
}

/** That the badge and the state of `row` are whole, and in it. */
async function whole(row: Locator) {
  const all = await box(row);
  for (const part of [".badge", ".state"]) {
    expect(await cut(row.locator(part)), part).toBe(false);
    const at = await box(row.locator(part));
    expect(at.x, part).toBeGreaterThan(all.x);
    expect(at.x + at.width, part).toBeLessThanOrEqual(all.x + all.width);
  }
}

for (const width of [1280, 360]) {
  test(`a Rich row's tile is 16:9, and at most a quarter of its row, ${width} px wide`, async ({ page }, info) => {
    await page.setViewportSize({ width, height: 740 });
    await import_(page, unlikeTimingRecords(info));
    await draw(page, "Rich");
    await rows(page).filter({ hasText: "×" }).locator(".fold").click();
    await expect(rows(page)).toHaveCount(4);
    for (const row of await rows(page).all()) {
      const { width: wide, off, quarter } = await tiled(row);
      expect(off).toBeLessThanOrEqual(1);
      // As tall as the lines beside it, where a quarter of the row lets it.
      const { height } = await box(row.locator(".lines"));
      const most = Math.min(quarter, (height * 16) / 9);
      expect(wide).toBeLessThanOrEqual(most + 1);
      // In a wide font the badge and the state can take room from it, once nothing between them has any.
      const between = await box(row.locator(".between"));
      if (between.width > 0) expect(wide).toBeGreaterThanOrEqual(most - 1);
      await whole(row);
    }
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(width);
  });
}

test("a Rich row's tile gives way to its badge and its state", async ({ page }, info) => {
  await page.setViewportSize({ width: 360, height: 740 });
  await import_(page, timingRecords(info));
  await draw(page, "Rich");
  const row = rows(page).first();
  // As narrow as leaves the two, and what is around them, 40 px for the tile: under a quarter.
  const parts = [".fold", ".badge", ".state"].map((part) => row.locator(part));
  const taken = (await Promise.all(parts.map(box))).reduce((sum, { width }) => sum + width, 0);
  await row.evaluate((e, width) => e.parentElement!.style.setProperty("width", `${width}px`), taken + 85);
  const { width, off, quarter } = await tiled(row);
  expect(width).toBeGreaterThan(5);
  expect(width).toBeLessThan(quarter - 5);
  expect(off).toBeLessThanOrEqual(1);
  await whole(row);
});

/** What the first line of `row` shows between its badge and its state: the place, and the labels beside it. */
const between = (row: Locator) =>
  row.locator(".between").evaluate((all) => {
    const room = all.getBoundingClientRect();
    const place = all.querySelector(".where")!;
    const cut = (e: Element) => e.scrollWidth > e.clientWidth;
    const labels = [...all.querySelectorAll(".aside")].map((label) => {
      const at = label.getBoundingClientRect();
      // How much of it is in sight: one below the line is not.
      const width = at.top < room.bottom - 1 ? at.width : 0;
      return { width, ems: width / parseFloat(getComputedStyle(label).fontSize), cut: cut(label) };
    });
    const { left, width } = place.getBoundingClientRect();
    return { room: room.width, place: width, before: left - room.left, cut: cut(place), labels };
  });

test("a narrow Rich row keeps its place until its count and its note are gone", async ({ page }, info) => {
  await import_(page, repeatedTypoRecords(info));
  await draw(page, "Rich");
  const row = rows(page).first();
  await expect(row.locator(".between")).toHaveText("In 2 placesE01 · 0:01Not open");
  const seen = { whole: 0, squeezed: 0, cut: 0 };
  // By steps, so that each stage is met whatever the font.
  for (let width = 900; width >= 240; width -= 20) {
    await page.setViewportSize({ width, height: 740 });
    const now = await between(row);
    const said = `${width} px: ${JSON.stringify(now)}`;
    if (now.cut) {
      // It has all the room there is, the gaps of the two included.
      for (const label of now.labels) expect(label.width, said).toBe(0);
      expect(now.place, said).toBeGreaterThan(now.room - 1);
    }
    // A label with room for no more than a letter or an ellipsis shows neither, and leaves no hole.
    for (const label of now.labels) if (label.width > 0) expect(label.ems, said).toBeGreaterThan(2);
    if (now.labels[0].width === 0) expect(now.before, said).toBeLessThan(1);
    const all = now.labels.every((label) => label.width > 0 && !label.cut);
    seen[now.cut ? "cut" : all ? "whole" : "squeezed"] += 1;
    await whole(row);
  }
  for (const [stage, times] of Object.entries(seen)) expect(times, stage).toBeGreaterThan(0);
});

test("a long track name in a Rich row takes the count's room and the note's, and is cut", async ({ page }, info) => {
  await import_(page, namedTrackRecords(info, "Dialogue ".repeat(20).trim()));
  await draw(page, "Rich");
  const row = rows(page).filter({ hasText: "Dialogue Dialogue" });
  for (const width of [1280, 700, 360]) {
    await page.setViewportSize({ width, height: 740 });
    const { room, place, cut, labels } = await between(row);
    expect(cut, `${width} px`).toBe(true);
    expect(labels).toHaveLength(1);
    expect(labels[0].width, `${width} px`).toBe(0);
    expect(place, `${width} px`).toBeGreaterThan(room - 1);
    await expect(row.locator(".where")).toHaveCSS("text-overflow", "ellipsis");
    await whole(row);
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(width);
  }
});

for (const width of [1280, 360]) {
  test(`a long line in a Rich row's tile ends in whole lines, ${width} px wide`, async ({ page }, info) => {
    await page.setViewportSize({ width, height: 740 });
    await import_(page, typoRecords(info, "One ".repeat(60).trim(), "Two ".repeat(60).trim()));
    await draw(page, "Rich");
    const tile = rows(page).first().locator(".tile");
    const { lines, left, fits, room, overflow } = await tile.locator(".said").evaluate((said) => {
      const one = parseFloat(getComputedStyle(said).lineHeight);
      const around = getComputedStyle(said.parentElement!);
      const inside = said.parentElement!.clientHeight - parseFloat(around.paddingTop) - parseFloat(around.paddingBottom);
      const height = said.getBoundingClientRect().height;
      return {
        lines: height / one,
        left: said.scrollHeight - said.clientHeight,
        fits: Math.floor(inside / one),
        room: inside - height,
        // What ends in an ellipsis where more follows.
        overflow: getComputedStyle(said).webkitLineClamp,
      };
    });
    expect(lines).toBeCloseTo(Math.min(3, fits), 1);
    expect(overflow).toBe(String(Math.round(lines)));
    expect(room).toBeGreaterThanOrEqual(0);
    // There is more of it, which is not shown.
    expect(left).toBeGreaterThan(0);
    // At the tile's foot.
    const [all, words] = [await box(tile), await box(tile.locator(".said"))];
    expect(all.y + all.height - words.y - words.height).toBeLessThan(8);
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(width);
  });
}

test("the ellipsis in a Rich row's tile is whole, wherever its line ends", async ({ page }, info) => {
  await import_(page, typoRecords(info, "One befor two ".repeat(20).trim(), "One before two ".repeat(20).trim()));
  await draw(page, "Rich");
  const said = rows(page).first().locator(".said");
  // The words fall otherwise in each, whatever the font.
  for (let width = 300; width < 400; width += 7) {
    await page.setViewportSize({ width, height: 740 });
    // What sticks out of a box is counted with the box's padding after it.
    const past = await said.evaluate(
      (e) => e.scrollWidth - parseFloat(getComputedStyle(e).paddingRight) - e.clientWidth,
    );
    expect(past, `${width} px`).toBeLessThanOrEqual(0.5);
  }
});

test("a Rich row with no reason is as tall as one with", async ({ page }, info) => {
  await import_(page, unreasonedRecords(info));
  await draw(page, "Rich");
  const [without, with_] = [rows(page).first(), rows(page).nth(1)];
  await expect(without.locator(".reason")).toHaveText("");
  await expect(with_.locator(".reason")).toHaveText("planted typo");
  // Its name goes without it too.
  await expect(without).toHaveAccessibleName(/ it rains\., Not open, To review$/);
  expect((await box(without)).height).toBe((await box(with_)).height);
  const [short, tall] = [without, with_].map((row) => row.locator(".reason"));
  expect((await box(short)).height).toBeCloseTo((await box(tall)).height, 1);
});

test("Compact, Rich and Two Lines each leave nothing of the other", async ({ page }, info) => {
  await import_(page, timingRecords(info));
  const row = rows(page).first();
  await expect(row.locator(".badge")).toBeVisible();
  const { height } = await box(row);
  const parts = async () => {
    const all = [".compact", ".first", ".line", ".reason", ".tile"].map((part) => row.locator(part));
    return Promise.all(all.map((part) => part.count()));
  };
  await draw(page, "Compact");
  expect(await parts()).toEqual([1, 0, 0, 0, 0]);
  await draw(page, "Rich");
  expect(await parts()).toEqual([0, 1, 1, 1, 1]);
  const said = await row.locator(".reason").innerText();
  expect(said).not.toBe("");
  expect(await row.getAttribute("aria-label")).toContain(said);
  await draw(page, "Two Lines");
  expect(await parts()).toEqual([0, 1, 1, 0, 0]);
  expect(await row.getAttribute("aria-label")).not.toContain(said);
  expect((await box(row)).height).toBe(height);
});

test("a Rich row's tile and reason can be read in every palette, selected and not", async ({ page }, info) => {
  await import_(page, manyRecords(info, 2));
  await draw(page, "Rich");
  const [first, second] = [rows(page).first(), rows(page).nth(1)];
  await first.click();
  await expect(first).toHaveAttribute("aria-selected", "true");
  await expect(second).toHaveAttribute("aria-selected", "false");
  const parts = [".said", ".tile s", ".reason"];
  const each = [first, second].flatMap((row) => parts.map((part) => row.locator(part)));
  await readable(page, each.map((part) => [part, () => undefined]));
  // Dark on a light page too.
  await page.emulateMedia({ colorScheme: "light" });
  await expect(first.locator(".tile")).toHaveCSS("background-color", "rgb(32, 32, 32)");
});
