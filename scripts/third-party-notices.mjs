#!/usr/bin/env node
// Generates THIRD-PARTY-NOTICES.txt: the license texts of every third-party component that ends up in a distributed
// build of smurg (the `smurg` executable, the desktop app with its embedded interface, the relay Worker).
//
//   node scripts/third-party-notices.mjs           # write THIRD-PARTY-NOTICES.txt
//   node scripts/third-party-notices.mjs --check   # exit 1 when the committed file differs from a fresh generation
//
// Sources: `cargo metadata --locked` of the root workspace (roots smurg-cli, smurg-relay-worker) and of
// apps/desktop/src-tauri (root: its package), following normal and build dependencies on every platform; and
// `pnpm licenses list --prod` of @smurg/desktop-ui. Needs no network when the cargo registry and node_modules are
// populated. Plain Node 22, no dependencies.

import { execFileSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { delimiter, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const OUT = join(ROOT, "THIRD-PARTY-NOTICES.txt");
const COMMAND = "node scripts/third-party-notices.mjs";
const RUST_ROOTS = ["smurg-cli", "smurg-relay-worker"];
const SHELL_MANIFEST = "apps/desktop/src-tauri/Cargo.toml";
const UI_PACKAGE = "@smurg/desktop-ui";
// What a build links in besides crates. The `smurg` of the Linux .tar.gz is a static program (the target
// *-unknown-linux-musl): it carries musl libc, the copy that the Rust toolchain ships, and MIT asks that musl's
// notice travels with it. The text is musl's own COPYRIGHT file (https://git.musl-libc.org/cgit/musl/plain/COPYRIGHT).
const MUSL_COPYRIGHT = "scripts/notices/musl-COPYRIGHT.txt";

// Permissive (and, for MPL-2.0, file-level copyleft) SPDX ids. For these a crate without a license file is listed
// with its expression only: the standard text is well known.
const STANDARD = new Set([
  "MIT", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC", "Zlib", "Unicode-3.0", "MPL-2.0", "0BSD",
  "Unlicense", "BSL-1.0", "CC0-1.0",
]);
const COPYLEFT_FILE_LEVEL = new Set(["MPL-2.0"]);
// Further permissive SPDX ids that a person has reviewed and accepted (add an id here only on such a decision, with a
// comment naming the package and the reason). Unlike STANDARD, a package under one of these must ship the license
// text itself (the script refuses it otherwise), and it is listed in its own section of the output.
const REVIEWED = new Set([
  // webpki-roots (through rustls: Mozilla's list of root certificates as Rust data). The Community Data License
  // Agreement, Permissive, 2.0 is a permissive data license; it asks only that its text travels with the data.
  // Accepted by the project's owner on 2026-11-30.
  "CDLA-Permissive-2.0",
]);
const LICENSE_FILE = /^(licen[cs]e|copying|notice|unlicense|copyright)/i;

class Failure extends Error {}
const fail = (message) => {
  throw new Failure(message);
};

// ---------------------------------------------------------------------------------------------------------- tools

function childEnv() {
  // The node running this script first, then the repo-local pnpm (.tools), then the caller's PATH.
  const extra = [dirname(process.execPath), join(ROOT, ".tools", "node_modules", ".bin")];
  return { ...process.env, PATH: [...extra, process.env.PATH ?? ""].join(delimiter) };
}

function run(tool, args, what) {
  try {
    return execFileSync(tool, args, {
      cwd: ROOT,
      env: childEnv(),
      encoding: "utf8",
      maxBuffer: 1 << 30,
      stdio: ["ignore", "pipe", "pipe"],
    });
  } catch (error) {
    if (error.code === "ENOENT") fail(`${tool} is not on PATH (needed for ${what}); run \`source scripts/env.sh\` or install it.`);
    const stderr = String(error.stderr ?? "").trim().split("\n").slice(-3).join(" | ");
    fail(`\`${tool} ${args.join(" ")}\` failed (${what}): ${stderr || error.message}`);
  }
}

// --------------------------------------------------------------------------------------------------------- SPDX

// Parses an SPDX expression (AND binds tighter than OR; WITH attaches an exception; the old "A/B" means A OR B)
// and returns the ids of one acceptable choice, or null when no choice is acceptable.
function acceptableChoice(expression) {
  const tokens = expression.replace(/\//g, " OR ").match(/\(|\)|[^\s()]+/g) ?? [];
  let i = 0;
  const peek = () => tokens[i];
  // Each parse returns the list of alternatives; an alternative is the list of ids it requires.
  function primary() {
    const t = tokens[i++];
    if (t === undefined) throw new Error("unexpected end");
    if (t === "(") {
      const inner = or();
      if (tokens[i++] !== ")") throw new Error("missing )");
      return inner;
    }
    if (/^(AND|OR|WITH|\))$/i.test(t)) throw new Error(`unexpected ${t}`);
    let id = t.replace(/\+$/, "");
    if (/^WITH$/i.test(peek() ?? "")) {
      i++;
      if (tokens[i++] === undefined) throw new Error("missing exception");
    }
    return [[id]];
  }
  function and() {
    let left = primary();
    while (/^AND$/i.test(peek() ?? "")) {
      i++;
      const right = primary();
      left = left.flatMap((a) => right.map((b) => [...a, ...b]));
    }
    return left;
  }
  function or() {
    let left = and();
    while (/^OR$/i.test(peek() ?? "")) {
      i++;
      left = [...left, ...and()];
    }
    return left;
  }
  let alternatives;
  try {
    alternatives = or();
    if (i !== tokens.length) throw new Error("trailing tokens");
  } catch {
    return null;
  }
  // Prefer alternatives with standard ids only, then those without copyleft.
  const ok = alternatives.filter((ids) => ids.every((id) => STANDARD.has(id) || REVIEWED.has(id)));
  const cost = (ids) => ids.filter((id) => REVIEWED.has(id)).length * 2 + ids.filter((id) => COPYLEFT_FILE_LEVEL.has(id)).length;
  ok.sort((a, b) => cost(a) - cost(b));
  return ok[0] ?? null;
}

// -------------------------------------------------------------------------------------------------- license files

function normalize(text) {
  return text
    .replace(/^﻿/, "")
    .replace(/\r\n?/g, "\n")
    .split("\n")
    .map((line) => line.replace(/[ \t\f\v]+$/, ""))
    .join("\n")
    .replace(/^\n+/, "")
    .replace(/\n+$/, "");
}

function licenseFiles(dir, declaredFile) {
  const files = [];
  const names = readdirSync(dir).filter((name) => LICENSE_FILE.test(name)).sort();
  for (const name of names) {
    const path = join(dir, name);
    if (statSync(path).isFile()) files.push({ name, path });
  }
  if (declaredFile) {
    const path = resolve(dir, declaredFile);
    if (existsSync(path) && statSync(path).isFile() && !files.some((f) => f.path === path)) {
      files.push({ name: declaredFile.replace(/\\/g, "/"), path });
    }
  }
  return files
    .map(({ name, path }) => ({ name, text: normalize(readFileSync(path, "utf8")) }))
    .filter((f) => f.text.length > 0);
}

// ------------------------------------------------------------------------------------------------------ Rust

function cargoMetadata(extraArgs) {
  const out = run("cargo", ["metadata", "--format-version", "1", "--locked", ...extraArgs], "the Rust dependency graph");
  try {
    return JSON.parse(out);
  } catch {
    fail(`cargo metadata ${extraArgs.join(" ")} printed something that is not JSON.`);
  }
}

function reachable(metadata, rootIds) {
  const nodes = new Map(metadata.resolve.nodes.map((n) => [n.id, n]));
  const seen = new Set();
  const stack = [...rootIds];
  while (stack.length) {
    const id = stack.pop();
    if (seen.has(id)) continue;
    seen.add(id);
    for (const dep of nodes.get(id)?.deps ?? []) {
      if (dep.dep_kinds.some((k) => k.kind !== "dev")) stack.push(dep.pkg);
    }
  }
  return seen;
}

function rustPackages() {
  const root = cargoMetadata([]);
  const shell = cargoMetadata(["--manifest-path", SHELL_MANIFEST]);

  const byName = (metadata, name) => {
    const pkg = metadata.packages.find((p) => p.name === name && metadata.workspace_members.includes(p.id));
    if (!pkg) fail(`workspace package ${name} not found in cargo metadata.`);
    return pkg.id;
  };
  const shellRoot = shell.resolve.root ?? (shell.workspace_members.length === 1 ? shell.workspace_members[0] : null);
  if (!shellRoot) fail(`cannot tell the shell package from cargo metadata of ${SHELL_MANIFEST}.`);

  const found = new Map();
  for (const [metadata, roots] of [
    [root, RUST_ROOTS.map((name) => byName(root, name))],
    [shell, [shellRoot]],
  ]) {
    const packages = new Map(metadata.packages.map((p) => [p.id, p]));
    for (const id of reachable(metadata, roots)) {
      const p = packages.get(id);
      if (!p || p.source === null) continue; // the workspaces' own packages
      const key = `${p.name}@${p.version}@${p.source}`;
      if (found.has(key)) continue;
      found.set(key, {
        ecosystem: "rust",
        name: p.name,
        version: p.version,
        license: p.license ?? null,
        licenseFile: p.license_file ?? null,
        repository: p.repository ?? p.homepage ?? null,
        source: p.source.startsWith("registry+https://github.com/rust-lang/crates.io-index") ? null : p.source,
        files: licenseFiles(dirname(p.manifest_path), p.license_file),
      });
    }
  }
  return [...found.values()];
}

// ------------------------------------------------------------------------------------------------------- npm

function repositoryOf(manifest) {
  let repo = manifest.repository;
  if (repo && typeof repo === "object") repo = repo.url;
  if (typeof repo === "string" && repo) {
    repo = repo.replace(/^git\+/, "").replace(/^git:\/\//, "https://").replace(/\.git$/, "");
    if (/^[\w.-]+\/[\w.-]+$/.test(repo)) repo = `https://github.com/${repo}`;
    repo = repo.replace(/^github:/, "https://github.com/");
    return repo;
  }
  return typeof manifest.homepage === "string" ? manifest.homepage : null;
}

function npmPackages() {
  const out = run("pnpm", ["licenses", "list", "--prod", "--json", "--filter", UI_PACKAGE], "the npm dependency list");
  let json;
  try {
    json = JSON.parse(out);
  } catch {
    fail("pnpm licenses list printed something that is not JSON (are node_modules installed? run `pnpm install`).");
  }
  const found = new Map();
  for (const entries of Object.values(json)) {
    for (const entry of entries) {
      entry.versions.forEach((version, index) => {
        const dir = entry.paths[index];
        if (!dir || !existsSync(join(dir, "package.json"))) fail(`npm package ${entry.name} ${version} is not installed; run \`pnpm install\`.`);
        const manifest = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
        const key = `${entry.name}@${version}`;
        if (found.has(key)) return;
        let license = typeof manifest.license === "string" ? manifest.license : manifest.license?.type ?? null;
        if (!license && Array.isArray(manifest.licenses)) license = manifest.licenses.map((l) => l.type ?? l).join(" OR ");
        found.set(key, {
          ecosystem: "npm",
          name: entry.name,
          version,
          license: license ?? null,
          licenseFile: null,
          repository: repositoryOf(manifest),
          source: null,
          files: licenseFiles(dir, null),
        });
      });
    }
  }
  return [...found.values()];
}

// ---------------------------------------------------------------------------------------------------- output

function compareVersions(a, b) {
  const pa = a.split(/[.+-]/);
  const pb = b.split(/[.+-]/);
  for (let i = 0; i < Math.max(pa.length, pb.length); i++) {
    const x = pa[i] ?? "";
    const y = pb[i] ?? "";
    if (/^\d+$/.test(x) && /^\d+$/.test(y) && x !== y) return Number(x) - Number(y);
    if (x !== y) return x < y ? -1 : 1;
  }
  return 0;
}
const ECOSYSTEM_ORDER = { rust: 0, npm: 1 };
const byPackage = (a, b) =>
  ECOSYSTEM_ORDER[a.ecosystem] - ECOSYSTEM_ORDER[b.ecosystem] ||
  (a.name < b.name ? -1 : a.name > b.name ? 1 : 0) ||
  compareVersions(a.version, b.version) ||
  String(a.source ?? "").localeCompare(String(b.source ?? ""));
const label = (p) => `${p.ecosystem === "rust" ? "crate" : "npm"} ${p.name} ${p.version}`;

function generate() {
  const packages = [...rustPackages(), ...npmPackages()].sort(byPackage);

  const refused = [];
  const mpl = [];
  const noFile = [];
  const reviewed = [];
  for (const p of packages) {
    const expression = p.license;
    const choice = expression ? acceptableChoice(expression) : null;
    if (!choice) {
      const why = expression ? `license "${expression}"` : p.licenseFile ? `only a license file (${p.licenseFile})` : "no license";
      refused.push(`${label(p)}: ${why}`);
      continue;
    }
    if (choice.some((id) => REVIEWED.has(id))) {
      if (p.files.length === 0) {
        refused.push(`${label(p)}: license "${expression}" is accepted only with its text in the package, and it ships none`);
        continue;
      }
      reviewed.push(p);
    }
    if (choice.some((id) => COPYLEFT_FILE_LEVEL.has(id))) mpl.push(p);
    if (p.files.length === 0) noFile.push(p);
  }
  if (refused.length) {
    fail(
      `${refused.length} package(s) have no accepted license (${[...STANDARD, ...REVIEWED].join(", ")}); a person has to decide on them:\n  ` +
        refused.join("\n  "),
    );
  }

  // De-duplicate identical texts: one section per distinct text, headed by its users.
  const texts = new Map();
  for (const p of packages) {
    for (const f of p.files) {
      if (!texts.has(f.text)) texts.set(f.text, []);
      texts.get(f.text).push(`${label(p)} (${f.name})`);
    }
  }
  const sections = [...texts.entries()]
    .map(([text, users]) => ({ text, users }))
    .sort((a, b) => (a.users[0] < b.users[0] ? -1 : a.users[0] > b.users[0] ? 1 : 0));
  const textNumber = new Map(sections.map((s, i) => [s.text, i + 1]));

  const version = JSON.parse(readFileSync(join(ROOT, "package.json"), "utf8")).version;
  const rustCount = packages.filter((p) => p.ecosystem === "rust").length;
  const npmCount = packages.length - rustCount;
  const rule = "=".repeat(100);
  const lines = [];
  lines.push(`smurg ${version}: third-party notices`);
  lines.push("");
  lines.push("The third-party components built into distributed smurg binaries, with their licenses: the Rust crates of the");
  lines.push("`smurg` executable (smurg-cli), the relay Worker (smurg-relay-worker) and the desktop app (apps/desktop/src-tauri),");
  lines.push("on every platform at once (normal and build dependencies, not dev-dependencies), and the npm packages of the");
  lines.push("interface the desktop app embeds (the production dependencies of apps/desktop/ui). smurg itself is MIT-licensed");
  lines.push("(see LICENSE and NOTICE).");
  lines.push("");
  lines.push(`Generated by \`${COMMAND}\` from Cargo.lock, apps/desktop/src-tauri/Cargo.lock and pnpm-lock.yaml;`);
  lines.push(`\`${COMMAND} --check\` fails when this file is out of date. Do not edit it by hand.`);
  lines.push("");
  lines.push(`Rust crates: ${rustCount}. npm packages: ${npmCount}. Distinct license texts: ${sections.length}.`);
  lines.push(`Packages without a license file: ${noFile.length}. Under MPL-2.0: ${mpl.length}. Under other licenses: ${reviewed.length}.`);
  lines.push("");
  lines.push("Each package below lists its license expression, its repository and the license files it ships, as [n]: the");
  lines.push("number of the text in \"License texts\".");
  lines.push("");
  for (const [title, ecosystem] of [["Rust crates", "rust"], ["npm packages", "npm"]]) {
    lines.push(rule);
    lines.push(title);
    lines.push(rule);
    lines.push("");
    for (const p of packages.filter((x) => x.ecosystem === ecosystem)) {
      lines.push(`${p.name} ${p.version}`);
      lines.push(`  license: ${p.license ?? `see ${p.licenseFile}`}`);
      if (p.repository) lines.push(`  repository: ${p.repository}`);
      if (p.source) lines.push(`  source: ${p.source}`);
      lines.push(
        `  files: ${p.files.length ? p.files.map((f) => `${f.name} [${textNumber.get(f.text)}]`).join(", ") : "none in the package (see the end of this file)"}`,
      );
      lines.push("");
    }
  }
  lines.push(rule);
  lines.push("License texts");
  lines.push(rule);
  sections.forEach((section, index) => {
    lines.push("");
    lines.push(`---- [${index + 1}] ${"-".repeat(90)}`);
    lines.push("Used by:");
    for (const user of section.users) lines.push(`  ${user}`);
    lines.push("");
    lines.push(section.text);
  });
  lines.push("");
  lines.push(rule);
  lines.push("No license file in the package");
  lines.push(rule);
  lines.push("");
  lines.push("These packages ship no license file; their license is the standard text of the SPDX expression shown.");
  lines.push("");
  for (const p of noFile) lines.push(`  ${label(p)}: ${p.license}`);
  if (!noFile.length) lines.push("  (none)");
  lines.push("");
  lines.push(rule);
  lines.push("Under MPL-2.0 (file-level copyleft)");
  lines.push(rule);
  lines.push("");
  lines.push("These packages are used under MPL-2.0 (no other license in their expression applies, or none is offered).");
  lines.push("Their source files are available unmodified from the repositories listed above.");
  lines.push("");
  for (const p of mpl) lines.push(`  ${label(p)}: ${p.license}`);
  if (!mpl.length) lines.push("  (none)");
  lines.push("");
  lines.push(rule);
  lines.push("Under other permissive licenses");
  lines.push(rule);
  lines.push("");
  lines.push("These packages are used under a permissive license outside the usual MIT/Apache/BSD/ISC family; their full");
  lines.push("text is in \"License texts\" above.");
  lines.push("");
  for (const p of reviewed) lines.push(`  ${label(p)}: ${p.license}`);
  if (!reviewed.length) lines.push("  (none)");
  lines.push("");
  lines.push(rule);
  lines.push("Built in besides the packages above");
  lines.push(rule);
  lines.push("");
  lines.push("Every Rust program carries the Rust standard library (https://github.com/rust-lang/rust, MIT OR Apache-2.0).");
  lines.push("");
  lines.push("The `smurg` executable of the Linux .tar.gz files is a static program: it also carries musl libc");
  lines.push("(https://musl.libc.org), the copy that the Rust toolchain ships. musl's notice:");
  lines.push("");
  lines.push(normalize(readFileSync(join(ROOT, MUSL_COPYRIGHT), "utf8")));
  lines.push("");

  const content = lines.join("\n");
  return { content, rustCount, npmCount, texts: sections.length };
}

// ------------------------------------------------------------------------------------------------------ main

try {
  const check = process.argv.includes("--check");
  const unknown = process.argv.slice(2).filter((a) => a !== "--check");
  if (unknown.length) fail(`unknown argument(s) ${unknown.join(" ")}; usage: ${COMMAND} [--check]`);
  const { content, rustCount, npmCount, texts } = generate();
  const bytes = Buffer.byteLength(content, "utf8");
  if (check) {
    const current = existsSync(OUT) ? readFileSync(OUT, "utf8") : null;
    if (current !== content) {
      console.error(
        `THIRD-PARTY-NOTICES.txt is ${current === null ? "missing" : "out of date"}: the dependencies or their license files changed; run \`${COMMAND}\` and commit the result.`,
      );
      process.exit(1);
    }
    console.log(`THIRD-PARTY-NOTICES.txt is up to date (${rustCount} crates, ${npmCount} npm packages, ${texts} distinct texts).`);
  } else {
    writeFileSync(OUT, content);
    console.log(`THIRD-PARTY-NOTICES.txt: ${rustCount} crates, ${npmCount} npm packages, ${texts} distinct license texts, ${bytes} bytes.`);
  }
} catch (error) {
  if (error instanceof Failure) {
    console.error(`third-party-notices: ${error.message}`);
    process.exit(1);
  }
  throw error;
}
