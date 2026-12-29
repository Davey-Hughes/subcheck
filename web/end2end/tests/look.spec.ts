// How the page looks and what it says: a finding's row and its details, the sidebar, the header and the
// foot, in wide windows and narrow, and that their words can be read in every palette.
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { expect, type Locator, type Page } from "@playwright/test";
import {
  choose,
  contrast,
  dropdown,
  episode,
  FakeServer,
  fixture,
  folder,
  listOf,
  open,
  pick,
  review,
  rows,
  scanned,
  side,
  test,
  useServer,
  visit,
} from "./helpers.js";
import {
  appliedRecords,
  lateRecords,
  partTimingRecords,
  retimeRecords,
  timingRecords,
  typoRecords,
  unlikeTimingRecords,
} from "./records.js";

let llm: FakeServer;
test.beforeEach(async ({ page }) => {
  llm = await FakeServer.start();
  await visit(page);
});
test.afterEach(() => llm.stop());

const button = (page: Page, name: string) => page.getByRole("button", { name, exact: true });
const details = (page: Page) => page.getByRole("region", { name: "Selected" });
const wording = (page: Page) => page.getByRole("textbox", { name: "Your wording" });
const palette = (page: Page) => dropdown(page, "Palette");
const sample = (page: Page) => page.getByRole("group", { name: "Sample" });

/** How wide the page is, with what is out of sight beside it. */
const width = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth);

/** The palettes' names in the style sheet, and what Settings calls them. */
const palettes = {
  default: "Default",
  deuteran: "Deuteranomaly/deuteranopia",
  protan: "Protanomaly/protanopia",
  tritan: "Tritanomaly/tritanopia",
  monochrome: "Little or no color vision",
};
const keys = Object.keys(palettes);

/** What a rejected finding is drawn in, by palette, on a light page. */
const rejected = { default: "rgb(198, 40, 40)", protan: "rgb(143, 99, 0)" };

test("a palette is tried in the sample, saved, and there after a reload", async ({ page }, info) => {
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  await page.keyboard.press("r");
  const row = rows(page).first();
  const sign = row.getByText("✕ Rejected");
  const tried = sample(page).getByText("✕ Rejected");
  await expect(sign).toHaveCSS("color", rejected.default);

  await button(page, "Settings").click();
  await expect(tried).toHaveCSS("color", rejected.default);
  await pick(page, "Palette", "Protanomaly/protanopia");
  await expect(tried).toHaveCSS("color", rejected.protan);
  await expect(sign).toHaveCSS("color", rejected.default);

  // Closed without a Save, it was only tried.
  await button(page, "Close").click();
  await expect(sign).toHaveCSS("color", rejected.default);
  await button(page, "Settings").click();
  await expect(palette(page)).toHaveAccessibleName("Palette Default");
  await expect(tried).toHaveCSS("color", rejected.default);

  await pick(page, "Palette", "Protanomaly/protanopia");
  await button(page, "Save").click();
  await expect(sign).toHaveCSS("color", rejected.protan);

  await page.reload();
  await expect(sign).toHaveCSS("color", rejected.protan);
  await button(page, "Settings").click();
  await expect(palette(page)).toHaveAccessibleName("Palette Protanomaly/protanopia");
  await expect(tried).toHaveCSS("color", rejected.protan);
});

test("an erase takes the palette with the other settings", async ({ page }) => {
  const root = page.locator("html");
  await button(page, "Settings").click();
  await pick(page, "Palette", "Tritanomaly/tritanopia");
  await button(page, "Save").click();
  await expect(root).toHaveAttribute("data-palette", "tritan");
  await button(page, "Records").click();
  await button(page, "Erase Everything").click();
  await button(page, "Erase It All").click();
  await expect(root).toHaveAttribute("data-palette", "default");
});

test("a palette the page does not know is the default one, and the key stays", async ({ page }) => {
  await page.evaluate(() => {
    const kept = { services: { claude: { key: "sk-made-up" } }, palette: "sepia" };
    localStorage.setItem("subcheck-settings", JSON.stringify(kept));
  });
  await page.reload();
  await expect(page.locator("html")).toHaveAttribute("data-palette", "default");
  await button(page, "Settings").click();
  await expect(palette(page)).toHaveAccessibleName("Palette Default");
  await expect(page.getByLabel("API key")).toHaveValue("sk-made-up");
});

test("every palette keeps its words readable", async ({ page }) => {
  // The Qt app's own colours fall short here, and the page keeps to them.
  const least: Record<string, number> = { "monochrome dark have": 4 };
  await button(page, "Settings").click();
  await palette(page).click();
  await expect(listOf(page, "Palette").getByRole("option")).toHaveText(Object.values(palettes));
  await page.keyboard.press("Escape");
  for (const colorScheme of ["light", "dark"] as const) {
    await page.emulateMedia({ colorScheme });
    for (const [key, name] of Object.entries(palettes)) {
      await pick(page, "Palette", name);
      await expect(sample(page)).toHaveAttribute("data-palette", key);
      // The states, and the words taken out and put in, each on its tint.
      const words = ["● To review", "✓ Accepted", "✕ Rejected", "◐ Mixed", "of", "have"];
      for (const word of words) {
        const which = `${key} ${colorScheme} ${word}`;
        const ratio = await contrast(sample(page).getByText(word, { exact: true }));
        expect(ratio, which).toBeGreaterThanOrEqual(least[which] ?? 4.5);
      }
    }
  }
});

async function import_(page: Page, records: string) {
  await button(page, "Records").click();
  await page.locator("#import").setInputFiles(records);
}

test("a typo row shows its place, its change and its state", async ({ page }, info) => {
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  const row = rows(page).first();
  await expect(row).toHaveText("TypoE01 · 0:01● To reviewWe should leave befor before it rains.");
  await expect(row.locator("s")).toHaveText("befor");
  await expect(row.locator("b")).toHaveText("before");
  await expect(row).toHaveAccessibleName(
    "Typo, E01 · 0:01, We should leave befor, now before it rains., To review",
  );
  await page.keyboard.press("a");
  await expect(row).toContainText("✓ Accepted");
});

test("a timing row names its track and how far off it is", async ({ page }, info) => {
  await import_(page, timingRecords(info));
  const row = rows(page).filter({ hasText: "Dialogue a frame late" });
  await expect(row).toHaveText(
    "TimingE01 · Dialogue a frame lateNot open● To review1 frame late shift 1 frame earlier",
  );
  await expect(row.locator("s")).toHaveText("1 frame late");
  await expect(row).toHaveAccessibleName(
    "Timing, E01 · Dialogue a frame late, 1 frame late, shift 1 frame earlier, Not open, To review",
  );
});

test("a row whose episodes are off by unlike frames says by how many each is", async ({ page }, info) => {
  await import_(page, unlikeTimingRecords(info));
  const row = rows(page).filter({ hasText: "Dialogue a frame late" });
  await expect(row.locator(".line")).toHaveText("1 frame late × 1 · 2 frames late × 1");
  await expect(row).toHaveAccessibleName(/, 1 frame late × 1 · 2 frames late × 1, /);
  await row.click();
  await expect(details(page)).toContainText("In 2 places: E01 (1 frame late), E02 (2 frames late)");
});

test("a fix that is in its file is marked so", async ({ page }, info) => {
  const { records, show } = appliedRecords(info);
  await open(page, show, 1);
  await import_(page, records);
  await expect(rows(page)).toHaveCount(2);
  await expect(rows(page).first().locator(".aside")).toHaveText("Applied");
  await expect(rows(page).nth(1).locator(".aside")).toHaveCount(0);
  await rows(page).first().click();
  await expect(details(page)).toContainText("Applied: the fix is in the file");
});

test("a fix that cannot be made is marked so", async ({ page }, info) => {
  const records = typoRecords(info, "A line of anothr file.", "A line of another file.");
  await open(page, info.outputPath("typo", "Show"), 1);
  await import_(page, records);
  await expect(rows(page)).toHaveCount(1);
  await page.keyboard.press("a");
  await expect(rows(page)).toContainText("✓ Accepted");
  await button(page, "Download Fixes").click();
  await expect(rows(page).locator(".aside")).toHaveText("Not found");
  await expect(details(page)).toContainText("Not found in the file");
  await expect(page.getByRole("banner")).toContainText("No tracks exported");
});

test("a retime row says so", async ({ page }, info) => {
  await import_(page, retimeRecords(info));
  await expect(rows(page)).toHaveText([
    "RetimeE01 · Track 0 (en)Not open● To review" +
      "ASR retime: median 400 ms / p90 500 ms / max 500 ms (3 cues) " +
      "retime 3 cues to speech onsets (91% word match, VAD)",
  ]);
});

/** Scans two files with the same two typos, and opens the first typo's row. */
async function twoOfEach(page: Page, under: string) {
  await useServer(page, llm.url);
  await scanned(page, folder(under, "Show", { "E01.mkv": "typos.mkv", "E02.mkv": "typos.mkv" }), 2, 2);
  await rows(page).first().locator(".fold").click();
  await expect(rows(page)).toHaveCount(4);
}

test("a row of several whose decisions differ is mixed", async ({ page }, info) => {
  await twoOfEach(page, info.outputPath());
  const [row, first, second] = [rows(page).first(), rows(page).nth(1), rows(page).nth(2)];
  await expect(row).toContainText("In 2 places");
  await expect(row).toContainText("● To review");
  await expect(first).toContainText("E01 · 0:01");
  await expect(second).toContainText("E02 · 0:01");
  await expect(second).not.toContainText("places");

  // With a member still to do the row is too, and its mark says that they differ.
  await first.click();
  await page.keyboard.press("a");
  await expect(first).toContainText("✓ Accepted");
  await expect(row).toContainText("◐ To review");
  await second.click();
  await page.keyboard.press("r");
  await expect(second).toContainText("✕ Rejected");
  await expect(row).toContainText("◐ Mixed");
});

