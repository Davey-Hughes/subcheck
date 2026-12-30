// The boxes over the page: what closes them and what does not, and the lists that open in Settings.
import { expect, type Locator, type Page } from "@playwright/test";
import {
  contrast,
  dropdown,
  FakeServer,
  folder,
  listOf,
  open,
  pick,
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
const box = (page: Page, name: string) => page.getByRole("dialog", { name, exact: true });
const status = (page: Page) => page.locator("footer").getByRole("status");
const key = (page: Page) => page.getByLabel("API key");

/** A place on the page beside every box, which are all in the middle. */
const clickBeside = (page: Page) => page.mouse.click(4, 300);

/** Long enough for a box to have closed, where it should not. */
const settle = (page: Page) => page.waitForTimeout(300);

type Place = readonly [number, number];

async function settings(page: Page) {
  await button(page, "Settings").click();
  await expect(box(page, "Settings")).toBeVisible();
}

test("a click beside a box closes it, but not one that asks", async ({ page }, info) => {
  for (const name of ["Records", "Settings", "Keyboard Shortcuts"]) {
    await button(page, name).click();
    await expect(box(page, name)).toBeVisible();
    await clickBeside(page);
    await expect(page.getByRole("dialog")).toHaveCount(0);
  }

  await useServer(page, llm.url);
  const first = folder(info.outputPath("A"), "Season 1", { "E01.mkv": "typos.mkv" });
  const second = folder(info.outputPath("B"), "Season 1", { "E01.mkv": "srt.mkv" });
  await scanned(page, first, 1, 2);
  await page.keyboard.press("a");
  await expect(rows(page).first()).toContainText("✓ Accepted");
  await button(page, "Download Fixes").click();
  await expect(box(page, "Your fixed subtitles are saved")).toBeVisible();
  await clickBeside(page);
  await expect(page.getByRole("dialog")).toHaveCount(0);

  await button(page, "Records").click();
  const saving = page.waitForEvent("download");
  await button(page, "Export").click();
  const records = info.outputPath("records.db");
  await (await saving).saveAs(records);

  await open(page, second, 1);
  await button(page, "Scan").click();
  const asks = box(page, "Replace your decisions?");
  await expect(asks).toBeVisible();
  await clickBeside(page);
  await settle(page);
  await expect(asks).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(asks).toHaveCount(0);

  await button(page, "Records").click();
  await button(page, "Erase Everything").click();
  await button(page, "Erase It All").click();
  await expect(status(page)).toContainText("are erased");
  await useServer(page, llm.url);
  await button(page, "Scan").click();
  await expect(page.locator(".none")).toHaveText("No findings in this run");
  await expect(button(page, "Scan")).toBeVisible();
  await button(page, "Records").click();
  await page.locator("#import").setInputFiles(records);
  await expect(box(page, "Left out of the import")).toBeVisible();
  await clickBeside(page);
  await expect(page.getByRole("dialog")).toHaveCount(0);
});

test("a click beside Settings leaves what was changed there", async ({ page }) => {
  await settings(page);
  await key(page).fill("sk-made-up");
  await clickBeside(page);
  await settle(page);
  await expect(key(page)).toHaveValue("sk-made-up");
  // Taken back, there is nothing to lose.
  await key(page).fill("");
  await clickBeside(page);
  await expect(page.getByRole("dialog")).toHaveCount(0);

  for (const leave of [() => page.keyboard.press("Escape"), () => button(page, "Close").click()]) {
    await settings(page);
    await key(page).fill("sk-made-up");
    await leave();
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await settings(page);
    await expect(key(page)).toHaveValue("");
    await clickBeside(page);
    await expect(page.getByRole("dialog")).toHaveCount(0);
  }

  // By what is saved, once it is.
  await settings(page);
  await key(page).fill("sk-made-up");
  await button(page, "Save").click();
  await settings(page);
  await expect(key(page)).toHaveValue("sk-made-up");
  await clickBeside(page);
  await expect(page.getByRole("dialog")).toHaveCount(0);
});

test("only a click that is wholly beside a box closes it", async ({ page }) => {
  await settings(page);
  const at = (await box(page, "Settings").boundingBox())!;
  const field = (await key(page).boundingBox())!;
  const inside: Place = [field.x + 20, field.y + field.height / 2];
  // As when text is selected with a wide sweep, and the other way round.
  for (const [from, to] of [
    [inside, [4, 300]],
    [[4, 300], inside],
  ] as [Place, Place][]) {
    await page.mouse.move(...from);
    await page.mouse.down();
    await page.mouse.move(...to, { steps: 4 });
    await page.mouse.up();
    await settle(page);
    await expect(box(page, "Settings")).toBeVisible();
  }
  // The room at its edges is the box's own.
  for (const [x, y] of [
    [at.x + 4, at.y + 4],
    [at.x + at.width / 2, at.y + 4],
    [at.x + 4, at.y + at.height / 2],
  ]) {
    await page.mouse.click(x, y);
    await settle(page);
    await expect(box(page, "Settings")).toBeVisible();
  }
  await page.mouse.click(4, 300, { button: "right" });
  await settle(page);
  await expect(box(page, "Settings")).toBeVisible();
  await page.mouse.click(at.x - 4, at.y + at.height / 2);
  await expect(page.getByRole("dialog")).toHaveCount(0);
});

test("the button that erases has room around it", async ({ page }) => {
  await button(page, "Records").click();
  for (const name of ["Erase Everything", "Erase It All"]) {
    const erase = button(page, name);
    const [above, below] = await erase.evaluate((it) => {
      const [at, before] = [it.getBoundingClientRect(), it.previousElementSibling!.getBoundingClientRect()];
      const box = it.closest("dialog")!;
      const inside = box.getBoundingClientRect().bottom - parseFloat(getComputedStyle(box).paddingBottom);
      return [at.top - before.bottom, inside - at.bottom];
    });
    expect(above, name).toBeGreaterThanOrEqual(17);
    expect(below, name).toBeGreaterThanOrEqual(17);
    if (name === "Erase Everything") await erase.click();
  }
});

const palettes = {
  default: "Default",
  deuteran: "Deuteranomaly/deuteranopia",
  protan: "Protanomaly/protanopia",
  tritan: "Tritanomaly/tritanopia",
  monochrome: "Little or no color vision",
};
const sample = (page: Page) => page.getByRole("group", { name: "Sample" });
const option = (page: Page, label: string, name: string) =>
  listOf(page, label).getByRole("option", { name, exact: true });

/** The entries of an open list that are drawn as the marked one. */
const marked = (list: Locator) =>
  list.getByRole("option").evaluateAll((entries) => {
    const ground = (of: Element) => getComputedStyle(of).backgroundColor;
    const plain = ground(entries[0].parentElement!);
    return entries
      .filter((entry) => ![plain, "rgba(0, 0, 0, 0)"].includes(ground(entry)))
      .map((entry) => entry.textContent);
  });

test("the sample shows the palette that the mouse or a key is on", async ({ page }) => {
  const root = page.locator("html");
  await settings(page);
  await pick(page, "Palette", palettes.tritan);
  await expect(sample(page)).toHaveAttribute("data-palette", "tritan");

  await dropdown(page, "Palette").click();
  await expect(option(page, "Palette", palettes.tritan)).toBeFocused();
  for (const [key, name] of Object.entries(palettes)) {
    await option(page, "Palette", name).hover();
    await expect(sample(page)).toHaveAttribute("data-palette", key);
    expect(await marked(listOf(page, "Palette"))).toEqual([name]);
  }
  // The keys go on from the mouse.
  for (const to of ["tritan", "protan", "deuteran"]) {
    await page.keyboard.press("ArrowUp");
    await expect(sample(page)).toHaveAttribute("data-palette", to);
  }
  await expect(root).toHaveAttribute("data-palette", "default");
  // Left, the list has changed nothing.
  await page.keyboard.press("Escape");
  await expect(listOf(page, "Palette")).toHaveCount(0);
  await expect(sample(page)).toHaveAttribute("data-palette", "tritan");
  await expect(dropdown(page, "Palette")).toHaveAccessibleName(`Palette ${palettes.tritan}`);

  await dropdown(page, "Palette").click();
  await option(page, "Palette", palettes.monochrome).click();
  await expect(sample(page)).toHaveAttribute("data-palette", "monochrome");
  await expect(root).toHaveAttribute("data-palette", "default");
  await button(page, "Save").click();
  await expect(root).toHaveAttribute("data-palette", "monochrome");
});

const edges = async (part: Locator) => {
  const { y, height } = (await part.boundingBox())!;
  return { top: y, bottom: y + height };
};

// All of a part, but for the fraction of a pixel that Chromium rounds a scroll by.
const whole = { ratio: 0.99 };

test("the list of palettes leaves the sample in sight", async ({ page }) => {
  for (const [width, height] of [
    [1280, 600],
    [360, 600],
    [1280, 1100],
  ]) {
    await page.setViewportSize({ width, height });
    await settings(page);
    // However the box is scrolled when it opens.
    for (const block of ["start", "end"] as const) {
      await dropdown(page, "Palette").evaluate((it, block) => it.scrollIntoView({ block }), block);
      // By a key, since a click may scroll by itself.
      await dropdown(page, "Palette").focus();
      await page.keyboard.press("Enter");
      await expect(option(page, "Palette", palettes.default)).toBeFocused();
      const [shown, list] = [sample(page), listOf(page, "Palette")];
      await expect(shown).toBeInViewport(whole);
      await expect(list).toBeInViewport(whole);
      const [above, below] = [await edges(list), await edges(shown)];
      expect(above.bottom).toBeLessThanOrEqual(below.top);
      if (height === 600) {
        // Scrolled by the least that shows both: what was cut off is at the box's edge, but for its line.
        const around = await edges(box(page, "Settings"));
        const off = block === "start" ? above.top - around.top : around.bottom - below.bottom;
        expect(Math.abs(off - 1), `${width} ${block}`).toBeLessThanOrEqual(1);
      }
      for (const entry of await list.getByRole("option").all()) {
        await expect(entry).toBeInViewport({ ratio: 1 });
      }
      await page.keyboard.press("Escape");
      await expect(list).toHaveCount(0);
    }
    await page.keyboard.press("Escape");
    await expect(page.getByRole("dialog")).toHaveCount(0);
  }
});

test("the list of palettes does not scroll the box in a window 700 high", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 700 });
  await settings(page);
  await dropdown(page, "LLM").click();
  const names = await listOf(page, "LLM").getByRole("option").allTextContents();
  await page.keyboard.press("Escape");
  for (const name of names) {
    await pick(page, "LLM", name);
    await scrollTo(page, 0);
    // By a key, since a click may scroll by itself.
    await dropdown(page, "Palette").focus();
    await page.keyboard.press("Enter");
    await expect(option(page, "Palette", palettes.default)).toBeFocused();
    expect((await lies(page)).scrollTop, name).toBe(0);
    await page.keyboard.press("Escape");
    await expect(listOf(page, "Palette")).toHaveCount(0);
  }
});

