// Records for the page to import, with what its own scans do not make or a test wants its own way: the
// program scans fixtures into a store of the test's own, and exports it.
import { execFileSync } from "node:child_process";
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import type { TestInfo } from "@playwright/test";
import { fakeLlm, folder, program } from "./helpers.js";

/**
 * The records of a scan of Show/, in a folder of the test's called `name`. Its `files` are a name there
 * to the fixture it is.
 */
function scannedRecords(info: TestInfo, name: string, files: Record<string, string>): string {
  const home = info.outputPath(name);
  mkdirSync(home, { recursive: true });
  const show = folder(home, "Show", files);
  const run = (...args: string[]) =>
    execFileSync(program, args, {
      // Its log is for when it fails, which is thrown with it.
      stdio: "pipe",
      env: {
        PATH: process.env.PATH,
        HOME: home,
        SUBCHECK_DB: join(home, "own.db"),
        XDG_CONFIG_HOME: home,
        XDG_RUNTIME_DIR: home,
        XDG_STATE_HOME: home,
      },
    });
  run("scan", "--no-asr", "--llm-cmd", fakeLlm, show);
  const records = join(home, "records.db");
  run("export", records);
  return records;
}

/** Has `code` change the records through `db`, with `args` as `given`. */
function change(records: string, code: string, ...args: string[]) {
  const around = `import sqlite3, sys
db = sqlite3.connect(sys.argv[1])
given = sys.argv[2:]
${code}
db.commit()`;
  execFileSync("python3", ["-I", "-c", around, records, ...args]);
}

/** Records with timing.mkv's two timing findings: "Dialogue a frame late" and "Signs a frame late". */
export function timingRecords(info: TestInfo): string {
  return scannedRecords(info, "timing", { "E01.mkv": "timing.mkv" });
}

/** Records with typos.mkv's two typos in each of two episodes: two rows, each of 2 places. */
export function repeatedTypoRecords(info: TestInfo): string {
  return scannedRecords(info, "repeated", { "E01.mkv": "typos.mkv", "E02.mkv": "typos.mkv" });
}

/** The two of timing.mkv in two episodes, the second's "Dialogue a frame late" being two frames late. */
export function unlikeTimingRecords(info: TestInfo): string {
  const records = scannedRecords(info, "unlike", { "E01.mkv": "timing.mkv", "E02.mkv": "timing.mkv" });
  change(
    records,
    `db.execute("""UPDATE findings SET timing = json_set(timing, '$.stretches[0].frames', 2)
  WHERE path LIKE '%/E02.mkv' AND json_extract(timing, '$.track') = 2""")`,
  );
  return records;
}

/**
 * The same two episodes, the second's "Dialogue a frame late" being in sync for its first two minutes,
 * and one of its lines left where it is.
 */
export function partTimingRecords(info: TestInfo): string {
  const records = scannedRecords(info, "part", { "E01.mkv": "timing.mkv", "E02.mkv": "timing.mkv" });
  change(
    records,
    `import json
where = "path LIKE '%/E02.mkv' AND json_extract(timing, '$.track') = 2"
timing = json.loads(db.execute(f"SELECT timing FROM findings WHERE {where}").fetchone()[0])
late = timing["stretches"][0]
timing["stretches"] = [{**late, "frames": 0, "to_ms": 120000}, {**late, "from_ms": 120000}]
timing["unshifted"] = [late["last"]]
db.execute(f"UPDATE findings SET timing = ? WHERE {where}", [json.dumps(timing)])`,
  );
  return records;
}

/** The two of timing.mkv, with "Dialogue a frame late" being called `name`. */
export function namedTrackRecords(info: TestInfo, name: string): string {
  const records = scannedRecords(info, "named", { "E01.mkv": "timing.mkv" });
  change(
    records,
    `db.execute("UPDATE checks SET tracks = replace(tracks, 'Dialogue a frame late', ?)", given)`,
    name,
  );
  return records;
}

/** Records with `count` typos of one file, each in a row of its own. */
export function manyRecords(info: TestInfo, count: number): string {
  const records = scannedRecords(info, "many", { "E01.mkv": "typos.mkv" });
  change(
    records,
    `for n in range(int(given[0])):
    db.execute("""INSERT INTO findings("check", path, style, original, suggestion, reason, source, occurrences, "before", "after")
  SELECT "check", path, style, ?, ?, reason, source, occurrences, "before", "after"
  FROM findings WHERE id = 1""", [f"Line {n} was befor it.", f"Line {n} was before it."])
db.execute("DELETE FROM findings WHERE id <= 2")`,
    String(count),
  );
  return records;
}

