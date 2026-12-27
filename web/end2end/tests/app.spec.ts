import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { expect, test } from "@playwright/test";
import {
  bytes,
  expected,
  FakeServer,
  fakeLlm,
  fixture,
  folder,
  open,
  program,
  reply,
  rows,
  useServer,
  visit,
} from "./helpers.js";

let llm: FakeServer;
test.beforeEach(async ({ page }) => {
  llm = await FakeServer.start();
  page.on("pageerror", (error) => {
    throw error;
  });
  await visit(page);
});
test.afterEach(() => llm.stop());

/** What mkvextract has of typos.mkv, with its typos fixed. */
const fixed = expected("typos.track0.ass")
  .toString("latin1")
  .replaceAll("befor ", "before ")
  .replaceAll("trough", "through");

test("scans, reviews and hands out the fixed track", async ({ page }, info) => {
  const show = folder(info.outputPath(), "Show", {
    "S01E01.mkv": "typos.mkv",
    "Season 1/S01E02.mkv": "srt.mkv",
  });
  await useServer(page, llm.url);
  await open(page, show, 2);
  await page.getByRole("button", { name: "Scan 2 files" }).click();
  await expect(rows(page)).toHaveCount(2);
  await expect(rows(page).first()).toContainText("before");

  // A line at a time by the keys, as in the terminal.
  await page.keyboard.press("a");
  await expect(rows(page).first()).toHaveClass(/accepted/);
  await expect(rows(page).nth(1)).toHaveAttribute("aria-selected", "true");
  await page.getByRole("button", { name: "Accept", exact: true }).click();
  await expect(page.getByRole("button", { name: /^Accepted/ })).toContainText("2");

  const saving = page.waitForEvent("download");
  await page.getByRole("button", { name: "Download fixes" }).click();
  const saved = await saving;
  expect(saved.suggestedFilename()).toBe("S01E01.track0.ass");
  expect((await bytes(saved)).toString("latin1")).toBe(fixed);
  await expect(page.getByRole("dialog")).toContainText("mkvmerge");
});

test("keeps the records and the settings over a reload", async ({ page }, info) => {
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" });
  await useServer(page, llm.url);
  await open(page, show, 1);
  await page.getByRole("button", { name: "Scan" }).click();
  await expect(rows(page)).toHaveCount(2);
  await page.keyboard.press("r");
  await expect(rows(page).first()).toHaveClass(/rejected/);
  await visit(page);
  await expect(rows(page).first()).toHaveClass(/rejected/);
  await expect(rows(page).nth(1)).toHaveClass(/pending/);

  // A file checked already is not asked about again.
  const asked = llm.chats;
  await open(page, show, 1);
  await page.getByRole("button", { name: "Scan" }).click();
  await expect(page.getByRole("button", { name: "Scan" })).toBeVisible();
  await page.waitForTimeout(300);
  expect(llm.chats).toBe(asked);
  await expect(rows(page).first()).toHaveClass(/rejected/);
});

test("rewords, undoes, filters and finds", async ({ page }, info) => {
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" });
  await useServer(page, llm.url);
  await open(page, show, 1);
  await page.getByRole("button", { name: "Scan" }).click();
  await expect(rows(page)).toHaveCount(2);

  await page.keyboard.press("e");
  const wording = page.getByRole("textbox", { name: "Your wording" });
  await wording.fill("We should go before it rains.");
  await wording.press("Enter");
  await expect(rows(page).first()).toContainText("We should go before it rains.");
  await expect(rows(page).first()).toHaveClass(/accepted/);
  await page.keyboard.press("u");
  await expect(rows(page).first()).toHaveClass(/pending/);
  await expect(rows(page).first()).toContainText("leave");

  await page.getByRole("button", { name: /^Accepted/ }).click();
  await expect(rows(page)).toHaveCount(0);
  await page.getByRole("button", { name: /^All/ }).click();
  await page.keyboard.press("/");
  await page.getByRole("searchbox").fill("through");
  await page.getByRole("searchbox").press("Enter");
  await expect(rows(page).nth(1)).toHaveAttribute("aria-selected", "true");
});