test("over Colors is said of Claude only where a key comes from", async ({ page }) => {
  await settings(page);
  // More there pushes the sample out of a low window, and the list of palettes then scrolls the box.
  const [from, rest] = [page.getByText("A key from platform.claude.com."), page.getByText("zero data retention")];
  await expect(from).toHaveText("A key from platform.claude.com.");
  expect((await edges(from)).bottom).toBeLessThanOrEqual((await edges(model(page))).top);
  expect((await edges(rest)).top).toBeGreaterThanOrEqual((await edges(sample(page))).bottom);
  await pick(page, "LLM", "OpenAI");
  await expect(rest).toHaveCount(0);
});

/** Where Settings is and how large, how far it is and can be scrolled, and what a scroll bar leaves it. */
const lies = (page: Page) =>
  box(page, "Settings").evaluate(async (it) => {
    // What a list does as it opens comes with the next frame.
    for (let n = 0; n < 2; n += 1) await new Promise((drawn) => requestAnimationFrame(drawn));
    const { x, y, width, height } = it.getBoundingClientRect();
    const { scrollTop, scrollHeight, clientWidth } = it;
    return { x, y, width, height, scrollTop, scrollHeight, clientWidth };
  });

const scrollTo = (page: Page, top: number) =>
  box(page, "Settings").evaluate((it, top) => {
    it.scrollTop = top;
  }, top);