test("a change far into its line is in sight on a narrow page", async ({ page }, info) => {
  await page.setViewportSize({ width: 360, height: 640 });
  const start = "Élodie 😀 and the others waited by the old stone bridge until ";
  const end = " it rained, and then they all ran home as fast as they could.";
  await import_(page, typoRecords(info, `${start}befor${end}`, `${start}before${end}`));
  const line = rows(page).locator(".line");
  await expect(line).toHaveText(`…old stone bridge until befor before${end}`);
  // Who hears it is told the whole of it.
  await expect(rows(page)).toHaveAccessibleName(
    `Typo, E01 · 0:01, ${start}befor, now before${end}, Not open, To review`,
  );
  const [shown, put] = [await line.boundingBox(), await line.locator("b").boundingBox()];
  expect(put!.x + put!.width).toBeLessThan(shown!.x + shown!.width);
  expect(shown!.x + shown!.width).toBeLessThanOrEqual(360);
  // On one line, cut off at its end.
  expect(await line.evaluate((e) => e.scrollWidth > e.clientWidth)).toBe(true);
  expect(shown!.height).toBeLessThan(30);
});

/** What each of `parts` has at the least in every palette, light and dark: 4.5, or its own floor. */
async function readable(page: Page, parts: [Locator, (at: string) => number | undefined][]) {
  for (const colorScheme of ["light", "dark"] as const) {
    await page.emulateMedia({ colorScheme });
    for (const key of keys) {
      await page.locator("html").evaluate((root, to) => root.setAttribute("data-palette", to), key);
      const at = `${key} ${colorScheme}`;
      for (const [part, floor] of parts) {
        expect(await contrast(part), `${at} ${part}`).toBeGreaterThanOrEqual(floor(at) ?? 4.5);
      }
    }
  }
}

test("a selected row's words, and a rejected one's, can be read in every palette", async ({ page }, info) => {
  // Of a selected row's states, by palette. Some of the Qt app's own colours fall short of 4.5 on
  // the row's tint, and the page keeps to them.
  const least: Record<string, { review?: number; accepted?: number; rejected?: number; mixed?: number }> = {
    "default light": { accepted: 3.8, rejected: 4.2, mixed: 3.7 },
    "deuteran light": { accepted: 3.9, rejected: 4, mixed: 4.1 },
    "protan light": { accepted: 4, rejected: 4, mixed: 4 },
    "tritan light": { accepted: 4.1, rejected: 4, mixed: 4 },
    "monochrome light": { rejected: 4.1, mixed: 3.8 },
    "tritan dark": { rejected: 4.4, mixed: 3.9 },
    "monochrome dark": { mixed: 4.4 },
  };
  await twoOfEach(page, info.outputPath());
  const mixed = rows(page).nth(0);
  const accepted = rows(page).nth(1);
  const rejected = rows(page).nth(2);
  const review = rows(page).nth(3);
  await accepted.click();
  await page.keyboard.press("a");
  await rejected.click();
  await page.keyboard.press("r");
  await expect(mixed).toContainText("◐ Mixed");
  const looks = [
    [mixed, "◐ Mixed", "mixed"],
    [accepted, "✓ Accepted", "accepted"],
    [rejected, "✕ Rejected", "rejected"],
    [review, "● To review", "review"],
  ] as const;
  for (const [row, words, state] of looks) {
    await row.click();
    await expect(row).toHaveAttribute("aria-selected", "true");
    await readable(page, [
      [row.getByText(words), (at) => least[at]?.[state]],
      // The words taken out are in a rejection's colour, and those put in in an acceptance's.
      [row.locator("s"), (at) => least[at]?.rejected],
      [row.locator("b"), (at) => least[at]?.accepted],
      [row.locator(".where"), () => undefined],
      [row.locator(".badge"), () => undefined],
    ]);
  }
  await expect(rejected).toHaveAttribute("aria-selected", "false");
  await readable(
    page,
    [rejected.getByText("✕ Rejected"), rejected.locator("s"), rejected.locator("b"), rejected.locator(".line")].map(
      (part) => [part, () => undefined],
    ),
  );
});

test("a row's count and note can be read in every palette, selected and not", async ({ page }, info) => {
  await import_(page, unlikeTimingRecords(info));
  const [first, second] = [rows(page).first(), rows(page).nth(1)];
  await expect(first.locator(".aside")).toHaveText(["In 2 places", "Not open"]);
  await first.click();
  await expect(first).toHaveAttribute("aria-selected", "true");
  await expect(second).toHaveAttribute("aria-selected", "false");
  const asides = [first, second].flatMap((row) => [
    row.getByText("In 2 places"),
    row.getByText("Not open"),
  ]);
  await readable(page, asides.map((part) => [part, () => undefined]));
});

test("the details' words can be read in every palette", async ({ page }, info) => {
  // The Qt app's own colour falls short here, as in the sample in Settings.
  const added = (at: string) => (at === "monochrome dark" ? 4 : undefined);
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  const panel = details(page);
  await panel.getByText("Technical details").click();
  for (const [press, state] of [
    ["a", "✓ Accepted"],
    ["r", "✕ Rejected"],
    ["x", "● To review"],
  ]) {
    await rows(page).first().click();
    await page.keyboard.press(press);
    // The answer draws the row anew, and a click that it comes in the middle of is lost.
    await expect(rows(page).first()).toContainText(state);
    await rows(page).first().click();
    await readable(page, [[panel.getByText(state), () => undefined]]);
  }
  await readable(page, [
    [panel.getByText("− In the subtitles now"), () => undefined],
    [panel.getByText("+ With the fix"), () => undefined],
    [panel.locator(".was s"), () => undefined],
    [panel.locator(".fixed b"), added],
    [panel.locator(".around s"), () => undefined],
    [panel.locator(".badge"), () => undefined],
    [panel.getByText("Why", { exact: true }), () => undefined],
    [panel.locator(".around .near p").first(), () => undefined],
    [panel.getByText(/^File: /), () => undefined],
    [button(page, "Reject"), () => undefined],
    [button(page, "Accept"), () => undefined],
  ]);
});

test("a click on the fix edits it, and it is then your wording", async ({ page }, info) => {
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  const panel = details(page);
  await expect(panel.getByRole("heading", { level: 3 })).toHaveText("E01 · 0:01");
  await expect(panel.locator(".was .line")).toHaveText("We should leave befor it rains.");
  await expect(panel.locator(".was s")).toHaveText("befor");
  await expect(panel.locator(".fixed .line")).toHaveText("We should leave before it rains.");
  await expect(panel.locator(".fixed b")).toHaveText("before");

  await panel.locator(".fixed .line").click();
  await expect(wording(page)).toBeFocused();
  await expect(wording(page)).toHaveValue("We should leave before it rains.");
  await expect(button(page, "Reject")).toHaveCount(0);
  for (const off of ["Undo", "Edit Wording…", "Back to Undecided"]) {
    await expect(button(page, off)).toBeDisabled();
  }
  // Review takes no empty wording, and the field keeps the keys.
  await wording(page).fill("");
  await button(page, "Accept").click();
  await expect(wording(page)).toBeFocused();
  await page.keyboard.type("We should go.");
  await button(page, "Accept").click();
  await expect(rows(page).first()).toContainText("✓ Accepted");
  await rows(page).first().click();
  await expect(panel).toContainText("+ With your wording");
  await expect(panel.locator(".fixed .line")).toHaveText("We should go.");

  await button(page, "Back to Undecided").click();
  await expect(panel).toContainText("● To review");
  await expect(panel).toContainText("+ With the fix");
});

test("a double-click on an edit's Cancel decides nothing", async ({ page }, info) => {
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  await button(page, "Edit Wording…").click();
  await expect(wording(page)).toBeFocused();
  const at = (await button(page, "Cancel").boundingBox())!;
  const [x, y] = [at.x + at.width / 2, at.y + at.height / 2];
  await page.mouse.click(x, y);
  // Where Cancel was, as the second click of the two comes.
  await expect(button(page, "Reject")).toBeVisible();
  await page.mouse.down({ clickCount: 2 });
  await page.mouse.up({ clickCount: 2 });
  await page.keyboard.press("j");
  await expect(rows(page).nth(1)).toHaveAttribute("aria-selected", "true");
  await expect(rows(page).first()).toContainText("● To review");
});

/** Selects the changed word of the fix with the mouse: `shown`, or all of it but a letter at an end. */
async function selectChange(page: Page, shown: string) {
  const change = details(page).locator(".fixed b");
  await expect(change).toHaveText(shown);
  const word = (await change.boundingBox())!;
  const y = word.y + word.height / 2;
  await page.mouse.move(word.x + word.width - 2, y);
  await page.mouse.down();
  await page.mouse.move(word.x + 2, y, { steps: 5 });
  await page.mouse.up();
  const selected = await page.evaluate(() => getSelection()!.toString());
  expect(selected).toContain(shown.slice(1, -1));
}

test("text selected in the fix opens no edit", async ({ page }, info) => {
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  await selectChange(page, "before");
  // An edit would take the key.
  await page.keyboard.press("a");
  await expect(rows(page).first()).toContainText("✓ Accepted");
  await expect(wording(page)).toHaveCount(0);
});

