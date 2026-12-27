// Hands out ../dist as a plain web server does, with the headers the README has a host send:
// `node serve.mjs [port]`. With SUBCHECK_WEB_COUNTS set it is ../dist-coverage, the site that counts
// which lines run (dev/check-web.sh).
import { createReadStream, readFileSync } from "node:fs";
import { stat } from "node:fs/promises";
import { createServer } from "node:http";
import { extname, join, normalize, sep } from "node:path";
import { fileURLToPath } from "node:url";

const dist = process.env.SUBCHECK_WEB_COUNTS ? "../dist-coverage" : "../dist";
const root = fileURLToPath(new URL(dist, import.meta.url));
// Read from there, so that the tests run under the very policy it gives.
const readme = readFileSync(new URL("../../README.md", import.meta.url), "utf8");
const policies = [...readme.matchAll(/^\s*Content-Security-Policy "(.*)"$/gm)];
if (policies.length !== 1) throw new Error("README.md does not give one Content-Security-Policy");
const policy = policies[0][1];
const types = {
  ".css": "text/css",
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript",
  ".svg": "image/svg+xml",
  ".wasm": "application/wasm",
};

createServer(async (request, response) => {
  const { pathname } = new URL(request.url, "http://localhost");
  const path = normalize(join(root, decodeURIComponent(pathname.replace(/\/$/, "/index.html"))));
  const file = path.startsWith(root + sep) && (await stat(path).catch(() => null));
  if (!file || !file.isFile()) {
    response.writeHead(404).end();
    return;
  }
  response.writeHead(200, {
    "cache-control": "no-cache",
    "content-security-policy": policy,
    "content-type": types[extname(path)] ?? "application/octet-stream",
  });
  createReadStream(path).pipe(response);
}).listen(Number(process.argv[2] ?? 4173), "127.0.0.1");