for (const height of [750, 1000, 1300]) {
  test(`Settings stays put with its lists in a window ${height} high`, async ({ page }) => {
    await page.setViewportSize({ width: 1280, height });
    const staysPut = async (top: number, llm: string) => {
      // Another LLM has other fields, and the box their height: the one that is chosen is chosen again.
      for (const [label, name, to] of [
        ["LLM", "LLM", llm],
        ["Model", "Models", /./],
        ["Palette", "Palette", palettes.tritan],
      ] as const) {
        const [opener, list] = [label === "Model" ? model(page) : dropdown(page, label), listOf(page, name)];
        for (const leave of [
          () => page.keyboard.press("Escape"),
          () => list.getByRole("option", { name: to }).first().click(),
        ]) {
          await scrollTo(page, top);
          // How far down the sample is depends on the fonts, once more is said over it.
          if (top > 0 && label === "Palette") {
            await sample(page).evaluate((it) => it.scrollIntoView({ block: "nearest" }));
          }
          const before = await lies(page);
          const same = async (when: string) => expect(await lies(page), `${label} ${when}`).toEqual(before);
          await opener.click();
          await expect(list).toBeVisible();
          await same("open");
          await expect(list).toBeInViewport({ ratio: 1 });
          if (label === "Palette") {
            await expect(sample(page)).toBeInViewport(whole);
            expect((await edges(list)).bottom).toBeLessThanOrEqual((await edges(sample(page))).top);
          }
          for (const key of ["ArrowUp", "ArrowDown", "ArrowDown"]) {
            await page.keyboard.press(key);
            await same(key);
          }
          await list.getByRole("option").nth(2).hover();
          await same("under the mouse");
          await leave();
          await expect(list).toHaveCount(0);
          await same("closed");
        }
      }
    };
    await settings(page);
    // As the box opens, with none of it scrolled.
    await staysPut(0, "Claude");
    await page.keyboard.press("Escape");
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await manyModels(page);
    await staysPut(40, "Another server");
  });
}

test("a list that closes does not scroll the box back to its button", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 700 });
  await settings(page);
  const [at, around] = [await edges(dropdown(page, "LLM")), await edges(box(page, "Settings"))];
  // Half of the button is over the edge, and the list has its room.
  await scrollTo(page, Math.round((at.top + at.bottom) / 2 - around.top));
  const before = await lies(page);
  const { x, width } = (await dropdown(page, "LLM").boundingBox())!;
  for (const leave of ["Escape", "Enter"]) {
    await page.mouse.click(x + width / 2, around.top + 8);
    await expect(option(page, "LLM", "Claude")).toBeFocused();
    expect(await lies(page)).toEqual(before);
    await page.keyboard.press(leave);
    await expect(listOf(page, "LLM")).toHaveCount(0);
    expect(await lies(page), leave).toEqual(before);
    await expect(dropdown(page, "LLM")).toBeFocused();
  }
});

test("a list that closes scrolls the box to a button that is out of sight", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 700 });
  await settings(page);
  const around = await edges(box(page, "Settings"));
  for (const leave of ["Escape", "Enter"]) {
    await scrollTo(page, 0);
    const at = await edges(dropdown(page, "LLM"));
    await dropdown(page, "LLM").click();
    await expect(option(page, "LLM", "Claude")).toBeFocused();
    await scrollTo(page, Math.ceil(at.bottom - around.top) + 5);
    // Against the box: Firefox counts what is over the box's edge but not the window's as in the viewport.
    expect((await edges(dropdown(page, "LLM"))).bottom).toBeLessThanOrEqual(around.top);
    await page.keyboard.press(leave);
    await expect(listOf(page, "LLM")).toHaveCount(0);
    await expect(dropdown(page, "LLM")).toBeFocused();
    expect((await edges(dropdown(page, "LLM"))).top, leave).toBeGreaterThanOrEqual(around.top);
  }
});

test("Tab goes on from a list without scrolling back to its button", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 700 });
  await settings(page);
  const [at, around] = [await edges(dropdown(page, "LLM")), await edges(box(page, "Settings"))];
  await dropdown(page, "LLM").click();
  await expect(option(page, "LLM", "Claude")).toBeFocused();
  // The button is over the edge, and the next field is in sight.
  await scrollTo(page, Math.ceil(at.bottom - around.top) + 5);
  const before = await lies(page);
  await page.keyboard.press("Tab");
  await expect(listOf(page, "LLM")).toHaveCount(0);
  await expect(box(page, "Settings").getByLabel("API key")).toBeFocused();
  expect(await lies(page)).toEqual(before);
});

test("a list can be used in a very low window", async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 300 });
  await settings(page);
  await dropdown(page, "Palette").click();
  await expect(option(page, "Palette", palettes.default)).toBeFocused();
  for (const key of ["ArrowUp", "Home", "End"]) {
    await page.keyboard.press(key);
    const to = key === "Home" ? palettes.default : palettes.monochrome;
    await expect(option(page, "Palette", to)).toBeFocused();
    await expect(option(page, "Palette", to)).toBeInViewport({ ratio: 1 });
  }
  await expect(sample(page)).toHaveAttribute("data-palette", "monochrome");
});