// The panel stays from one finding to the next, and so could what an edit left in it.
for (const [on, at, shown] of [
  ["its own finding", 0, "before"],
  ["another finding", 1, "through"],
] as const) {
  test(`text can be selected in the fix after an edit, on ${on}`, async ({ page }, info) => {
    await useServer(page, llm.url);
    await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
    await details(page).locator(".fixed .line").click();
    await expect(wording(page)).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(wording(page)).toHaveCount(0);
    const row = rows(page).nth(at);
    await row.click();
    await selectChange(page, shown);
    await page.keyboard.press("a");
    await expect(row).toContainText("✓ Accepted");
    await expect(wording(page)).toHaveCount(0);
    // A plain click still opens the next edit, with the cursor in it.
    await row.click();
    await details(page).locator(".fixed .label").click();
    await expect(wording(page)).toBeFocused();
  });
}

test("a timing finding says where its track is late", async ({ page }, info) => {
  await import_(page, timingRecords(info));
  await rows(page).filter({ hasText: "Dialogue a frame late" }).click();
  const panel = details(page);
  await expect(panel.getByRole("heading", { level: 3 })).toHaveText("E01");
  await expect(panel).toContainText("Timing");
  await expect(panel).toContainText("1 frame late, from 0:00:00.500 to 0:03:58.500");
  await expect(panel).toContainText("This episode's file is not open");
  await expect(panel).not.toContainText("Around it");
  // A track's fix has no wording to write.
  await expect(button(page, "Edit Wording…")).toBeDisabled();
  await panel.locator(".fixed").click();
  await page.keyboard.press("a");
  await expect(panel).toContainText("✓ Accepted");
  await expect(wording(page)).toHaveCount(0);
});

test("a retime finding says what moves", async ({ page }, info) => {
  await import_(page, retimeRecords(info));
  const panel = details(page);
  await expect(panel).toContainText("91% word match · VAD · 3 cues");
  await expect(panel).toContainText("Moves: median 400 ms · p90 500 ms · max 500 ms");
  await expect(panel).toContainText("Cues: 2 VAD-confirmed, 1 word-only, 0 gap-filled, 0 shifted, 0 sound");
  const cue = panel.getByText("#2 · ");
  await expect(cue).toContainText("0:00:04.000 → 0:00:04.500 (+500 ms)");
  await expect(cue).toContainText("word-only");
  await expect(cue).toContainText("Second line.");
  await expect(panel).toContainText("Audio track 1: English (eng)");
});

test("technical details name the file and the track", async ({ page }, info) => {
  await twoOfEach(page, info.outputPath());
  const panel = details(page);
  const [open, file] = [panel.getByText("Technical details"), panel.getByText("File: /Show/E01.mkv")];
  await expect(file).toBeHidden();
  await open.click();
  await expect(file).toBeVisible();
  await expect(panel.getByText(/^Track 0, sid 1/)).toBeVisible();
  await expect(panel.getByText(/^Starts at 0:00:01\./)).toBeVisible();
  await expect(panel).toContainText("In 2 places: E01, E02");

  // The click left the keys to the list, where Enter folds the row; on the words themselves it is
  // theirs.
  await page.keyboard.press("Enter");
  await expect(rows(page)).toHaveCount(2);
  await expect(file).toBeVisible();
  await open.focus();
  await page.keyboard.press("Enter");
  await expect(file).toBeHidden();
  await expect(rows(page)).toHaveCount(2);
});

test("the line stands among those around it", async ({ page }, info) => {
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  await rows(page).nth(1).click();
  await expect(details(page).locator(".around p")).toHaveText([
    "We should leave befor it rains.",
    "Nothing wrong here.",
    "go trough it",
    "The last line.",
  ]);
  await expect(details(page).locator(".around s")).toHaveText("trough");
});

test("the decisions are in reach however far the details are scrolled", async ({ page }, info) => {
  await page.setViewportSize({ width: 1100, height: 270 });
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  // Its lines are room to scroll in.
  await details(page).getByText("Technical details").click();
  const accept = button(page, "Accept");
  // Text that would be under the button were it not for the row's own ground.
  for (const text of ["Why", "Nothing wrong here."]) {
    const under = details(page).getByText(text, { exact: true });
    const [to, from] = [(await accept.boundingBox())!, (await under.boundingBox())!];
    await details(page).evaluate((e, by) => e.scrollBy(0, by), from.y + from.height / 2 - to.y - to.height / 2);
    const [at, now] = [(await accept.boundingBox())!, (await under.boundingBox())!];
    const [x, y] = [at.x + at.width / 2, at.y + at.height / 2];
    expect(now.y, text).toBeLessThan(y);
    expect(now.y + now.height, text).toBeGreaterThan(y);
    await page.mouse.click(x, y);
    await expect(rows(page).first(), text).toContainText("✓ Accepted");
    await button(page, "Undo").click();
    await expect(rows(page).first()).toContainText("● To review");
  }
});

/** How far the details are scrolled, and whether `part` of them is in sight, and not under the decisions. */
const scrolled = (page: Page, part: string) =>
  details(page).evaluate((panel, part) => {
    const box = (of: Element) => of.getBoundingClientRect();
    const [at, over] = [box(panel.querySelector(part)!), box(panel.querySelector(".decisions")!)];
    return { by: panel.scrollTop, inSight: at.top >= over.bottom && at.bottom <= box(panel).bottom };
  }, part);

const toEnd = (page: Page) =>
  details(page).evaluate((panel) => panel.scrollTo(0, panel.scrollHeight));

/** Scrolls the details until `part` of them is as far up as it goes with nothing over it. */
const toPart = (page: Page, part: string) =>
  details(page).evaluate((panel, part) => {
    const [at, over] = [part, ".decisions"].map((of) => panel.querySelector(of)!.getBoundingClientRect());
    panel.scrollBy(0, Math.floor(at.top - over.bottom));
  }, part);

/** As long as what has just come takes to be drawn. */
const drawn = (page: Page) =>
  page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));

test("the next finding opens at its top, however far the last was scrolled", async ({ page }, info) => {
  await page.setViewportSize({ width: 360, height: 740 });
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  await toEnd(page);
  expect(await scrolled(page, ".fixed .label")).toMatchObject({ inSight: false });
  await button(page, "Accept").click();
  await expect(rows(page).nth(1)).toHaveAttribute("aria-selected", "true");
  await expect(details(page).locator(".fixed b")).toHaveText("through");
  await expect.poll(() => scrolled(page, ".fixed .label")).toEqual({ by: 0, inSight: true });
});

test("a finding that comes back in place of a log is at its top", async ({ page }, info) => {
  await useServer(page, llm.url);
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv", "E02.mkv": "srt.mkv" });
  await scanned(page, show, 2, 2);
  await episode(page, "E02").click();
  await expect(details(page).getByRole("heading")).toHaveText(["What the check said of E02"]);
  // So low that a log this short has room to scroll in.
  await page.setViewportSize({ width: 1100, height: 170 });
  await toEnd(page);
  expect(await details(page).evaluate((panel) => panel.scrollTop)).toBeGreaterThan(0);
  // It was the selected one all along.
  await page.keyboard.press("k");
  await expect(details(page).getByRole("heading", { level: 3 })).toHaveText("E01 · 0:01");
  await expect.poll(() => scrolled(page, ".fixed .label")).toMatchObject({ by: 0 });
});

test("a wording being written does not scroll away under a new check", async ({ page }, info) => {
  await page.setViewportSize({ width: 360, height: 740 });
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  const go = held();
  await again(page, "E01");
  await expect(rows(page).first()).toContainText("Checking…");
  await button(page, "Edit Wording…").click();
  await wording(page).fill("Half a wor");
  await toPart(page, "textarea");
  const before = await scrolled(page, "textarea");
  expect(before).toMatchObject({ inSight: true });
  expect(before.by).toBeGreaterThan(0);
  const row = await rows(page).first().getAttribute("id");
  go();
  await expect(page.getByText(/Checking/)).toHaveCount(0);
  // The new check's finding, by whose name the list has it, is another one.
  await expect(rows(page).first()).not.toHaveAttribute("id", row!);
  await expect(wording(page)).toHaveValue("Half a wor");
  await drawn(page);
  expect(await scrolled(page, "textarea")).toEqual(before);
});

/** The selected finding's line, as it is and with the fix. */
const lines = (page: Page) => details(page).locator(".was .line, .fixed .line").allTextContents();

/** Scrolls the details down their finding, and gives how to look whether they are still there. */
async function scrolledDown(page: Page) {
  await toPart(page, ".fixed");
  const [before, words] = [await scrolled(page, ".fixed"), await lines(page)];
  expect(before.by).toBeGreaterThan(0);
  return async () => {
    await drawn(page);
    expect(await lines(page)).toEqual(words);
    expect(await scrolled(page, ".fixed")).toEqual(before);
  };
}

test("the details stay where they are as a later episode's finding joins the row", async ({ page }, info) => {
  await page.setViewportSize({ width: 360, height: 740 });
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  await open(page, folder(info.outputPath(), "Show", { "E02.mkv": "typos.mkv" }), 2);
  const go = held();
  const asked = llm.chats;
  await button(page, "Scan 2 Files").click();
  await expect.poll(() => llm.chats).toBe(asked + 1);
  const stays = await scrolledDown(page);
  go();
  await expect(rows(page).first()).toContainText("In 2 places");
  await stays();
});

