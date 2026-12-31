import { randomUUID } from "node:crypto";
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { test as base, type Download, expect, type Locator, type Page } from "@playwright/test";

/** Where a run over the site that counts which lines run leaves the counts (dev/check-web.sh). */
const counts = process.env.SUBCHECK_WEB_COUNTS;

/** Keeps what the page and its worker counted, which goes when the page is left. */
async function keepCounts(page: Page) {
  // A page not opened yet, or one of a test's own server, has none.
  if (!counts || !page.url().startsWith(base.info().project.use.baseURL!)) return;
  // The Rust's counts cover only what is compiled to WebAssembly, so the JavaScript has counters of
  // its own (js-coverage.mjs).
  const take = async (from: { evaluate<R>(script: string): Promise<R> }, name: string) => {
    const module = `import("/${name}.js")`;
    // A test can end before the WebAssembly is there, which has the counts. `default` gives what the
    // start script began, and begins nothing beside it.
    const ready = () => from.evaluate<boolean>(`${module}.then((m) => m.default()).then(() => true)`);
    await expect.poll(ready, `the ${name}'s WebAssembly is ready, for its counts`).toBe(true);
    const [rust, js] = await from.evaluate<[string, string]>(
      `${module}.then((m) => [m.coverage().toBase64(), JSON.stringify(globalThis.__coverage__)])`,
    );
    writeFileSync(join(counts, `${randomUUID()}.profraw`), Buffer.from(rust, "base64"));
    writeFileSync(join(counts, `${randomUUID()}.json`), js);
  };
  // The page first, which starts the worker.
  await take(page, "page");
  await Promise.all(page.workers().map((worker) => take(worker, "worker")));
}

export const test = base.extend({
  context: async ({ context }, use) => {
    await use(context);
    for (const page of context.pages()) await keepCounts(page);
  },
});

const fixtures = fileURLToPath(new URL("../../../core/tests/fixtures/", import.meta.url));

/** The program itself, which `cargo build` left. */
export const program = fileURLToPath(new URL("../../../target/debug/subcheck", import.meta.url));

/** The stand-in LLM of the program's own tests. */
export const fakeLlm = fileURLToPath(new URL("../../../core/tests/fake-llm.sh", import.meta.url));

export const fixture = (name: string) => readFileSync(join(fixtures, name));

/** The bytes mkvextract has for a fixture's track. */
export const expected = (name: string) => readFileSync(join(fixtures, "expected", name));

/** `<under>/<folder>/` with copies of fixtures: a name here to the fixture it is. */
export function folder(under: string, name: string, files: Record<string, string>): string {
  for (const [to, from] of Object.entries(files)) {
    const path = join(under, name, to);
    mkdirSync(dirname(path), { recursive: true });
    copyFileSync(join(fixtures, from), path);
  }
  return join(under, name);
}

/**
 * The typos the fixtures plant, corrected in subcheck's reply format, as fake-llm.sh does, but for a
 * line that has `misses`.
 */
export function reply(prompt: string, misses?: string): string {
  const fixes: string[] = [];
  for (const [, id, text] of prompt.matchAll(/^L(\d+) \[[^\]]*\] \([^)]*\) (.*)$/gm)) {
    const fixed = text.replaceAll("befor ", "before ").replaceAll("trough", "through");
    if (misses && text.includes(misses)) continue;
    if (fixed !== text) fixes.push(`L${id}\t${fixed}\tplanted typo`);
  }
  return fixes.join("\n") || "NONE";
}

/** An LLM server of one's own, on a port of its own. */
export class FakeServer {
  chats = 0;
  /** Requests are held until it is let go. */
  hold: Promise<void> = Promise.resolve();
  /** Whether it allows a page's requests. */
  open = true;
  /** How many chats it turns away yet, as busy, for two seconds each. */
  busy = 0;
  /** Whether it refuses every chat, as one it cannot answer. */
  broken = false;
  /** Whether it corrects the typos, or finds nothing wrong. */
  corrects = true;
  /** A typo it does not see. */
  misses?: string;
  models = ["fake"];
  private constructor(private readonly server: Server) {}