test("Esc and a press beside an open list close the list alone", async ({ page }) => {
  await settings(page);
  const gone = async (label: string) => {
    await expect(listOf(page, label)).toHaveCount(0);
    await settle(page);
    await expect(box(page, "Settings")).toBeVisible();
    await expect(dropdown(page, label)).toHaveAttribute("aria-expanded", "false");
  };
  for (const label of ["LLM", "Palette"]) {
    await dropdown(page, label).click();
    await expect(listOf(page, label)).toBeVisible();
    await expect(dropdown(page, label)).toHaveAttribute("aria-expanded", "true");
    await page.keyboard.press("Escape");
    await gone(label);
    await expect(dropdown(page, label)).toBeFocused();

    // Beside the box, on the room at its edge, and on another part of it.
    const at = (await box(page, "Settings").boundingBox())!;
    for (const [x, y] of [
      [4, 300],
      [at.x + 4, at.y + at.height / 2],
    ]) {
      await dropdown(page, label).click();
      await expect(listOf(page, label)).toBeVisible();
      await page.mouse.click(x, y);
      await gone(label);
    }
    await dropdown(page, label).click();
    await box(page, "Settings").getByRole("heading").click();
    await gone(label);
    // Its button closes it too.
    await dropdown(page, label).click();
    await dropdown(page, label).click();
    await gone(label);
  }
  await dropdown(page, "LLM").click();
  await page.keyboard.press("Escape");
  await gone("LLM");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toHaveCount(0);

  await settings(page);
  await dropdown(page, "LLM").click();
  await clickBeside(page);
  await gone("LLM");
  await clickBeside(page);
  await expect(page.getByRole("dialog")).toHaveCount(0);
});

test("a dropdown is used by the keys", async ({ page }) => {
  const llm = dropdown(page, "LLM");
  const at = (name: string) => option(page, "LLM", name);
  await settings(page);
  for (const key of ["Enter", "Space", "ArrowDown", "ArrowUp"]) {
    await llm.focus();
    await page.keyboard.press(key);
    // On the chosen one, whichever key it was.
    await expect(at("Claude")).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(llm).toBeFocused();
  }
  await page.keyboard.press("ArrowDown");
  await expect(at("Claude")).toBeFocused();
  for (const [key, to] of [
    ["ArrowDown", "OpenAI"],
    ["ArrowUp", "Claude"],
    ["End", "Another server"],
    ["Home", "Claude"],
    // Each letter goes on to the next that starts with it.
    ["o", "OpenAI"],
    ["o", "OpenRouter"],
    ["O", "Ollama on this computer"],
    ["o", "OpenAI"],
    ["a", "Another server"],
    ["z", "Another server"],
    ["/", "Another server"],
  ]) {
    await page.keyboard.press(key);
    await expect(at(to), key).toBeFocused();
    expect(await marked(listOf(page, "LLM"))).toEqual([to]);
  }
  await expect(llm).toHaveAccessibleName("LLM Claude");
  // Tab goes on from the button, with nothing chosen.
  await page.keyboard.press("Tab");
  await expect(listOf(page, "LLM")).toHaveCount(0);
  await expect(key(page)).toBeFocused();
  await expect(llm).toHaveAccessibleName("LLM Claude");

  for (const [press, letter, to] of [
    ["Enter", "a", "Another server"],
    ["Space", "c", "Claude"],
  ]) {
    await llm.focus();
    await page.keyboard.press("ArrowDown");
    await expect(listOf(page, "LLM")).toBeVisible();
    await page.keyboard.press(letter);
    await expect(at(to)).toBeFocused();
    await page.keyboard.press(press);
    await expect(listOf(page, "LLM")).toHaveCount(0);
    await expect(llm).toHaveAccessibleName(`LLM ${to}`);
    await expect(llm).toBeFocused();
    await expect(page.getByLabel("Address")).toHaveCount(to === "Claude" ? 0 : 1);
  }
  await expect(box(page, "Settings")).toBeVisible();
});

test("a key pressed as a list opens goes on from the chosen entry", async ({ page }) => {
  await settings(page);
  await pick(page, "LLM", "OpenRouter");
  // Sooner than the list is drawn, and has the focus.
  await dropdown(page, "LLM").evaluate(async (it: HTMLElement) => {
    it.click();
    await new Promise((done) => setTimeout(done));
    it.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
  });
  await settle(page);
  await expect(option(page, "LLM", "Ollama on this computer")).toBeFocused();
});

test("a dropdown says what it is and what is chosen", async ({ page }) => {
  await settings(page);
  const palette = dropdown(page, "Palette");
  await expect(palette).toHaveAccessibleName("Palette Default");
  await expect(palette).toHaveAttribute("aria-haspopup", "listbox");
  await expect(palette).toHaveAttribute("aria-expanded", "false");
  await pick(page, "Palette", palettes.protan);
  await palette.click();
  const list = listOf(page, "Palette");
  await expect(list).toHaveAttribute("id", (await palette.getAttribute("aria-controls"))!);
  await expect(list.getByRole("option")).toHaveText(Object.values(palettes));
  await expect(list.getByRole("option", { selected: true })).toHaveText([palettes.protan]);
  // Marked is not chosen.
  await option(page, "Palette", palettes.tritan).hover();
  await expect(list.getByRole("option", { selected: true })).toHaveText([palettes.protan]);
});

test("a mouse at rest marks nothing in a list that opens under it", async ({ page }) => {
  await settings(page);
  await dropdown(page, "LLM").click();
  const under = (await option(page, "LLM", "OpenRouter").boundingBox())!;
  await page.keyboard.press("Escape");
  await page.mouse.move(under.x + 20, under.y + under.height / 2);
  await dropdown(page, "LLM").focus();
  await page.keyboard.press("Enter");
  await settle(page);
  await expect(option(page, "LLM", "Claude")).toBeFocused();
  expect(await marked(listOf(page, "LLM"))).toEqual(["Claude"]);
  // Nor has the one under it an edge, as another button has.
  const edge = (name: string) =>
    option(page, "LLM", name).evaluate((it) => getComputedStyle(it).borderTopColor);
  expect(await edge("OpenRouter")).toBe(await edge("OpenAI"));
  await page.mouse.move(under.x + 24, under.y + under.height / 2);
  await expect(option(page, "LLM", "OpenRouter")).toBeFocused();
  expect(await marked(listOf(page, "LLM"))).toEqual(["OpenRouter"]);
});