test("the details stay where they are as their finding is checked again", async ({ page }, info) => {
  await page.setViewportSize({ width: 360, height: 740 });
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  for (const _ of ["once", "and once more"]) {
    const go = held();
    await again(page, "E01");
    await expect(rows(page).first()).toContainText("Checking…");
    const stays = await scrolledDown(page);
    const name = await rows(page).first().getAttribute("id");
    go();
    await expect(page.getByText(/Checking/)).toHaveCount(0);
    // The list has the finding by another name.
    await expect(rows(page).first()).not.toHaveAttribute("id", name!);
    await stays();
  }
});

test("a finding that takes the place of one that is gone opens at its top", async ({ page }, info) => {
  await page.setViewportSize({ width: 360, height: 740 });
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  const go = held();
  await again(page, "E01");
  await expect(rows(page).first()).toContainText("Checking…");
  await scrolledDown(page);
  llm.misses = "befor ";
  go();
  await expect(rows(page)).toHaveCount(1);
  await expect(details(page).locator(".fixed b")).toHaveText("through");
  await expect.poll(() => scrolled(page, ".fixed")).toMatchObject({ by: 0 });
});

test("the details stay where they are from a row to its first episode, and not to the next", async ({ page }, info) => {
  await page.setViewportSize({ width: 360, height: 740 });
  await twoOfEach(page, info.outputPath());
  await expect(rows(page).first()).toHaveAttribute("aria-selected", "true");
  const stays = await scrolledDown(page);
  await page.keyboard.press("j");
  await expect(rows(page).nth(1)).toHaveAttribute("aria-selected", "true");
  await stays();
  await page.keyboard.press("j");
  await expect(details(page).getByRole("heading", { level: 3 })).toHaveText("E02 · 0:01");
  await expect.poll(() => scrolled(page, ".fixed")).toMatchObject({ by: 0 });
});

test("another episode's finding in a timing row opens at its top", async ({ page }, info) => {
  await page.setViewportSize({ width: 360, height: 740 });
  await import_(page, unlikeTimingRecords(info));
  const [row, first, second] = [rows(page).first(), rows(page).nth(1), rows(page).nth(2)];
  await row.locator(".fold").click();
  await expect(rows(page)).toHaveCount(4);
  const picks = async (one: Locator) => {
    await one.click();
    await expect(one).toHaveAttribute("aria-selected", "true");
  };
  await picks(row);
  let stays = await scrolledDown(page);
  // The row shows its first episode's.
  await picks(first);
  await stays();
  await picks(second);
  await expect.poll(() => scrolled(page, ".fixed")).toMatchObject({ by: 0 });
  stays = await scrolledDown(page);
  await picks(row);
  await expect.poll(() => scrolled(page, ".fixed")).toMatchObject({ by: 0 });
});

test("an earlier episode's finding that joins the row opens at its top, but not over a wording", async ({ page }, info) => {
  await page.setViewportSize({ width: 360, height: 740 });
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E02.mkv": "typos.mkv" }), 1, 2);
  await open(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 2);
  const go = held();
  const asked = llm.chats;
  await button(page, "Scan 2 Files").click();
  await expect.poll(() => llm.chats).toBe(asked + 1);
  await button(page, "Edit Wording…").click();
  await wording(page).fill("Half a wor");
  await toPart(page, "textarea");
  const before = await scrolled(page, "textarea");
  expect(before.by).toBeGreaterThan(0);
  go();
  await expect(rows(page).first()).toContainText("In 2 places");
  await drawn(page);
  expect(await scrolled(page, "textarea")).toEqual(before);
  await button(page, "Cancel").click();
  await expect(wording(page)).toHaveCount(0);
  await expect.poll(() => scrolled(page, ".fixed")).toMatchObject({ by: 0 });
});

test("a finding that comes with an import opens at its top", async ({ page }, info) => {
  await page.setViewportSize({ width: 360, height: 740 });
  const typo = typoRecords(info, "We should leave befor it rains.", "We should leave before it rains.");
  const timing = timingRecords(info);
  await import_(page, typo);
  await expect(rows(page)).toHaveCount(1);
  await scrolledDown(page);
  await import_(page, timing);
  await expect(rows(page).first()).toContainText("a frame late");
  await expect.poll(() => scrolled(page, ".fixed")).toMatchObject({ by: 0 });
});

test("a log alone stays where it is as the finding behind it changes, which then opens at its top", async ({ page }, info) => {
  await page.setViewportSize({ width: 1280, height: 170 });
  await useServer(page, llm.url);
  const later = folder(info.outputPath(), "Show", { "E02.mkv": "typos.mkv", "E03.mkv": "srt.mkv" });
  await scanned(page, later, 2, 2);
  await open(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 3);
  const go = held();
  const asked = llm.chats;
  await button(page, "Scan 3 Files").click();
  await expect.poll(() => llm.chats).toBe(asked + 1);
  await episode(page, "E03").click();
  await expect(details(page).getByRole("heading")).toHaveText(["What the check said of E03"]);
  const down = () => details(page).evaluate((panel) => panel.scrollTop);
  await toEnd(page);
  const before = await down();
  expect(before).toBeGreaterThan(0);
  go();
  await expect(rows(page).first()).toContainText("In 2 places");
  await expect(details(page).getByRole("heading")).toHaveText(["What the check said of E03"]);
  await drawn(page);
  expect(await down()).toBe(before);
  await rows(page).first().click();
  await expect(details(page).getByRole("heading", { level: 3 })).toHaveText(/^E01/);
  await expect.poll(down).toBe(0);
});

test("an episode with no findings shows what its check said", async ({ page }, info) => {
  await useServer(page, llm.url);
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv", "E02.mkv": "srt.mkv" });
  await scanned(page, show, 2, 2);
  const [panel, quiet] = [details(page), episode(page, "E02")];
  await expect(episode(page, "E01")).toHaveText("E01 Checked");
  await expect(quiet).toHaveText("E02 No findings");
  await expect(episode(page, "E01")).toHaveAttribute("aria-current", "true");
  await quiet.click();
  await expect(panel.getByRole("heading")).toHaveText(["What the check said of E02"]);
  await expect(panel.locator("pre")).toContainText("E02.mkv: 2 lines, 0 findings");
  await expect(quiet).toHaveAttribute("aria-current", "true");
  await expect(episode(page, "E01")).not.toHaveAttribute("aria-current");
  await expect(button(page, "Accept")).toHaveCount(0);

  // The finding that is out of sight is not decided, and is there again at the next move.
  for (const key of ["a", "r", "x", "e"]) await page.keyboard.press(key);
  await page.keyboard.press("j");
  await expect(rows(page).nth(1)).toHaveAttribute("aria-selected", "true");
  await expect(panel.getByRole("heading", { level: 3 })).toHaveText(/^E01/);
  await expect(wording(page)).toHaveCount(0);
  for (const row of await rows(page).all()) await expect(row).toContainText("● To review");
  // The log beside it would be another episode's.
  await expect(panel).not.toContainText("What the check said");
});

test("a key pressed as an episode is clicked does not decide the finding its log takes the place of", async ({ page }, info) => {
  await useServer(page, llm.url);
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv", "E02.mkv": "srt.mkv" });
  await scanned(page, show, 2, 2);
  await rows(page).nth(1).click();
  await page.keyboard.press("a");
  const states = async () => {
    await expect(rows(page).first()).toContainText("● To review");
    await expect(rows(page).nth(1)).toContainText("✓ Accepted");
  };
  await states();
  for (const [key, at] of [["a", 0], ["r", 0], ["x", 1], ["e", 0]] as const) {
    await test.step(key, async () => {
      await rows(page).nth(at).click();
      await expect(rows(page).nth(at)).toHaveAttribute("aria-selected", "true");
      // Both before the worker can answer the click.
      await page.evaluate((key) => {
        document.querySelector<HTMLElement>("#episodes .quiet")!.click();
        window.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
      }, key);
      await expect(details(page).getByRole("heading")).toHaveText(["What the check said of E02"]);
      // Once this is done, so is whatever came before it.
      await page.keyboard.press("k");
      await expect(details(page).getByRole("heading", { level: 3 })).toHaveText(/^E01/);
      await expect(wording(page)).toHaveCount(0);
      await states();
    });
  }
});

test("whatever moves the findings brings the selected one back in place of a log", async ({ page }, info) => {
  await useServer(page, llm.url);
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv", "E02.mkv": "srt.mkv" });
  await scanned(page, show, 2, 2);
  const find = page.getByRole("searchbox", { name: "Find" });
  const ways: [string, () => Promise<void>][] = [
    ["a row", () => rows(page).first().click()],
    ["a filter", () => side(page, "Show").getByRole("button", { name: "To Review" }).click()],
    ["the review", () => review(page, "Show").click()],
    ["a key", () => page.keyboard.press("k")],
    ["the next episode", () => page.keyboard.press("n")],
    ["an undo", () => page.keyboard.press("u")],
    ["a find", async () => {
      await find.fill("befor");
      await find.press("Enter");
      await find.press("Escape");
    }],
  ];
  const heading = details(page).getByRole("heading", { level: 3 });
  for (const [way, take] of ways) {
    await test.step(way, async () => {
      await episode(page, "E02").click();
      await expect(details(page).getByRole("heading")).toHaveText(["What the check said of E02"]);
      await take();
      await expect(heading).toHaveText(/^E01/);
      await expect(episode(page, "E01")).toHaveAttribute("aria-current", "true");
    });
  }
});