test("several fixed tracks come in one archive", async ({ page }, info) => {
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv", "E02.mkv": "typos.mkv" });
  await useServer(page, llm.url);
  await open(page, show, 2);
  await page.getByRole("button", { name: "Scan 2 files" }).click();
  // The same fix in both files is one row, for both.
  await expect(rows(page)).toHaveCount(2);
  await expect(rows(page).first()).toContainText("×2");
  await page.keyboard.press("Enter");
  await expect(rows(page)).toHaveCount(4);
  await page.keyboard.press("Enter");
  await page.keyboard.press("a");
  await page.keyboard.press("a");
  const saving = page.waitForEvent("download");
  await page.getByRole("button", { name: "Download fixes" }).click();
  const path = info.outputPath("fixes.zip");
  await (await saving).saveAs(path);
  const read = "import sys, zipfile; z = zipfile.ZipFile(sys.argv[1]);";
  const python = (code: string) =>
    execFileSync("python3", ["-I", "-c", read + code, path], { encoding: "latin1" });
  expect(python("print(z.testzip(), *sorted(z.namelist()))").trim()).toBe(
    "None E01.track0.ass E02.track0.ass mkvmerge.txt",
  );
  expect(python("sys.stdout.buffer.write(z.read('E02.track0.ass'))")).toBe(fixed);
});

test("a cancelled scan ends, its calls with it", async ({ page }, info) => {
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" });
  llm.hold = new Promise(() => {});
  await useServer(page, llm.url);
  await open(page, show, 1);
  await page.getByRole("button", { name: "Scan" }).click();
  await expect.poll(() => llm.chats).toBe(1);
  await page.getByRole("button", { name: "Cancel" }).click();
  await expect(page.getByRole("button", { name: "Scan" })).toBeVisible();
  await expect(page.getByRole("contentinfo")).toContainText("cancelled");
});

test("a busy server is waited for and asked again", async ({ page }, info) => {
  const show = folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" });
  llm.busy = 1;
  await useServer(page, llm.url);
  await open(page, show, 1);
  await page.getByRole("button", { name: "Scan" }).click();
  await expect(page.getByRole("contentinfo")).toContainText("HTTP 429, asking again in 2s");
  await expect(rows(page)).toHaveCount(2);
  expect(llm.chats).toBe(2);
});