test("a press between a list's entries keeps the keys in it", async ({ page }) => {
  await settings(page);
  await dropdown(page, "LLM").click();
  const { x, y, width } = (await listOf(page, "LLM").boundingBox())!;
  await page.mouse.click(x + width / 2, y + 3);
  await page.keyboard.press("ArrowDown");
  await expect(option(page, "LLM", "OpenAI")).toBeFocused();
});

test("a list's words can be read, marked and not", async ({ page }) => {
  await settings(page);
  for (const colorScheme of ["light", "dark"] as const) {
    await page.emulateMedia({ colorScheme });
    await dropdown(page, "LLM").click();
    await option(page, "LLM", "OpenAI").hover();
    for (const name of ["OpenAI", "Claude"]) {
      expect(await contrast(option(page, "LLM", name)), name).toBeGreaterThanOrEqual(4.5);
    }
    await page.keyboard.press("Escape");
    await page.mouse.move(0, 0);
  }
});

const model = (page: Page) => page.getByRole("combobox", { name: "Model", exact: true });
const offered = (page: Page) => listOf(page, "Models").getByRole("option");

/** Opens Settings on a server with 300 models, which it has listed. */
async function manyModels(page: Page) {
  llm.models = Array.from({ length: 300 }, (_, i) => `lab-${i % 5}/Model-${i}`);
  await settings(page);
  await pick(page, "LLM", "Another server");
  await page.getByLabel("Address").fill(llm.url);
  await button(page, "List Its Models").click();
  await expect(box(page, "Settings").getByRole("status")).toHaveText(
    "300 models, offered above as you type.",
  );
}

/** Whether the marked model is `name` alone, and what is read out of the field says so. */
async function isMarked(page: Page, name: string) {
  const entry = listOf(page, "Models").getByRole("option", { name, exact: true });
  await expect(entry).toHaveAttribute("aria-selected", "true");
  await expect(model(page)).toHaveAttribute("aria-activedescendant", (await entry.getAttribute("id"))!);
  expect(await marked(listOf(page, "Models"))).toEqual([name]);
  await expect(model(page)).toBeFocused();
}

async function noneMarked(page: Page) {
  await expect(model(page)).not.toHaveAttribute("aria-activedescendant");
  expect(await marked(listOf(page, "Models"))).toEqual([]);
}

test("the models that hold what is typed are offered", async ({ page }) => {
  await manyModels(page);
  await expect(model(page)).toHaveAttribute("aria-autocomplete", "list");
  await expect(model(page)).toHaveAttribute("aria-expanded", "false");
  await model(page).click();
  await expect(offered(page)).toHaveCount(300);
  await expect(model(page)).toHaveAttribute("aria-expanded", "true");
  const list = listOf(page, "Models");
  await expect(list).toHaveAttribute("id", (await model(page).getAttribute("aria-controls"))!);
  await noneMarked(page);

  await page.keyboard.type("MODEL-29");
  await expect(offered(page)).toHaveCount(11);
  await expect(offered(page).first()).toHaveText("lab-4/Model-29");
  await noneMarked(page);
  await page.keyboard.press("ArrowDown");
  await isMarked(page, "lab-4/Model-29");
  // What is typed next is not of the one marked before.
  await page.keyboard.type("5");
  await expect(offered(page)).toHaveText(["lab-0/Model-295"]);
  await noneMarked(page);
  await page.keyboard.press("ArrowDown");
  await isMarked(page, "lab-0/Model-295");
  await expect(model(page)).toHaveValue("MODEL-295");
  // Enter takes it, and sends nothing.
  await page.keyboard.press("Enter");
  await expect(model(page)).toHaveValue("lab-0/Model-295");
  await expect(list).toHaveCount(0);
  await settle(page);
  await expect(box(page, "Settings")).toBeVisible();
  await expect(model(page)).toBeFocused();

  // All of them again, whatever is in the field.
  await page.keyboard.press("ArrowDown");
  await expect(offered(page)).toHaveCount(300);
  await noneMarked(page);
  await page.keyboard.press("Escape");
  await model(page).click();
  await expect(offered(page)).toHaveCount(300);

  await model(page).fill("no such model");
  await expect(list).toHaveCount(0);
  await expect(model(page)).toHaveAttribute("aria-expanded", "false");
  // With no list, Esc is for the box.
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toHaveCount(0);
});

test("a long list of models is gone through by the keys", async ({ page }) => {
  await manyModels(page);
  await model(page).focus();
  await page.keyboard.press("ArrowDown");
  await noneMarked(page);
  const entry = (name: string) => offered(page).filter({ hasText: new RegExp(`${name}$`) });
  for (const [key, name] of [
    ["ArrowUp", "lab-4/Model-299"],
    ["ArrowUp", "lab-3/Model-298"],
    ["ArrowDown", "lab-4/Model-299"],
    ["ArrowDown", "lab-0/Model-0"],
  ]) {
    await page.keyboard.press(key);
    await isMarked(page, name);
    await expect(entry(name)).toBeInViewport({ ratio: 1 });
  }
  for (let n = 0; n < 20; n += 1) await page.keyboard.press("ArrowDown");
  await isMarked(page, "lab-0/Model-20");
  await expect(entry("lab-0/Model-20")).toBeInViewport({ ratio: 1 });
  await expect(model(page)).toBeInViewport({ ratio: 1 });
});

test("a model that is not offered is typed and saved", async ({ page }) => {
  await manyModels(page);
  // Part of the names of others, whose list is open as Enter sends the form.
  await model(page).fill("Model-29");
  await expect(offered(page)).toHaveCount(11);
  await page.keyboard.press("Enter");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await settings(page);
  await expect(model(page)).toHaveValue("Model-29");
  await model(page).fill("my own");
  await button(page, "Save").click();
  await settings(page);
  await expect(model(page)).toHaveValue("my own");
});