/** Records with typos.mkv's first typo alone, as in a film: over an hour in, and there once more. */
export function lateRecords(info: TestInfo): string {
  const records = scannedRecords(info, "late", { "E01.mkv": "typos.mkv" });
  change(
    records,
    `db.execute("DELETE FROM findings WHERE id > 1")
db.execute("UPDATE findings SET occurrences = ?", given)`,
    JSON.stringify([3_725_000, 3_730_000].map((at) => ({ track: 0, start_ms: at, end_ms: at + 1000 }))),
  );
  return records;
}

/**
 * Records with a retime finding, as from a computer, where a model hears when a line is spoken: of
 * three lines one is flagged to be looked at.
 */
export function retimeRecords(info: TestInfo): string {
  const records = scannedRecords(info, "retime", { "E01.mkv": "srt.mkv" });
  const cue = (block: number, raw: string, old: [number, number], new_: [number, number]) => ({
    block,
    raw,
    before_ns: old.map((ms) => ms * 1_000_000),
    after_ns: new_.map((ms) => ms * 1_000_000),
    old_start_ms: old[0],
    old_end_ms: old[1],
    new_start_ms: new_[0],
    new_end_ms: new_[1],
    class: "VadConfirmed",
    move_ms: new_[0] - old[0],
  });
  const fix = {
    track: 0,
    kind: "srt",
    block_count: 3,
    audio_track: 1,
    audio_name: "English",
    audio_language: "eng",
    lead_ms: 150,
    summary: {
      total_cues: 3,
      total_words: 12,
      matched_words: 11,
      word_match_pct: 91,
      has_vad: true,
      median_move_ms: 400,
      p90_move_ms: 500,
      max_move_ms: 500,
      vad_confirmed: 2,
      word_only: 1,
      gap_filled: 0,
      shifted: 0,
      sound: 0,
      flagged: 1,
    },
    cues: [
      cue(0, "First line.", [1000, 2500], [1400, 2900]),
      {
        ...cue(1, "Second line.", [4000, 5500], [4500, 6000]),
        class: "WordOnly",
        flags: ["LowConfWordOnly"],
        text_preview: "Second line.",
      },
      cue(2, "Third line.", [8000, 9000], [8400, 9400]),
    ],
    flagged_order: [1],
  };
  change(
    records,
    `check = db.execute("""INSERT INTO checks(scan, path, kind, size, mtime, backend, langs, version, lines, tracks, at)
  SELECT scan, path, 'asr', size, mtime, backend, langs, version, lines, tracks, at
  FROM checks WHERE kind = 'llm'""").lastrowid
db.execute("""INSERT INTO findings("check", path, style, original, suggestion, reason, source, occurrences, "before", "after", retime)
  SELECT id, path, '', ?, ?, ?, 'asr', ?, '[]', '[]', ? FROM checks WHERE id = ?""", [*given, check])`,
    "ASR retime: median 400 ms / p90 500 ms / max 500 ms (3 cues)",
    "retime 3 cues to speech onsets (91% word match, VAD)",
    "91% word match (11/12 words), VAD, 1 flagged; audio track 1 English",
    JSON.stringify([{ track: 0, start_ms: 4000, end_ms: 5500 }]),
    JSON.stringify(fix),
  );
  return records;
}

/** Records with one typo: `line`, and what it is corrected to. */
export function typoRecords(info: TestInfo, line: string, corrected: string): string {
  const records = scannedRecords(info, "typo", { "E01.mkv": "typos.mkv" });
  change(
    records,
    `db.execute("DELETE FROM findings WHERE id > 1")
db.execute("UPDATE findings SET original = ?, suggestion = ?", given)`,
    line,
    corrected,
  );
  return records;
}

/** Records with typos.mkv's two typos, the first with no reason. */
export function unreasonedRecords(info: TestInfo): string {
  const records = scannedRecords(info, "unreasoned", { "E01.mkv": "typos.mkv" });
  change(records, `db.execute("UPDATE findings SET reason = '' WHERE id = 1")`);
  return records;
}

/**
 * Records with typos.mkv's first typo fixed in its file already, and that file's folder, which is to be
 * open for the row to say so.
 */
export function appliedRecords(info: TestInfo): { records: string; show: string } {
  const records = scannedRecords(info, "applied", { "E01.mkv": "typos.mkv" });
  change(
    records,
    `db.execute("""INSERT INTO decisions(finding, state, at)
  SELECT 1, 'accepted', at FROM checks LIMIT 1""")
db.execute("INSERT INTO applied(finding, at) SELECT 1, at FROM checks LIMIT 1")`,
  );
  return { records, show: info.outputPath("applied", "Show") };
}