test("an episode whose check failed shows why", async ({ page }, info) => {
  await useServer(page, llm.url);
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" });
  writeFileSync(join(show, "E02.mkv"), "no video");
  await scanned(page, show, 2, 2);
  const panel = details(page);
  await expect(episode(page, "E02")).toHaveText("E02 Failed");
  await episode(page, "E02").click();
  await expect(panel.getByRole("heading")).toHaveText(["What the check said of E02"]);
  await expect(panel.locator("pre")).toContainText("E02.mkv");

  // One that failed after a check that found something still has that to go to.
  llm.broken = true;
  await episode(page, "E01").click();
  await button(page, "Check Episode Again…").click();
  await button(page, "Yes").click();
  await expect(episode(page, "E01")).toHaveText("E01 Failed");
  await episode(page, "E02").click();
  await episode(page, "E01").click();
  await expect(panel.getByRole("heading", { level: 3 })).toHaveText("E01 · 0:01");
  await expect(panel).toContainText("What the check said of E01");
  await expect(panel.locator("pre")).toContainText("no such model");
});

test("an episode's findings are gone to", async ({ page }, info) => {
  await useServer(page, llm.url);
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv", "E02.mkv": "timing.mkv" });
  await open(page, show, 2);
  await button(page, "Scan 2 Files").click();
  await expect(episode(page, "E02")).toHaveText("E02 Checked");
  await expect(button(page, "Scan 2 Files")).toBeVisible();
  const panel = details(page);
  for (const label of ["E02", "E01"]) {
    await episode(page, label).click();
    await expect(panel.getByRole("heading", { level: 3 })).toHaveText(new RegExp(`^${label}`));
    await expect(rows(page).and(page.locator('[aria-selected="true"]'))).toContainText(label);
    await expect(episode(page, label)).toHaveAttribute("aria-current", "true");
    await expect(panel).toContainText(`What the check said of ${label}`);
    await expect(panel.locator("pre")).toContainText(label);
  }
  // The click left the keys to the list, where Enter would unfold a row.
  await expect(page.getByRole("listbox", { name: "Findings" })).toBeFocused();
});

test("an episode's log does not stand under another's finding of the same name", async ({ page }, info) => {
  await useServer(page, llm.url);
  const show = folder(info.outputPath(), "Show", {
    "Season 1/E01.mkv": "typos.mkv",
    "Season 1/E02.mkv": "typos.mkv",
    "Season 2/E02.mkv": "srt.mkv",
  });
  await scanned(page, show, 3, 2);
  const at = (path: string) => side(page, "Episodes").getByTitle(path, { exact: true });
  const [found, quiet] = [at("/Show/Season 1/E02.mkv"), at("/Show/Season 2/E02.mkv")];
  await expect(quiet).toHaveText("E02 No findings");
  await quiet.click();
  await expect(quiet).toHaveAttribute("aria-current", "true");
  await page.keyboard.press("j");
  await expect(details(page).getByRole("heading", { level: 3 })).toHaveText("E01 · 0:20");
  await expect(details(page)).not.toContainText("What the check said");
  await expect(quiet).not.toHaveAttribute("aria-current");
  await expect(at("/Show/Season 1/E01.mkv")).toHaveAttribute("aria-current", "true");
  await page.keyboard.press("c");
  await expect(page.locator("footer").getByRole("alert")).toContainText("E01");
  await page.keyboard.press("n");

  // The row's own other episode still has its log beside it.
  await found.click();
  await expect(found).toHaveAttribute("aria-current", "true");
  await expect(details(page).locator("pre")).toContainText("E02.mkv: 4 lines, 2 findings");
});

test("the sidebar tells two episodes of one name apart as the rows do", async ({ page }, info) => {
  await useServer(page, llm.url);
  const show = folder(info.outputPath(), "Show", {
    "Season 1/E01.mkv": "typos.mkv",
    "Season 2/E01.mkv": "timing.mkv",
  });
  await open(page, show, 2);
  await button(page, "Scan 2 Files").click();
  await expect(button(page, "Scan 2 Files")).toBeVisible();
  const names = side(page, "Episodes").locator(".name");
  await expect(names).toHaveText(["Season 1/E01", "Season 2/E01"]);
  const places = await rows(page).locator(".where").allTextContents();
  expect(new Set(places.map((place) => place.split(" · ")[0]))).toEqual(new Set(await names.allTextContents()));
});

test("nothing else shows between a log and another episode's finding", async ({ page }, info) => {
  await page.setViewportSize({ width: 1100, height: 560 });
  await useServer(page, llm.url);
  const names = Array.from({ length: 40 }, (_, n) => `E${String(n + 1).padStart(2, "0")}.mkv`);
  const quiet = Object.fromEntries(names.map((name) => [name, "srt.mkv"]));
  const files = { ...quiet, "E01.mkv": "typos.mkv", "E30.mkv": "timing.mkv" };
  await open(page, folder(info.outputPath(), "Show", files), 40);
  await button(page, "Scan 40 Files").click();
  await expect(episode(page, "E40")).toHaveText("E40 No findings");
  await expect(button(page, "Scan 40 Files")).toBeVisible();
  await episode(page, "E28").click();
  await expect(details(page).getByRole("heading")).toHaveText(["What the check said of E28"]);

  // All that the page comes to, as each is up before the next.
  await page.evaluate(() => {
    const seen: { heads: string[]; marked: string[]; scroll: number }[] = [];
    const texts = (all: string) => [...document.querySelectorAll(all)].map((e) => e.textContent ?? "");
    const look = () =>
      seen.push({
        heads: texts(".detail h3, .detail .said"),
        marked: texts('#episodes [aria-current="true"]'),
        scroll: document.querySelector("#episodes")!.scrollTop,
      });
    look();
    const all = { subtree: true, childList: true, characterData: true, attributes: true };
    new MutationObserver(look).observe(document.body, all);
    document.querySelector("#episodes")!.addEventListener("scroll", look);
    Object.assign(window, { seen });
  });
  await episode(page, "E30").click();
  await expect(details(page).getByRole("heading", { level: 3 })).toHaveText(/^E30/);
  await expect(episode(page, "E30")).toBeInViewport();
  type Seen = { heads: string[]; marked: string[]; scroll: number }[];
  const seen = await page.evaluate(() => (window as unknown as { seen: Seen }).seen);
  expect(seen.flatMap((s) => s.heads).filter((head) => !/E28|E30/.test(head))).toEqual([]);
  expect(seen.flatMap((s) => s.marked).filter((entry) => !/^(E28|E30) /.test(entry))).toEqual([]);
  expect(Math.min(...seen.map((s) => s.scroll))).toBeGreaterThan(300);
});

test("a log goes too when the episode clicked next has no finding to show", async ({ page }, info) => {
  await useServer(page, llm.url);
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv", "E02.mkv": "srt.mkv" });
  await scanned(page, show, 2, 2);
  await side(page, "Show").getByRole("button", { name: "Accepted" }).click();
  await expect(rows(page)).toHaveCount(0);
  await episode(page, "E02").click();
  await expect(details(page)).toContainText("What the check said of E02");
  await episode(page, "E01").click();
  await expect(page.locator("footer").getByRole("status")).toHaveText("No findings of E01 are shown");
  await expect(details(page).getByRole("heading")).toHaveCount(0);
});

test("a log stands as its episode is checked again, until that finds something", async ({ page }, info) => {
  await useServer(page, llm.url);
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "timing.mkv", "E02.mkv": "srt.mkv" });
  await scanned(page, show, 2, 2);
  const panel = details(page);
  const alone = () => expect(panel.getByRole("heading")).toHaveText(["What the check said of E02"]);
  await episode(page, "E02").click();
  await alone();
  let go = () => {};
  llm.hold = new Promise<void>((done) => {
    go = done;
  });
  await button(page, "Check Episode Again…").click();
  await button(page, "Yes").click();
  await expect(episode(page, "E02")).toHaveText("E02 Checking");
  await alone();
  // A click on it asks for what is there already, and is answered with nothing to say.
  const said = page.locator("footer").getByRole("status");
  await expect(said).not.toHaveText("");
  await episode(page, "E02").click();
  await expect(said).toHaveText("");
  await alone();
  go();
  await expect(episode(page, "E02")).toHaveText("E02 No findings");
  await alone();

  // The same name, with typos in it now.
  folder(info.outputPath(), "Show", { "E02.mkv": "typos.mkv" });
  await open(page, show, 2);
  await button(page, "Scan 2 Files").click();
  await expect(episode(page, "E02")).toHaveText("E02 Checked");
  await expect(button(page, "Scan 2 Files")).toBeVisible();
  await expect(rows(page)).toHaveCount(4);
  const shown = panel.getByRole("heading", { level: 3 });
  await expect(shown).toHaveCount(1);
  const selected = rows(page).and(page.locator('[aria-selected="true"]'));
  await expect(selected.locator(".where")).toContainText((await shown.textContent())!);
  await expect(panel).toContainText("● To review");
  await page.keyboard.press("a");
  await expect(side(page, "Show").getByRole("button", { name: "Accepted" })).toHaveText("Accepted 1");
});

test("a wording being written keeps the sidebar off", async ({ page }, info) => {
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  await open(page, folder(info.outputPath(), "Other", { "E05.mkv": "srt.mkv" }), 2);
  await button(page, "Scan 2 Files").click();
  await expect(episode(page, "E05")).toHaveText("E05 No findings");
  await expect(button(page, "Scan 2 Files")).toBeVisible();
  await rows(page).first().click();
  await button(page, "Edit Wording…").click();
  await wording(page).fill("Half a wor");
  // The focus can leave it with nothing lost.
  await page.getByRole("heading", { level: 1 }).click();
  await expect(wording(page)).not.toBeFocused();
  const ways = page.getByRole("navigation", { name: "Sidebar" }).getByRole("button");
  await expect(ways).toHaveCount(8);
  for (const way of [...(await ways.all()), button(page, "Check Episode Again…")]) {
    await expect(way).toBeDisabled();
    await expect(way).toHaveAttribute("title", "Accept or cancel your wording first");
    const at = (await way.boundingBox())!;
    await page.mouse.click(at.x + at.width / 2, at.y + at.height / 2);
  }
  await expect(wording(page)).toHaveValue("Half a wor");
  await wording(page).press("Escape");
  for (const way of await ways.all()) await expect(way).toBeEnabled();
  await episode(page, "E05").click();
  await expect(details(page)).toContainText("What the check said of E05");
});