test("the list of models closes alone, and the text typed stays", async ({ page }) => {
  await manyModels(page);
  for (const leave of [
    () => page.keyboard.press("Escape"),
    () => page.keyboard.press("Tab"),
    () => clickBeside(page),
    () => box(page, "Settings").getByRole("heading").click(),
    () => page.getByLabel("Address").click(),
  ]) {
    await model(page).fill("");
    await model(page).pressSequentially("lab-3");
    await expect(offered(page)).toHaveCount(60);
    await page.keyboard.press("ArrowDown");
    await isMarked(page, "lab-3/Model-3");
    await leave();
    await expect(listOf(page, "Models")).toHaveCount(0);
    await settle(page);
    await expect(box(page, "Settings")).toBeVisible();
    await expect(model(page)).toHaveValue("lab-3");
    await expect(model(page)).not.toHaveAttribute("aria-activedescendant");
  }
  await model(page).focus();
  await page.keyboard.press("ArrowDown");
  await expect(offered(page)).toHaveCount(300);
  await page.keyboard.press("Tab");
  await expect(button(page, "List Its Models")).toBeFocused();
});

test("a model is marked and taken by the mouse", async ({ page }) => {
  await manyModels(page);
  await model(page).click();
  const third = (await offered(page).nth(2).boundingBox())!;
  await page.keyboard.press("Escape");
  // A mouse at rest marks nothing, as the list opens under it or is scrolled there by a key.
  await page.mouse.move(third.x + 20, third.y + third.height / 2);
  await model(page).focus();
  await page.keyboard.press("ArrowDown");
  await expect(offered(page)).toHaveCount(300);
  await settle(page);
  await noneMarked(page);
  await page.keyboard.press("ArrowUp");
  await settle(page);
  await isMarked(page, "lab-4/Model-299");
  await page.keyboard.press("ArrowDown");
  await isMarked(page, "lab-0/Model-0");

  await offered(page).nth(3).hover();
  await isMarked(page, "lab-3/Model-3");
  await page.keyboard.press("ArrowDown");
  await isMarked(page, "lab-4/Model-4");
  await offered(page).nth(1).click();
  await expect(model(page)).toHaveValue("lab-1/Model-1");
  await expect(listOf(page, "Models")).toHaveCount(0);
  await expect(model(page)).toBeFocused();
});

test("the models of another service are not offered", async ({ page }) => {
  await manyModels(page);
  await pick(page, "LLM", "OpenAI");
  await model(page).click();
  await page.keyboard.press("ArrowDown");
  await expect(listOf(page, "Models")).toHaveCount(0);
  await pick(page, "LLM", "Claude");
  await model(page).click();
  await expect(offered(page)).toHaveCount(3);
  await expect(offered(page).first()).toHaveText("claude-opus-5-6");
});

test("a box that closes with a list open does not break the page", async ({ page }) => {
  const broken: string[] = [];
  page.on("pageerror", (error) => broken.push(error.message));
  await settings(page);
  await model(page).click();
  await expect(offered(page)).toHaveCount(3);
  await page.keyboard.press("Enter");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  // At once too, before the list has been scrolled to.
  for (const opens of ["input[name=model]", "#palette-button"]) {
    await settings(page);
    await page.locator(opens).focus();
    await page.evaluate((opens) => {
      document.querySelector<HTMLElement>(opens)!.click();
      document.querySelector<HTMLElement>("dialog .close")!.click();
    }, opens);
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await settle(page);
  }
  expect(broken).toEqual([]);
});

test("a list with nothing to show takes no press from the box", async ({ page }) => {
  await settings(page);
  await pick(page, "LLM", "OpenAI");
  await button(page, "Save").click();
  await settings(page);
  await model(page).click();
  await expect(model(page)).toBeFocused();
  await settle(page);
  await expect(listOf(page, "Models")).toHaveCount(0);
  await clickBeside(page);
  await expect(page.getByRole("dialog")).toHaveCount(0);
});

test("typing from one text that fits no model to another opens nothing", async ({ page }) => {
  await settings(page);
  await model(page).fill("mine");
  await button(page, "Save").click();
  await settings(page);
  await model(page).focus();
  await page.keyboard.press("End");
  await page.keyboard.type("x");
  await expect(model(page)).toHaveValue("minex");
  await page.keyboard.press("Backspace");
  await expect(model(page)).toHaveValue("mine");
  await settle(page);
  await expect(listOf(page, "Models")).toHaveCount(0);
  // As it was saved, the box closes by the first click.
  await clickBeside(page);
  await expect(page.getByRole("dialog")).toHaveCount(0);
});

test("the keys of an input method are not the list's", async ({ page }) => {
  await manyModels(page);
  await model(page).click();
  await expect(offered(page)).toHaveCount(300);
  // Made up, since no browser here lets a test drive an input method. Safari's Enter that ends a
  // composition has the number alone.
  const press = (key: string, how: { isComposing?: boolean; keyCode?: number }) =>
    model(page).evaluate(
      (field, [key, how]) => {
        const init = { key, bubbles: true, cancelable: true, ...how };
        return field.dispatchEvent(new KeyboardEvent("keydown", init));
      },
      [key, how] as const,
    );
  for (const how of [{ isComposing: true }, { keyCode: 229 }]) {
    expect(await press("ArrowDown", how)).toBe(true);
    await settle(page);
    await noneMarked(page);
    await page.keyboard.press("ArrowDown");
    await isMarked(page, "lab-0/Model-0");
    expect(await press("Enter", how)).toBe(true);
    await settle(page);
    await expect(model(page)).toHaveValue("");
    await isMarked(page, "lab-0/Model-0");
    await page.keyboard.press("Escape");
    await model(page).click();
    await expect(offered(page)).toHaveCount(300);
  }
});