test("a server that refuses pages is said to", async ({ page }, info) => {
  llm.open = false;
  await useServer(page, llm.url);
  await open(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
  await page.getByRole("button", { name: "Scan" }).click();
  await expect(page.getByRole("contentinfo")).toContainText("does not allow requests from");
});

test("Claude is asked by its own API", async ({ page, context }, info) => {
  const asked: { headers: Record<string, string>; body: Record<string, unknown> }[] = [];
  const allow = { "access-control-allow-origin": "*", "access-control-allow-headers": "*" };
  await context.route("https://api.anthropic.com/**", async (route) => {
    const request = route.request();
    if (request.method() === "OPTIONS") return route.fulfill({ status: 204, headers: allow });
    if (request.url().includes("/models")) {
      const data = [{ id: "claude-opus-5-6", max_input_tokens: 1_000_000 }];
      return route.fulfill({ headers: allow, json: { data } });
    }
    const body = request.postDataJSON();
    asked.push({ headers: await request.allHeaders(), body });
    const text = reply(body.messages[0].content);
    const events = [
      { type: "message_start", message: { usage: { input_tokens: 900, output_tokens: 1 } } },
      { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } },
      { type: "content_block_delta", index: 0, delta: { type: "text_delta", text } },
      { type: "content_block_stop", index: 0 },
      { type: "message_delta", delta: { stop_reason: "end_turn" }, usage: { output_tokens: 40 } },
      { type: "message_stop" },
    ];
    const stream = events.map((e) => `event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`).join("");
    await route.fulfill({ headers: { ...allow, "content-type": "text/event-stream" }, body: stream });
  });
  await page.getByRole("button", { name: "Settings" }).click();
  await page.getByLabel("API key").fill("sk-ant-test");
  await page.getByRole("button", { name: "Save" }).click();
  await open(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
  await page.getByRole("button", { name: "Scan" }).click();
  await expect(rows(page)).toHaveCount(2);
  expect(asked[0].headers["x-api-key"]).toBe("sk-ant-test");
  expect(asked[0].headers["anthropic-dangerous-direct-browser-access"]).toBe("true");
  expect(asked[0].body).toMatchObject({ model: "claude-opus-5-6", max_tokens: 32_000 });
  // Not every model takes an effort, and those that do have one of their own.
  expect(asked[0].body).not.toHaveProperty("output_config");
});

for (const openFirst of [true, false]) {
  test(`records go to the program and back, the folder opened ${openFirst ? "first" : "after"}`, async ({ page }, info) => {
    const home = info.outputPath("home");
    mkdirSync(home, { recursive: true });
    const show = folder(info.outputPath("videos"), "Show", { "E01.mkv": "typos.mkv" });
    const run = (...args: string[]) =>
      execFileSync(program, args, {
        encoding: "utf8",
        env: { PATH: process.env.PATH, HOME: home, SUBCHECK_DB: join(home, "own.db") },
      });
    run("scan", "--no-asr", "--llm-cmd", fakeLlm, show);
    run("export", join(home, "out.db"));

    const take = async (path: string) => {
      await page.getByRole("button", { name: "Records", exact: true }).click();
      await page.locator("#import").setInputFiles(path);
    };
    // The folder opened here is the one scanned there, whichever comes first.
    if (openFirst) await open(page, show, 1);
    await take(join(home, "out.db"));
    await expect(page.getByRole("status")).toContainText("Imported 1 file: 2 new findings");
    await expect(rows(page)).toHaveCount(2);
    if (!openFirst) await open(page, show, 1);
    await expect(page.getByText("not open")).toHaveCount(0);
    await page.keyboard.press("a");
    await expect(rows(page).first()).toHaveClass(/accepted/);
    await page.getByRole("button", { name: "Records", exact: true }).click();
    const saving = page.waitForEvent("download");
    await page.getByRole("button", { name: "Export" }).click();
    const back = join(home, "back.db");
    await (await saving).saveAs(back);

    run("import", back);
    const listed = run("list", "--accepted");
    expect(listed).toContain("before");
    expect(listed).not.toContain("through");

    // What is no database leaves the records as they are.
    const junk = join(home, "junk.db");
    writeFileSync(junk, "not a database");
    await take(junk);
    await expect(page.locator("footer .failed")).toBeVisible();
    await expect(rows(page)).toHaveCount(2);
  });
}

test("erasing leaves nothing", async ({ page }, info) => {
  await useServer(page, llm.url);
  await open(page, folder(info.outputPath(), "Show", { "E01.mkv": "typos.mkv" }), 1);
  await page.getByRole("button", { name: "Scan" }).click();
  await expect(rows(page)).toHaveCount(2);
  await page.getByRole("button", { name: "Records", exact: true }).click();
  await page.getByRole("button", { name: "Erase everything" }).click();
  await page.getByRole("button", { name: "Erase it all" }).click();
  await expect(rows(page)).toHaveCount(0);
  await visit(page);
  await expect(page.getByText("Proofread the subtitles")).toBeVisible();
  expect(await page.evaluate(() => localStorage.length)).toBe(0);
});

test("a second tab says that the first has the database", async ({ context }) => {
  const second = await context.newPage();
  await second.goto("/");
  await expect(second.getByRole("alert")).toContainText("open in another tab");
});

test("a picked folder is offered again on the next visit", async ({ page, browserName }) => {
  test.skip(browserName !== "chromium", "only Chrome and Edge let a page keep a folder");
  // The browser's own box cannot be driven: a folder of the page's private storage is given in its
  // place, which is the same kind of thing.
  const pick = async (bytes: number[]) => {
    const root = await navigator.storage.getDirectory();
    const show = await root.getDirectoryHandle("Show", { create: true });
    const file = await show.getFileHandle("E01.mkv", { create: true });
    const out = await file.createWritable();
    await out.write(new Uint8Array(bytes));
    await out.close();
    Object.assign(window, { showDirectoryPicker: async () => show });
  };
  await page.evaluate(pick, [...fixture("typos.mkv")]);
  await page.getByRole("button", { name: "Open folder" }).click();
  await expect(page.getByRole("status")).toHaveText("1 file is open.");
  await visit(page);
  await page.getByRole("button", { name: "Open Show again" }).click();
  await expect(page.getByRole("status")).toHaveText("1 file is open.");
  await useServer(page, llm.url);
  await page.getByRole("button", { name: "Scan" }).click();
  await expect(rows(page)).toHaveCount(2);
});

test("lists a server's models", async ({ page }) => {
  await page.getByRole("button", { name: "Settings" }).click();
  await page.getByLabel("LLM").selectOption("Another server");
  await page.getByLabel("Address").fill(llm.url);
  await page.getByRole("button", { name: "List its models" }).click();
  await expect(page.getByRole("dialog").getByRole("status")).toContainText("1 model");
  await expect(page.locator("#models option")).toHaveAttribute("value", "fake");
});
