// The share of web/js/ that the browser tests reach, for dev/check-web.sh:
//
//   node js-coverage.mjs instrument <dist>             has the site built there count its lines
//   node js-coverage.mjs report <counts dir> <floor>   adds up what the tests kept, and fails under
//                                                      <floor> percent
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import coverage from "istanbul-lib-coverage";
import { createInstrumenter } from "istanbul-lib-instrument";

const js = fileURLToPath(new URL("../js/", import.meta.url));

/** Each script of web/js/: its path in the report, its text, that text made to count, and the counts
 * it starts from, all of them 0. */
function sources() {
  return readdirSync(js)
    .filter((name) => name.endsWith(".js"))
    .sort()
    .map((name) => {
      const instrumenter = createInstrumenter({
        esModules: true,
        coverageGlobalScope: "globalThis",
        // Else the scripts find their global with `new Function`, which the site's policy refuses.
        coverageGlobalScopeFunc: false,
      });
      const path = `web/js/${name}`;
      const text = readFileSync(join(js, name), "utf8");
      const counting = instrumenter.instrumentSync(text, path);
      return { path, text, counting, zero: instrumenter.lastFileCoverage() };
    });
}

function instrument(dist) {
  const scripts = readdirSync(dist, { recursive: true }).filter((name) => name.endsWith(".js"));
  // By their text, since wasm-bindgen's own scripts in there have the names of two of these.
  const built = scripts.map((name) => join(dist, name)).map((at) => [at, readFileSync(at, "utf8")]);
  const missing = [];
  for (const { path, text, counting } of sources()) {
    const copies = built.filter(([, copy]) => copy === text);
    if (copies.length === 0) missing.push(path);
    for (const [at] of copies) writeFileSync(at, counting);
  }
  if (missing.length > 0) {
    throw new Error(`${dist} has no copy of ${missing.join(", ")}, which would go uncounted`);
  }
}

function report(counts, floor) {
  const all = coverage.createCoverageMap();
  // First, so that a script no test loads is in the share too.
  for (const { zero } of sources()) all.addFileCoverage(zero);
  for (const name of readdirSync(counts).filter((name) => name.endsWith(".json"))) {
    all.merge(JSON.parse(readFileSync(join(counts, name), "utf8")));
  }
  const share = ({ covered, total }) =>
    `${covered} of ${total} lines, ${((covered * 100) / total).toFixed(2)}%`;
  for (const path of all.files()) {
    console.log(`${path}: ${share(all.fileCoverageFor(path).toSummary().lines)}`);
  }
  const { lines } = all.getCoverageSummary();
  if (lines.covered * 100 < floor * lines.total) {
    throw new Error(`the browser tests reach ${share(lines)} of web/js/, under the ${floor}% floor`);
  }
  console.log(`the browser tests reach ${share(lines)} of web/js/ (floor: ${floor}%)`);
}

const [command, ...rest] = process.argv.slice(2);
try {
  if (command === "instrument" && rest.length === 1) instrument(rest[0]);
  else if (command === "report" && rest.length === 2 && Number(rest[1]) > 0) {
    report(rest[0], Number(rest[1]));
  } else throw new Error("js-coverage.mjs takes instrument <dist>, or report <counts dir> <floor>");
} catch (error) {
  console.error(`error: ${error.message}`);
  process.exit(1);
}