test("the sidebar's words can be read in every palette", async ({ page }, info) => {
  await useServer(page, llm.url);
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv", "E02.mkv": "srt.mkv" });
  await scanned(page, show, 2, 2);
  const [marked, quiet] = [episode(page, "E01"), episode(page, "E02")];
  const count = side(page, "Show").getByRole("button").locator(".side");
  const parts = [
    marked.locator(".side"),
    quiet.locator(".name"),
    quiet.locator(".side"),
    count.first(),
    count.last(),
    page.getByRole("heading", { name: "Episodes" }),
  ];
  await readable(page, parts.map((part) => [part, () => undefined]));
  await quiet.click();
  await expect(quiet).toHaveAttribute("aria-current", "true");
  await readable(page, parts.map((part) => [part, () => undefined]));
});

test("the marked episode is kept in sight", async ({ page }, info) => {
  await page.setViewportSize({ width: 1100, height: 420 });
  await useServer(page, llm.url);
  const names = Array.from({ length: 12 }, (_, n) => `E${String(n + 1).padStart(2, "0")}.mkv`);
  const files = Object.fromEntries(names.map((name) => [name, "srt.mkv"]));
  await open(page, folder(info.outputPath(), "Show", { ...files, "E12.mkv": "typos.mkv" }), 12);
  await button(page, "Scan 12 Files").click();
  await expect(rows(page)).toHaveCount(2);
  await expect(episode(page, "E12")).toHaveAttribute("aria-current", "true");
  await expect(episode(page, "E12")).toBeInViewport();
  await expect(episode(page, "E01")).not.toBeInViewport();
});

test("many reviews leave the rest of the sidebar in sight", async ({ page }, info) => {
  await page.setViewportSize({ width: 1100, height: 560 });
  await useServer(page, llm.url);
  const names = ["A", "B", "C", "D", "E", "F", "G", "H"].map((name) => `Show ${name}`);
  for (const [at, name] of names.entries()) {
    await open(page, folder(info.outputPath(), name, { "E01.mkv": "srt.mkv" }), at + 1);
  }
  await button(page, "Scan 8 Files").click();
  await expect(side(page, "Reviews").getByRole("button")).toHaveCount(8);
  await expect(button(page, "Scan 8 Files")).toBeVisible();
  const [all, reviews] = [page.getByRole("navigation", { name: "Sidebar" }), side(page, "Reviews")];
  expect((await reviews.boundingBox())!.height).toBeLessThanOrEqual((await all.boundingBox())!.height / 3);
  const last = review(page, "Show H");
  await expect(last).not.toBeInViewport();
  // A click by the mouse would scroll to it first.
  await last.dispatchEvent("click");
  await expect(last).toHaveAttribute("aria-current", "true");
  await expect(last).toBeInViewport({ ratio: 0.9 });
  await expect(side(page, "Show").getByRole("button", { name: "Rejected" })).toBeInViewport({ ratio: 1 });
  await expect(side(page, "Episodes").getByRole("button").first()).toBeInViewport({ ratio: 1 });
});

test("long names do not widen a narrow page", async ({ page }, info) => {
  await page.setViewportSize({ width: 360, height: 740 });
  await useServer(page, llm.url);
  const name = `Élodie and the ${"very ".repeat(16)}long night`.padEnd(100, "!");
  // Nothing in this one to break a line at.
  const unbroken = "Show".padEnd(100, "e");
  const show = folder(info.outputPath(), unbroken, { [`${name}.mkv`]: "typos.mkv", "E02.mkv": "srt.mkv" });
  await scanned(page, show, 2, 2);
  await expect(page.getByRole("heading", { level: 1 })).toHaveText(unbroken);
  expect(await width(page)).toBe(360);
  await button(page, "Sidebar").click();
  await expect(review(page, unbroken)).toBeInViewport({ ratio: 1 });
  expect(await width(page)).toBe(360);
  await episode(page, "E02").click();
  await expect(details(page)).toContainText("What the check said of E02");
  expect(await width(page)).toBe(360);
});