for (const from of ["Model", "the button of LLM", "the list of LLM"]) {
  test(`a list opened with no focus of its own is not closed by ${from}`, async ({ page }) => {
    await settings(page);
    if (from === "Model") await model(page).focus();
    else await dropdown(page, "LLM").focus();
    if (from === "the list of LLM") {
      await page.keyboard.press("Enter");
      await expect(option(page, "LLM", "Claude")).toBeFocused();
    }
    // As a click by assistive technology, which leaves the focus where it was.
    await dropdown(page, "Palette").evaluate((it: HTMLElement) => it.click());
    await settle(page);
    await expect(listOf(page, "Palette")).toBeVisible();
    await expect(listOf(page, "LLM")).toHaveCount(0);
    await expect(option(page, "Palette", palettes.default)).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(listOf(page, "Palette")).toHaveCount(0);
    await expect(dropdown(page, "Palette")).toBeFocused();
    await expect(box(page, "Settings")).toBeVisible();
  });
}

for (const from of ["the button of LLM", "the list of LLM"]) {
  test(`Model's list opened with no focus of its own takes it from ${from}`, async ({ page }) => {
    await settings(page);
    const open = async () => {
      await dropdown(page, "LLM").focus();
      if (from === "the list of LLM") {
        await page.keyboard.press("Enter");
        await expect(option(page, "LLM", "Claude")).toBeFocused();
      }
      await model(page).evaluate((it: HTMLElement) => it.click());
      await settle(page);
      await expect(offered(page)).toHaveCount(3);
      await expect(listOf(page, "LLM")).toHaveCount(0);
      await expect(model(page)).toBeFocused();
      await noneMarked(page);
    };
    await open();
    await page.keyboard.press("ArrowDown");
    await isMarked(page, "claude-opus-5-6");
    await page.keyboard.press("Escape");
    await expect(listOf(page, "Models")).toHaveCount(0);
    await settle(page);
    await expect(box(page, "Settings")).toBeVisible();
    await expect(model(page)).toBeFocused();
    await open();
    await page.keyboard.press("Tab");
    await expect(listOf(page, "Models")).toHaveCount(0);
  });
}

test("Model keeps its caret as its list opens, and opens none for the focus alone", async ({ page }) => {
  await settings(page);
  await model(page).focus();
  await settle(page);
  await expect(listOf(page, "Models")).toHaveCount(0);
  const chosen = () =>
    model(page).evaluate((it: HTMLInputElement) => [it.selectionStart, it.selectionEnd]);
  for (const [start, end] of [
    [3, 3],
    [2, 6],
  ]) {
    await model(page).evaluate(
      (it: HTMLInputElement, [start, end]) => it.setSelectionRange(start, end),
      [start, end],
    );
    await model(page).evaluate((it: HTMLElement) => it.click());
    await settle(page);
    await expect(offered(page)).toHaveCount(3);
    expect(await chosen()).toEqual([start, end]);
    await page.keyboard.press("Escape");
    await page.keyboard.press("ArrowDown");
    await expect(offered(page)).toHaveCount(3);
    expect(await chosen()).toEqual([start, end]);
    await page.keyboard.press("Escape");
  }
  // Typed in the middle, the text goes on there.
  await model(page).evaluate((it: HTMLInputElement) => it.setSelectionRange(3, 3));
  await page.keyboard.type("xy");
  await expect(model(page)).toHaveValue("claxyude-opus-5-6");
});

test("an entry of Model that is given the focus keeps the list, and is pressed", async ({ page }) => {
  await settings(page);
  const second = offered(page).nth(1);
  for (const press of [
    // As assistive technology presses it.
    () => second.evaluate((it: HTMLElement) => it.click()),
    () => page.keyboard.press("Enter"),
    () => page.keyboard.press("Space"),
  ]) {
    await model(page).fill("");
    await expect(offered(page)).toHaveCount(3);
    await second.focus();
    await settle(page);
    await expect(second).toBeFocused();
    expect(await marked(listOf(page, "Models"))).toEqual(["claude-sonnet-5-6"]);
    await press();
    await expect(listOf(page, "Models")).toHaveCount(0);
    await expect(model(page)).toHaveValue("claude-sonnet-5-6");
    await expect(model(page)).toBeFocused();
    await settle(page);
    await expect(box(page, "Settings")).toBeVisible();
  }
});

test("the keys and the mouse go on from an entry of Model that has the focus", async ({ page }) => {
  await settings(page);
  const give = async () => {
    await model(page).click();
    await expect(offered(page)).toHaveCount(3);
    await offered(page).nth(1).focus();
    await settle(page);
    await expect(offered(page)).toHaveCount(3);
  };
  for (const [key, name] of [
    ["ArrowDown", "claude-haiku-5-5"],
    ["ArrowUp", "claude-opus-5-6"],
  ]) {
    await give();
    await page.keyboard.press(key);
    await isMarked(page, name);
    await page.keyboard.press("Escape");
    await expect(listOf(page, "Models")).toHaveCount(0);
  }
  await give();
  await offered(page).nth(2).hover();
  await isMarked(page, "claude-haiku-5-5");
  await page.keyboard.press("Escape");

  await give();
  await page.keyboard.press("Escape");
  await expect(listOf(page, "Models")).toHaveCount(0);
  await expect(model(page)).toBeFocused();
  await settle(page);
  await expect(box(page, "Settings")).toBeVisible();

  for (const [key, to] of [
    ["Tab", button(page, "List Its Models")],
    ["Shift+Tab", page.getByLabel("API key")],
  ] as const) {
    await give();
    await page.keyboard.press(key);
    await expect(listOf(page, "Models")).toHaveCount(0);
    await expect(to).toBeFocused();
  }
  await expect(model(page)).toHaveValue("claude-opus-5-6");
});