  static async start(): Promise<FakeServer> {
    const server = createServer();
    const fake = new FakeServer(server);
    server.on("request", async (request, response) => {
      const allow = fake.open
        ? { "access-control-allow-origin": "*", "access-control-allow-headers": "*" }
        : {};
      if (request.method === "OPTIONS") return void response.writeHead(204, allow).end();
      let body = "";
      for await (const part of request) body += part;
      const answer = (json: unknown) =>
        response
          .writeHead(200, { ...allow, "content-type": "application/json" })
          .end(JSON.stringify(json));
      if (request.url === "/v1/models") return answer({ data: fake.models.map((id) => ({ id })) });
      if (request.url !== "/v1/chat/completions") {
        return void response.writeHead(404, allow).end();
      }
      fake.chats += 1;
      if (fake.busy > 0) {
        fake.busy -= 1;
        const wait = { "retry-after": "2", "access-control-expose-headers": "retry-after" };
        return void response.writeHead(429, { ...allow, ...wait }).end("{}");
      }
      if (fake.broken) {
        const error = { message: "no such model" };
        return void response.writeHead(400, allow).end(JSON.stringify({ error }));
      }
      await fake.hold;
      const messages: { content: string }[] = JSON.parse(body).messages;
      const content = fake.corrects ? reply(messages.map((m) => m.content).join("\n"), fake.misses) : "NONE";
      answer({
        choices: [{ message: { role: "assistant", content }, finish_reason: "stop" }],
        usage: { prompt_tokens: 900, completion_tokens: 40 },
      });
    });
    await new Promise<void>((done) => server.listen(0, "127.0.0.1", done));
    return fake;
  }

  get url() {
    return `http://127.0.0.1:${(this.server.address() as AddressInfo).port}/v1`;
  }

  stop() {
    this.server.closeAllConnections();
    this.server.close();
  }
}

/** The button of the dropdown `label`, whose name goes on with what is chosen. */
export const dropdown = (page: Page, label: string) =>
  page.getByRole("button", { name: new RegExp(`^${label} `) });

/** The list of the dropdown `label`, while it is open. */
export const listOf = (page: Page, label: string) =>
  page.getByRole("listbox", { name: label, exact: true });

/** Picks `option` in the dropdown `label`. */
export async function pick(page: Page, label: string, option: string) {
  await dropdown(page, label).click();
  await listOf(page, label).getByRole("option", { name: option, exact: true }).click();
  await expect(dropdown(page, label)).toHaveAccessibleName(`${label} ${option}`);
}

/** Has the page use the server at `url`. */
export async function useServer(page: Page, url: string) {
  await page.getByRole("button", { name: "Settings" }).click();
  await pick(page, "LLM", "Another server");
  await page.getByLabel("Address").fill(url);
  await saveSettings(page);
}

/** Submits Settings and waits for the save to finish. */
export async function saveSettings(page: Page) {
  const dialog = page.getByRole("dialog", { name: "Settings", exact: true });
  await dialog.getByRole("button", { name: "Save", exact: true }).click();
  await expect(dialog).toHaveCount(0);
}

/** Opens the page, and waits for the worker behind it. */
export async function visit(page: Page) {
  await keepCounts(page);
  await page.goto("/");
  await expect(opener(page)).toBeEnabled();
}

/** The button that opens the menu of ways to open files. */
export const opener = (page: Page) => page.getByRole("button", { name: "Open…", exact: true });

/** Chooses `entry` in the menu of the button Open…. */
export async function choose(page: Page, entry: string) {
  await opener(page).click();
  await page.getByRole("menuitem", { name: entry, exact: true }).click();
}

export async function open(page: Page, path: string, files: number) {
  await page.locator("#folder").setInputFiles(path);
  await expect(page.getByRole("status")).toHaveText(
    files === 1 ? "1 file is open." : `${files} files are open.`,
  );
}

/** Opens the folder at `path`, scans it and waits until that is done. */
export async function scanned(page: Page, path: string, files: number, found: number) {
  await open(page, path, files);
  await page.getByRole("button", { name: /^Scan/ }).click();
  await expect(rows(page)).toHaveCount(found);
  await expect(page.getByRole("button", { name: /^Scan/ })).toBeVisible();
}

export const rows = (page: Page) =>
  page.getByRole("listbox", { name: "Findings" }).getByRole("option");