test("the header says what the review is and how far it is", async ({ page }, info) => {
  const header = page.getByRole("banner");
  const title = header.getByRole("heading", { level: 1 });
  await expect(title).toHaveText("subcheck");
  await expect(page.getByRole("searchbox", { name: "Find" })).toBeDisabled();
  await useServer(page, llm.url);
  let go = () => {};
  llm.hold = new Promise<void>((done) => {
    go = done;
  });
  await open(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
  await button(page, "Scan").click();
  await expect(header).toContainText("Checking E01 (asking 0/1) · 0 findings");
  // The counts would only be those so far.
  await expect(header).not.toContainText("to review");
  await expect(button(page, "Cancel")).toBeVisible();
  go();
  await expect(header).toContainText(
    "Checked 1 episode · 2 findings · 2 to review · 0 accepted · 0 rejected",
  );
  await expect(title).toHaveText("Show");
  await page.keyboard.press("a");
  await expect(header).toContainText("1 to review · 1 accepted · 0 rejected");
  const saving = page.waitForEvent("download");
  await button(page, "Download Fixes").click();
  await saving;
  await button(page, "Close").click();
  await expect(header).toContainText("Exported 1 fix · 1 to review");
  // Records that were here before have no job to tell of.
  await visit(page);
  await expect(header.locator("p")).toHaveText("1 to review · 1 accepted · 0 rejected");
});

test("the list says what it shows, and why it is empty", async ({ page }, info) => {
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  const heading = page.locator(".list").getByRole("heading");
  await expect(heading).toHaveText("All Findings · 2");
  await page.keyboard.press("a");
  for (const [filter, words] of [
    ["To Review", "To Review · 1"],
    ["Accepted", "Accepted · 1"],
    ["Rejected", "Rejected · 0"],
  ]) {
    await side(page, "Show").getByRole("button", { name: filter }).click();
    await expect(heading).toHaveText(words);
  }
  await expect(page.locator(".none")).toHaveText("No findings under this filter");
  await side(page, "Show").getByRole("button", { name: "All" }).click();
  await expect(page.locator(".none")).toHaveCount(0);
});

test("a narrow window folds the sidebar away", async ({ page }, info) => {
  await page.setViewportSize({ width: 360, height: 740 });
  await useServer(page, llm.url);
  const name = `Élodie and the ${"very ".repeat(16)}long night`.padEnd(100, "!");
  const show = folder(info.outputPath(), "Show", { [`${name}.mkv`]: "typos.mkv", "E02.mkv": "srt.mkv" });
  const [chosen] = await Promise.all([
    page.waitForEvent("filechooser"),
    // Where a browser gives folders its own box, the page's button is still the one pressed.
    page.evaluate(() => Reflect.deleteProperty(window, "showDirectoryPicker")).then(() =>
      choose(page, "Folder…"),
    ),
  ]);
  await chosen.setFiles(show);
  await button(page, "Scan 2 Files").click();
  await expect(rows(page)).toHaveCount(2);
  await expect(button(page, "Scan 2 Files")).toBeVisible();
  expect(await width(page)).toBe(360);

  const [sidebar, opener] = [page.locator("#sidebar"), button(page, "Sidebar")];
  await expect(sidebar).toBeHidden();
  await expect(opener).toHaveAttribute("aria-expanded", "false");
  await opener.click();
  await expect(sidebar).toBeVisible();
  await expect(opener).toHaveAttribute("aria-expanded", "true");
  expect(await width(page)).toBe(360);
  for (const entry of await sidebar.getByRole("button").all()) {
    await entry.scrollIntoViewIfNeeded();
    await expect(entry).toBeInViewport({ ratio: 1 });
  }
  await episode(page, "E02").click();
  await expect(sidebar).toBeHidden();
  await expect(opener).toHaveAttribute("aria-expanded", "false");
  await expect(details(page)).toContainText("What the check said of E02");
  await expect(page.getByRole("listbox", { name: "Findings" })).toBeFocused();

  await opener.click();
  await side(page, "Show").getByRole("button", { name: "Accepted" }).click();
  await expect(sidebar).toBeHidden();
  await expect(page.locator(".none")).toHaveText("No findings under this filter");
  await opener.click();
  await review(page, "Show").click();
  await expect(sidebar).toBeHidden();

  await button(page, "Settings").click();
  await expect(page.getByRole("dialog", { name: "Settings" })).toBeInViewport();
  expect(await width(page)).toBe(360);
});

test("the folded sidebar is used by the keys", async ({ page }, info) => {
  await page.setViewportSize({ width: 900, height: 700 });
  await useServer(page, llm.url);
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv", "E02.mkv": "srt.mkv" });
  await scanned(page, show, 2, 2);
  const [sidebar, opener] = [page.locator("#sidebar"), button(page, "Sidebar")];
  await opener.focus();
  await page.keyboard.press("Enter");
  await expect(sidebar).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(review(page, "Show")).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(sidebar).toBeHidden();
  await expect(opener).toBeFocused();

  await page.keyboard.press("Enter");
  await expect(sidebar).toBeFocused();
  await episode(page, "E02").focus();
  await page.keyboard.press("Enter");
  await expect(details(page)).toContainText("What the check said of E02");
  await expect(sidebar).toBeHidden();
  await expect(opener).toBeFocused();

  // A wording has no use for it, whose entries are off then.
  await page.keyboard.press("j");
  await expect(details(page).getByRole("heading", { level: 3 })).toHaveText(/^E01/);
  await page.keyboard.press("e");
  await expect(wording(page)).toBeFocused();
  await expect(sidebar).toBeHidden();
  await expect(opener).toBeDisabled();
  await expect(opener).toHaveAttribute("title", "Accept or cancel your wording first");
  await page.keyboard.press("Escape");
  await expect(opener).toBeEnabled();

  // One left open as the window is made wide is no more in Escape's way than before.
  await opener.click();
  await page.setViewportSize({ width: 1280, height: 700 });
  await expect(opener).toBeHidden();
  await expect(sidebar).toBeVisible();
  await page.keyboard.press("c");
  const question = page.locator("footer").getByRole("alert");
  await expect(question).toContainText("E01");
  await page.keyboard.press("Escape");
  await expect(question).toHaveCount(0);
});

test("the folded sidebar closes as the focus leaves it", async ({ page }, info) => {
  await page.setViewportSize({ width: 900, height: 700 });
  await useServer(page, llm.url);
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv", "E02.mkv": "srt.mkv" });
  await scanned(page, show, 2, 2);
  const [sidebar, opener] = [page.locator("#sidebar"), button(page, "Sidebar")];
  await opener.click();
  await expect(sidebar).toBeFocused();
  await episode(page, "E02").focus();
  await page.keyboard.press("Tab");
  await expect(sidebar).toBeHidden();
  await expect(opener).toHaveAttribute("aria-expanded", "false");
  await expect(page.getByRole("listbox", { name: "Findings" })).toBeFocused();

  await opener.click();
  await expect(sidebar).toBeFocused();
  await page.keyboard.press("Shift+Tab");
  await expect(sidebar).toBeHidden();
  await expect(page.getByRole("searchbox")).toBeFocused();

  // Its own button closes it, and does not open it anew.
  await opener.click();
  await expect(sidebar).toBeFocused();
  await opener.click();
  await expect(sidebar).toBeHidden();
  await expect(opener).toHaveAttribute("aria-expanded", "false");
});

test("the list's keys wait while the folded sidebar lies over it", async ({ page }, info) => {
  await page.setViewportSize({ width: 900, height: 700 });
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  const [sidebar, opener] = [page.locator("#sidebar"), button(page, "Sidebar")];
  const counts = page.getByRole("banner").locator("p");
  const question = page.locator("footer").getByRole("alert");
  const second = rows(page).nth(1);
  await opener.click();
  await expect(sidebar).toBeFocused();
  for (const key of ["j", "a", "c"]) await page.keyboard.press(key);
  // The box of keys opens still, and is answered after those before it.
  await page.keyboard.press("?");
  const box = page.getByRole("dialog", { name: "Keyboard Shortcuts" });
  await expect(box).toBeVisible();
  await page.waitForTimeout(300);
  await expect(counts).toContainText("2 to review · 0 accepted");
  await expect(second).toHaveAttribute("aria-selected", "false");
  await expect(question).toHaveCount(0);
  await button(page, "Close").click();
  await expect(box).toBeHidden();

  // A question asked before it was opened is answered with it open.
  await page.keyboard.press("c");
  await expect(question).toContainText("E01");
  await opener.click();
  await expect(sidebar).toBeFocused();
  await page.keyboard.press("n");
  await expect(question).toHaveCount(0);
  await expect(sidebar).toBeVisible();
  await page.keyboard.press("a");
  await page.keyboard.press("Escape");
  await expect(sidebar).toBeHidden();
  await expect(opener).toBeFocused();
  await page.keyboard.press("j");
  await expect(second).toHaveAttribute("aria-selected", "true");
  await expect(counts).toContainText("2 to review · 0 accepted");
  await page.keyboard.press("a");
  await expect(counts).toContainText("1 to review · 1 accepted");

  // In a wide page it covers nothing, and they work with the focus in it.
  await opener.click();
  await expect(sidebar).toBeFocused();
  await page.setViewportSize({ width: 1280, height: 700 });
  await expect(page.locator("#sidebar-button")).toHaveAttribute("aria-expanded", "false");
  await expect(sidebar).toBeFocused();
  await page.keyboard.press("u");
  await expect(counts).toContainText("2 to review · 0 accepted");
});

test("a press beside the folded sidebar closes it, and does what it is for", async ({ page }, info) => {
  await page.setViewportSize({ width: 900, height: 700 });
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  const [sidebar, opener] = [page.locator("#sidebar"), button(page, "Sidebar")];
  await opener.click();
  await expect(sidebar).toBeFocused();
  await rows(page).nth(1).click({ position: { x: 400, y: 10 } });
  await expect(sidebar).toBeHidden();
  await expect(rows(page).nth(1)).toHaveAttribute("aria-selected", "true");

  // One between its entries is its own.
  await opener.click();
  await expect(sidebar).toBeFocused();
  await sidebar.getByRole("heading", { name: "Episodes" }).click();
  await expect(sidebar).toBeVisible();
});

test("a sidebar opened in a narrow window is not open in the next", async ({ page }, info) => {
  await page.setViewportSize({ width: 900, height: 700 });
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  const [sidebar, opener] = [page.locator("#sidebar"), button(page, "Sidebar")];
  await opener.click();
  await expect(sidebar).toBeFocused();
  // A window made smaller has the button still, and keeps it open.
  await page.setViewportSize({ width: 800, height: 700 });
  await expect(sidebar).toBeVisible();
  await page.setViewportSize({ width: 1280, height: 700 });
  await expect(page.locator("#sidebar-button")).toHaveAttribute("aria-expanded", "false");
  await expect(sidebar).toBeVisible();
  await page.setViewportSize({ width: 900, height: 700 });
  await expect(opener).toBeVisible();
  await expect(sidebar).toBeHidden();
});

test("a scan and a question are in sight in a narrow window", async ({ page }, info) => {
  await page.setViewportSize({ width: 360, height: 740 });
  await useServer(page, llm.url);
  const name = "A name with no end ".repeat(6).slice(0, 100);
  await scanned(page, folder(info.outputPath(), "Show", { [`${name}.mkv`]: "typos.mkv" }), 1, 2);
  llm.hold = new Promise(() => {});
  await button(page, "Check Episode Again…").click();
  for (const answer of ["No", "Yes"]) await expect(button(page, answer)).toBeInViewport({ ratio: 1 });
  expect(await width(page)).toBe(360);
  await button(page, "Yes").click();
  await expect(page.getByRole("banner")).toContainText("Checking A name");
  await expect(page.getByRole("progressbar", { name: "Progress" })).toBeInViewport({ ratio: 1 });
  await expect(button(page, "Cancel")).toBeInViewport({ ratio: 1 });
  await expect(button(page, "Accept")).toBeInViewport({ ratio: 1 });
  expect(await width(page)).toBe(360);
});

/** What the foot says of the last thing done. */
const said = (page: Page) => page.locator("footer").getByRole("status");

/** Has the LLM answer nothing until what this returns is called. */
function held(): () => void {
  let go = () => {};
  llm.hold = new Promise<void>((done) => {
    go = done;
  });
  return go;
}

test("the foot says what a decision came to, or why there was none", async ({ page }, info) => {
  await twoOfEach(page, info.outputPath());
  const [row, first, second] = [rows(page).first(), rows(page).nth(1), rows(page).nth(2)];
  const press = async (key: string, words: string) => {
    await page.keyboard.press(key);
    await expect(said(page)).toHaveText(words);
  };
  await press("x", "Nothing to put back: none of it is decided");
  await press("p", "This is the first episode");
  await press("u", "Nothing to undo");
  await second.click();
  await press("r", "Rejected 1 finding");
  await first.click();
  await press("a", "Accepted 1 finding");
  await first.click();
  await press("a", "Already accepted");
  await press("x", "1 finding back to undecided");

  // A row leaves alone what was decided the other way by itself.
  await row.click();
  await press("a", "Accepted 1 finding, leaving 1 rejected");
  await press("u", "Undone: 1 finding in E01");

  await row.click();
  await button(page, "Edit Wording…").click();
  await wording(page).fill("We should go before it rains.");
  await page.keyboard.press("Enter");
  // Until it has ended, a click on a row is refused.
  await expect(wording(page)).toHaveCount(0);
  await expect(row).toContainText("We should");
  await first.click();
  await press("a", "Accepted 1 finding, replacing your wording on 1 (Undo puts it back)");
});

test("the foot says that a timing fix has no wording to write", async ({ page }, info) => {
  await import_(page, timingRecords(info));
  await rows(page).first().click();
  await page.keyboard.press("e");
  await expect(said(page)).toHaveText("A timing fix is accepted or rejected, not reworded");
  await expect(wording(page)).toHaveCount(0);
});

test("a new episode's findings take their rows' decisions, and that is said", async ({ page }, info) => {
  await useServer(page, llm.url);
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" });
  await scanned(page, show, 1, 2);
  const scan = async (label: string, files: number) => {
    folder(info.outputPath(), "Show", { [`${label}.mkv`]: "typos.mkv" });
    await open(page, show, files);
    await button(page, `Scan ${files} Files`).click();
    await expect(episode(page, label)).toHaveText(`${label} Checked`);
    await expect(button(page, `Scan ${files} Files`)).toBeVisible();
  };
  await rows(page).first().click();
  await page.keyboard.press("r");
  await expect(rows(page).first()).toContainText("✕ Rejected");
  await scan("E02", 2);
  await expect(said(page)).toHaveText(
    "E02: a new finding took its row's decision, rejected (Undo puts it back)",
  );
  await expect(rows(page).first()).toContainText("In 2 places");
  await expect(rows(page).first()).toContainText("✕ Rejected");
  await rows(page).nth(1).click();
  await page.keyboard.press("a");
  await expect(rows(page).nth(1)).toContainText("✓ Accepted");
  await scan("E03", 3);
  await expect(said(page)).toHaveText(
    "E03: 2 new findings took their rows' decisions (Undo puts them back)",
  );
});

/** Has the episode `label`, whose finding is selected, checked again. */
async function again(page: Page, label: string) {
  await page.keyboard.press("c");
  await expect(page.locator("footer").getByRole("alert")).toContainText(label);
  await page.keyboard.press("y");
}

test("a wording leaves a finding that joins its row meanwhile to review, and that is said", async ({ page }, info) => {
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  await open(page, folder(info.outputPath(), "Show", { "E02.mkv": "typos.mkv" }), 2);
  const go = held();
  await button(page, "Scan 2 Files").click();
  await expect(episode(page, "E02")).toHaveText("E02 Checking");
  await button(page, "Edit Wording…").click();
  await wording(page).fill("We should go before it rains.");
  go();
  await expect(episode(page, "E02")).toHaveText("E02 Checked");
  await expect(rows(page).first()).toContainText("In 2 places");
  await wording(page).press("Enter");
  await expect(said(page)).toHaveText("Accepted 1 finding, leaving 1 to review");
  await expect(rows(page).first()).toContainText("◐ To review");
});

test("an episode asked for under a check waits for its turn, and says so", async ({ page }, info) => {
  await twoOfEach(page, info.outputPath());
  const [first, second] = [rows(page).nth(1), rows(page).nth(2)];
  const go = held();
  await first.click();
  await again(page, "E01");
  await expect(episode(page, "E01")).toHaveText("E01 Checking");
  await page.keyboard.press("c");
  await expect(said(page)).toHaveText("E01 is being checked now");
  await second.click();
  await expect(episode(page, "E02")).toHaveAttribute("aria-current", "true");
  await again(page, "E02");
  await expect(said(page)).toHaveText("E02 will be checked again when the check under way ends");
  await expect(episode(page, "E02")).toHaveText("E02 Waiting to check again");
  const asked = llm.chats;
  go();
  await expect.poll(() => llm.chats).toBe(asked + 1);
  await expect(episode(page, "E02")).toHaveText("E02 Checked");
});

test("a check cancelled as it starts, by a server slow to answer, says so", async ({ page, context }, info) => {
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  const go = held();
  const asked = llm.chats;
  let [waits, answered] = [false, false];
  await context.route("**/v1/models", async (route) => {
    waits = true;
    await llm.hold;
    await route.continue();
    answered = true;
  });
  await open(page, folder(info.outputPath(), "Show", { "E02.mkv": "typos.mkv" }), 2);
  await button(page, "Scan 2 Files").click();
  await expect.poll(() => waits).toBe(true);
  await page.keyboard.press("c");
  await expect(said(page)).toHaveText("A check is still running");
  await button(page, "Cancel").click();
  await expect(said(page)).toHaveText("Check canceled.");

  // The answer that comes after all starts nothing.
  go();
  await expect.poll(() => answered).toBe(true);
  await page.keyboard.press("x");
  await expect(said(page)).toHaveText("Nothing to put back: none of it is decided");
  expect(llm.chats).toBe(asked);
  await expect(episode(page, "E02")).toHaveCount(0);
});

test("the foot has the first of a check's warnings, and how many more there are", async ({ page, context }, info) => {
  const address = "http://192.168.1.5:8000/v1";
  const allow = { "access-control-allow-origin": "*", "access-control-allow-headers": "*" };
  // All that it could be asked, so that nothing goes to a machine that has the address.
  await context.route("http://192.168.1.5:8000/**", (route) => {
    const request = route.request();
    if (request.method() === "OPTIONS") return route.fulfill({ status: 204, headers: allow });
    const answer = (json: unknown) => route.fulfill({ headers: allow, json });
    if (request.url() === `${address}/models`) return answer({ data: [{ id: "fake" }] });
    if (request.url() !== `${address}/chat/completions`) return route.fulfill({ status: 404, headers: allow });
    const message = { role: "assistant", content: "NONE" };
    return answer({ choices: [{ message, finish_reason: "stop" }] });
  });
  await button(page, "Settings").click();
  await pick(page, "LLM", "Another server");
  await page.getByLabel("Address").fill(address);
  await page.getByLabel("API key").fill("invented-key");
  await button(page, "Save").click();
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 0);
  // The key's comes first; the other is of the context size, which the server did not say.
  await expect(said(page)).toHaveText(/sends its key to 192\.168\.1\.5 over plain http:\/\/.* \(and 1 more\)$/);
});