test("the list of models outlasts a turn to another window", async ({ page }) => {
  await settings(page);
  for (const [at, next] of [
    [model(page), "claude-opus-5-6"],
    [offered(page).nth(1), "claude-haiku-5-5"],
  ] as const) {
    await model(page).click();
    await expect(offered(page)).toHaveCount(3);
    await at.focus();
    // The focus goes nowhere, and comes back, as it does then.
    await at.evaluate((it: HTMLElement) => it.blur());
    await settle(page);
    await expect(offered(page)).toHaveCount(3);
    await at.focus();
    await page.keyboard.press("ArrowDown");
    await isMarked(page, next);
    await page.keyboard.press("Escape");
    await expect(listOf(page, "Models")).toHaveCount(0);
    await settle(page);
    await expect(box(page, "Settings")).toBeVisible();
  }
});

// A box that can be scrolled takes the focus from a press on its words, and one that cannot does not.
for (const height of [600, 1300]) {
  test(`Model's list keeps its keys through a press on its label in a window ${height} high`, async ({ page }) => {
    await page.setViewportSize({ width: 1280, height });
    await settings(page);
    const { scrollHeight, height: shown } = await lies(page);
    expect(scrollHeight > shown).toBe(height === 600);
    await page.evaluate(() => {
      const state = Object.assign(window, { menus: [] as boolean[] });
      // At the window, once all of the page has had its say.
      window.addEventListener("contextmenu", (event) => state.menus.push(event.defaultPrevented));
    });
    const menus = () => page.evaluate(() => (window as { menus?: boolean[] }).menus);
    const words = page.locator("#model label");
    for (const button of ["right", "left"] as const) {
      for (const hovers of [false, true]) {
        await model(page).click();
        await expect(offered(page)).toHaveCount(3);
        // Its words, over the field.
        await words.click({ button, position: { x: 8, y: 8 } });
        await settle(page);
        await expect(offered(page)).toHaveCount(3);
        if (hovers) {
          await offered(page).first().hover();
          await isMarked(page, "claude-opus-5-6");
        }
        await page.keyboard.press("ArrowDown");
        await isMarked(page, hovers ? "claude-sonnet-5-6" : "claude-opus-5-6");
        await page.keyboard.press("Escape");
        await expect(listOf(page, "Models")).toHaveCount(0);
        await settle(page);
        await expect(box(page, "Settings")).toBeVisible();
        await expect(model(page)).toBeFocused();
      }
    }
    // The browser's own menu opened all the same.
    expect(await menus()).toEqual([false, false]);
  });

  test(`a press on a dropdown's label closes its list alone in a window ${height} high`, async ({ page }) => {
    await page.setViewportSize({ width: 1280, height });
    await settings(page);
    // Palette's own lies under its list.
    for (const button of ["right", "left"] as const) {
      await dropdown(page, "LLM").click();
      await expect(option(page, "LLM", "Claude")).toBeFocused();
      await page.locator("#llm-label").click({ button });
      await expect(listOf(page, "LLM")).toHaveCount(0);
      await expect(box(page, "Settings")).toBeVisible();
      await page.keyboard.press("Escape");
      await expect(page.getByRole("dialog")).toHaveCount(0);
      await settings(page);
    }
  });
}

test("a mouse on a model leaves the box where it is scrolled", async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 300 });
  await manyModels(page);
  await model(page).click();
  await expect(offered(page)).toHaveCount(300);
  await settle(page);
  const scrolled = (by: number) =>
    box(page, "Settings").evaluate((it, by) => {
      it.scrollTop += by;
      return it.scrollTop;
    }, by);
  // Down to where the field is out of sight, over its list.
  const list = (await listOf(page, "Models").boundingBox())!;
  const at = await scrolled(list.y);
  await expect(model(page)).not.toBeInViewport();
  const move = async () => {
    await page.mouse.move(100, 60);
    await page.mouse.move(100, 64);
    await settle(page);
    await expect(model(page)).toHaveAttribute("aria-activedescendant", /./);
    expect(await marked(listOf(page, "Models"))).not.toEqual(["lab-0/Model-0"]);
    expect(await scrolled(0)).toBe(at);
  };
  await move();
  // The same from an entry that has the focus, which the field takes back.
  await page.mouse.move(0, 0);
  await offered(page).first().evaluate((it: HTMLElement) => it.focus({ preventScroll: true }));
  expect(await marked(listOf(page, "Models"))).toEqual(["lab-0/Model-0"]);
  await move();
  await expect(model(page)).toBeFocused();
});

test("Model is not given the focus again while it has it", async ({ page }) => {
  await settings(page);
  // On a phone that would bring back the keyboard that the person has put away.
  await page.evaluate(() => {
    const state = Object.assign(window, { given: 0 });
    const focus = HTMLElement.prototype.focus;
    HTMLElement.prototype.focus = function (how) {
      state.given += Number(this.matches("input[name=model]"));
      focus.call(this, how);
    };
  });
  const given = () => page.evaluate(() => (window as { given?: number }).given);
  const opened = async () => {
    await model(page).click();
    await expect(offered(page)).toHaveCount(3);
  };
  await opened();
  await offered(page).nth(1).hover();
  await isMarked(page, "claude-sonnet-5-6");
  await offered(page).nth(2).hover();
  await isMarked(page, "claude-haiku-5-5");
  expect(await given(), "moved over").toBe(0);
  await offered(page).nth(2).click();
  await expect(model(page)).toHaveValue("claude-haiku-5-5");
  expect(await given(), "clicked").toBe(0);
  await opened();
  for (const key of ["ArrowDown", "Enter", "ArrowDown", "Escape", "Backspace", "Tab"]) {
    await page.keyboard.press(key);
    expect(await given(), key).toBe(0);
  }

  // Nor is it where nothing has the focus.
  await opened();
  await model(page).evaluate((it: HTMLElement) => it.blur());
  await offered(page).nth(1).hover();
  await expect(offered(page).nth(1)).toHaveAttribute("aria-selected", "true");
  expect(await given(), "with no focus").toBe(0);
  // An entry that has it gives it back, once.
  await offered(page).nth(1).focus();
  await offered(page).nth(2).hover();
  await isMarked(page, "claude-haiku-5-5");
  expect(await given(), "from an entry").toBe(1);
});