/** A part of the sidebar, whose entries are its buttons. */
export const side = (page: Page, part: "Reviews" | "Show" | "Episodes") =>
  page.getByRole("navigation", { name: "Sidebar" }).getByRole("group", { name: part, exact: true });

/** The sidebar's entry of the episode `label`. */
export const episode = (page: Page, label: string) =>
  side(page, "Episodes").getByRole("button", { name: new RegExp(`^${label} `) });

/** The sidebar's entry of the review `name`, however much of it is to review. */
export const review = (page: Page, name: string) =>
  side(page, "Reviews").getByRole("button", { name: new RegExp(`^${name}(,|$)`) });

/** The contrast of an element's text with what is behind it, or with another element's text. */
export async function contrast(words: Locator, others?: Locator): Promise<number> {
  /** The relative luminance of its text, and of its background, as they come out on the screen. */
  const lights = (of: Locator) =>
    of.evaluate((element) => {
      const canvas = document.createElement("canvas");
      canvas.width = canvas.height = 1;
      const pixel = canvas.getContext("2d")!;
      const light = () => {
        const parts = [...pixel.getImageData(0, 0, 1, 1).data].map((part) => {
          const c = part / 255;
          return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
        });
        return 0.2126 * parts[0] + 0.7152 * parts[1] + 0.0722 * parts[2];
      };
      const paint = (colour: string) => {
        pixel.fillStyle = colour;
        pixel.fillRect(0, 0, 1, 1);
      };
      // A tint lets through what is behind it, and a faded element what is behind its text.
      const grounds: string[] = [];
      let opacity = 1;
      for (let at: Element | null = element; at; at = at.parentElement) {
        const style = getComputedStyle(at);
        grounds.unshift(style.backgroundColor);
        opacity *= Number(style.opacity);
      }
      grounds.forEach(paint);
      const ground = light();
      pixel.globalAlpha = opacity;
      paint(getComputedStyle(element).color);
      return { ink: light(), ground };
    });
  const { ink, ground } = await lights(words);
  const other = others ? (await lights(others)).ink : ground;
  return (Math.max(ink, other) + 0.05) / (Math.min(ink, other) + 0.05);
}

export async function bytes(download: Download): Promise<Buffer> {
  return readFileSync(await download.path());
}

/** The palettes' names in the style sheet, and what Settings calls them. */
export const palettes = {
  default: "Default",
  deuteran: "Deuteranomaly/deuteranopia",
  protan: "Protanomaly/protanopia",
  tritan: "Tritanomaly/tritanopia",
  monochrome: "Little or no color vision",
};

/**
 * What the states' colors have at the least on a selected row's tint, by palette. Some of the Qt app's
 * own fall short of 4.5 there, and the page keeps to them.
 */
export const leastOnTint: Record<
  string,
  { review?: number; accepted?: number; rejected?: number; mixed?: number }
> = {
  "default light": { accepted: 3.8, rejected: 4.2, mixed: 3.7 },
  "deuteran light": { accepted: 3.9, rejected: 4, mixed: 4.1 },
  "protan light": { accepted: 4, rejected: 4, mixed: 4 },
  "tritan light": { accepted: 4.1, rejected: 4, mixed: 4 },
  "monochrome light": { rejected: 4.1, mixed: 3.8 },
  "tritan dark": { rejected: 4.4, mixed: 3.9 },
  "monochrome dark": { mixed: 4.4 },
};

/** What each of `parts` has at the least in every palette, light and dark: 4.5, or its own floor. */
export async function readable(page: Page, parts: [Locator, (at: string) => number | undefined][]) {
  for (const colorScheme of ["light", "dark"] as const) {
    await page.emulateMedia({ colorScheme });
    for (const key of Object.keys(palettes)) {
      await page.locator("html").evaluate((root, to) => root.setAttribute("data-palette", to), key);
      const at = `${key} ${colorScheme}`;
      for (const [part, floor] of parts) {
        expect(await contrast(part), `${at} ${part}`).toBeGreaterThanOrEqual(floor(at) ?? 4.5);
      }
    }
  }
}

/** Imports the file `records` into the page. */
export async function import_(page: Page, records: string) {
  await page.getByRole("button", { name: "Records", exact: true }).click();
  await page.locator("#import").setInputFiles(records);
}