test("a decision that the storage refuses is not shown as made, and that is said", async ({ page }, info) => {
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  await page.workers()[0].evaluate(() => {
    Reflect.get(globalThis, "FileSystemSyncAccessHandle").prototype.write = () => {
      throw new DOMException("full", "QuotaExceededError");
    };
  });
  await page.keyboard.press("a");
  await expect(said(page)).toHaveText(/^Not saved: /);
  await expect(rows(page).first()).toContainText("● To review");
});

for (const [when, told] of [
  ["", false],
  [", when the wording was said to come first too", true],
] as const) {
  test(`a wording whose finding a new check does not find ends, and that is said${when}`, async ({ page }, info) => {
    await useServer(page, llm.url);
    await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
    const go = held();
    llm.corrects = false;
    await again(page, "E01");
    await expect(episode(page, "E01")).toHaveText("E01 Checking");
    await button(page, "Edit Wording…").click();
    await expect(wording(page)).toBeVisible();
    if (told) {
      await rows(page).nth(1).click();
      await expect(said(page)).toHaveText("Accept or cancel your wording first");
    }
    go();
    await expect(said(page)).toHaveText(
      "E01 was checked again; its finding changed, so the edit ended",
    );
    await expect(wording(page)).toHaveCount(0);
    await expect(page.locator(".none")).toHaveText("No findings in this run");
  });
}

test("an episode that is not open is not checked again, and that is said", async ({ page }, info) => {
  await useServer(page, llm.url);
  await scanned(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1, 2);
  // Its records are kept, and its folder is to be opened again.
  await visit(page);
  await expect(rows(page).first()).toContainText("Not open");
  await again(page, "E01");
  await expect(said(page)).toHaveText("E01 is not open, so it was not checked again");
});

test("records of a command's check are not checked again with it, and that is said", async ({ page }, info) => {
  await import_(page, timingRecords(info));
  await expect(rows(page).first()).toHaveAttribute("aria-selected", "true");
  await page.keyboard.press("c");
  await expect(said(page)).toHaveText(/^Could not check again: .* came by import, so its command is not run/);
});

test("an empty list says how many of its files could not be checked", async ({ page }, info) => {
  await useServer(page, llm.url);
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "srt.mkv" });
  writeFileSync(join(show, "E02.mkv"), "no video");
  llm.broken = true;
  await scanned(page, show, 2, 0);
  const none = page.locator(".none");
  await expect(none).toContainText("No findings: none of the 2 files could be checked");
  llm.broken = false;
  await button(page, "Scan 2 Files").click();
  await expect(none).toContainText("No findings, but 1 of 2 files could not be checked");
});

test("a finding in a copy cut short says how much of it there is", async ({ page }, info) => {
  await useServer(page, llm.url);
  const show = folder(info.outputPath(), "Show", {});
  mkdirSync(show, { recursive: true });
  writeFileSync(join(show, "E01.mkv"), fixture("typos.mkv").subarray(0, 7600));
  await scanned(page, show, 1, 2);
  await expect(details(page)).toContainText("Checked from a copy cut short: 7.4 KiB of 8.2 KiB");
});

test("a row and its details say how many places a filter hides", async ({ page }, info) => {
  await twoOfEach(page, info.outputPath());
  await rows(page).nth(2).click();
  await page.keyboard.press("r");
  await side(page, "Show").getByRole("button", { name: "To Review" }).click();
  const row = rows(page).first();
  await expect(row).toContainText("In 2 places, 1 shown");
  await row.click();
  await expect(details(page)).toContainText("In 2 places: E01; 1 more the filter hides");
});

test("a track late in part says where, and which lines stay", async ({ page }, info) => {
  await import_(page, partTimingRecords(info));
  const row = rows(page).filter({ hasText: "Dialogue a frame late" }).first();
  await expect(row.locator(".line")).toHaveText("1 frame late × 1 · partly off × 1");
  await row.locator(".fold").click();
  await rows(page).filter({ hasText: "E02 · Dialogue a frame late" }).click();
  const panel = details(page);
  await expect(panel).toContainText("In sync, from 0:00:00.500 to 0:02:00.000");
  await expect(panel).toContainText("1 frame late, from 0:02:00.000 to");
  await expect(panel).toContainText("1 line stays where it is");
});

test("a line far into a film, and there twice, says when and how often", async ({ page }, info) => {
  await import_(page, lateRecords(info));
  await expect(rows(page)).toContainText("E01 · 1:02:05");
  await details(page).getByText("Technical details").click();
  await expect(details(page).getByText("Starts at 1:02:05.000")).toBeVisible();
  await expect(details(page).getByText("Also in 1 other place")).toBeVisible();
});
