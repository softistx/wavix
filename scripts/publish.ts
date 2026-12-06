#!/usr/bin/env bun
/**
 * Publishes every public package whose current version is not on
 * registry.npmjs.org yet, in dependency order, with `bun publish` (which
 * rewrites `workspace:*` into a real range). A version already on npm is
 * skipped, so a re-run resumes after a partial failure.
 *
 * Runs in CI only (`.github/workflows/publish.yml`) with `$NPM_TOKEN`, the org
 * secret. The token goes in a throwaway bunfig, never in `~/.npmrc` or on a
 * command line. This script never builds: run `bun run build` first.
 */

import { existsSync } from "node:fs";
import { mkdtemp, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { $ } from "bun";

const REGISTRY = "https://registry.npmjs.org/";
const ROOT = new URL("..", import.meta.url).pathname.replace(/\/$/, "");

export type Pkg = {
  name: string;
  version: string;
  dir: string;
  deps: Set<string>;
  files: string[];
};

export async function readPackages(root: string = ROOT): Promise<Pkg[]> {
  const pkgs: Pkg[] = [];
  for (const rel of [...new Bun.Glob("packages/*/package.json").scanSync(root)].sort()) {
    const m = await Bun.file(join(root, rel)).json();
    if (m.private) continue;
    const deps = new Set<string>();
    for (const field of ["dependencies", "peerDependencies"]) {
      for (const dep of Object.keys(m[field] ?? {})) {
        if (dep.startsWith("@softistx/")) deps.add(dep);
      }
    }
    const targets: string[] = [];
    const collect = (value: unknown): void => {
      if (typeof value === "string") targets.push(value);
      else if (value && typeof value === "object") {
        for (const v of Object.values(value)) collect(v);
      }
    };
    collect(m.exports);
    collect(m.main);
    collect(m.module);
    collect(m.types);
    collect(m.bin);
    pkgs.push({
      name: m.name,
      version: m.version,
      dir: join(root, rel.replace(/\/package\.json$/, "")),
      deps,
      files: targets,
    });
  }
  return pkgs;
}

/** Dependencies first, so a consumer is never on the registry before its dependency. */
export function inDependencyOrder(pkgs: Pkg[]): Pkg[] {
  const byName = new Map(pkgs.map((p) => [p.name, p]));
  const done = new Set<string>();
  const order: Pkg[] = [];
  while (order.length < pkgs.length) {
    const ready = pkgs.filter(
      (p) => !done.has(p.name) && [...p.deps].every((d) => !byName.has(d) || done.has(d)),
    );
    if (ready.length === 0) {
      const stuck = pkgs.filter((p) => !done.has(p.name)).map((p) => p.name);
      throw new Error(`dependency cycle between: ${stuck.join(", ")}`);
    }
    for (const p of ready) {
      order.push(p);
      done.add(p.name);
    }
  }
  return order;
}

function tokenOf(): string {
  const token = process.env["NPM_TOKEN"];
  if (!token) throw new Error("NPM_TOKEN is unset");
  return token;
}

/** Only a 404 means "never published"; any other failure throws. */
export async function isPublished(
  name: string,
  version: string,
  fetcher: typeof fetch = fetch,
): Promise<boolean> {
  const res = await fetcher(`${REGISTRY}${name.replace("/", "%2F")}`, {
    headers: { authorization: `Bearer ${tokenOf()}` },
  });
  if (res.status === 404) return false;
  if (!res.ok) {
    throw new Error(
      `${name}: npmjs answered ${res.status} (a 401 or 403 means the token lacks publish access to the @softistx scope)`,
    );
  }
  const doc = (await res.json().catch(() => null)) as {
    versions?: Record<string, unknown>;
  } | null;
  if (typeof doc?.versions !== "object" || doc.versions === null) {
    throw new Error(`${name}: npmjs answered an unreadable document`);
  }
  return doc.versions[version] !== undefined;
}

export function missingEntryPoints(pkg: Pkg): string[] {
  return pkg.files.filter((f) => !existsSync(join(pkg.dir, f)));
}

/** A 0.0.0 package was never versioned: refuse it rather than publish a placeholder. */
export function unversioned(pkgs: Pkg[]): Pkg[] {
  return pkgs.filter((p) => p.version === "0.0.0");
}

/** Changeset files waiting to be turned into a version (the README and config are not). */
export async function pendingChangesets(root: string = ROOT): Promise<string[]> {
  const dir = join(root, ".changeset");
  if (!existsSync(dir)) return [];
  return (await readdir(dir)).filter((f) => f.endsWith(".md") && f !== "README.md").sort();
}

export async function publishBlockers(pkgs: Pkg[], root: string = ROOT): Promise<string[]> {
  const problems = unversioned(pkgs).map(
    (p) => `${p.name} is at 0.0.0: run \`bunx changeset version\` and merge the Version PR first`,
  );
  const pending = await pendingChangesets(root);
  if (pending.length > 0) {
    problems.push(
      `${pending.length} changeset(s) are still pending (${pending.join(", ")}): merge the Version PR first`,
    );
  }
  return problems;
}

async function publishOne(pkg: Pkg): Promise<{ ok: boolean; output: string }> {
  const dir = await mkdtemp(join(tmpdir(), "wavix-publish-"));
  const bunfig = join(dir, "bunfig.toml");
  try {
    await writeFile(
      bunfig,
      `[install.scopes]\n"@softistx" = { token = "$NPM_TOKEN", url = "${REGISTRY}" }\n`,
      { mode: 0o600 },
    );
    const run = await $`bun publish --config=${bunfig} --registry=${REGISTRY} --access=public`
      .cwd(pkg.dir)
      .quiet()
      .nothrow();
    return {
      ok: run.exitCode === 0,
      output: `${run.stdout}${run.stderr}`,
    };
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}

async function main(): Promise<void> {
  const packages = inDependencyOrder(await readPackages());
  const blockers = await publishBlockers(packages);
  if (blockers.length > 0) {
    for (const b of blockers) console.error(`  REFUSED   ${b}`);
    process.exit(1);
  }
  const bad = new Set<string>();
  let published = 0;
  let failed = 0;
  for (const pkg of packages) {
    const id = `${pkg.name}@${pkg.version}`;
    try {
      if (await isPublished(pkg.name, pkg.version)) {
        console.log(`  skip      ${id} (already on npmjs)`);
        continue;
      }
    } catch (cause) {
      console.error(`  FAILED    ${id}: ${(cause as Error).message}`);
      failed++;
      bad.add(pkg.name);
      continue;
    }
    const blocker = [...pkg.deps].find((d) => bad.has(d));
    if (blocker) {
      console.error(`  SKIPPED   ${id}: depends on ${blocker}, which failed`);
      failed++;
      bad.add(pkg.name);
      continue;
    }
    const absent = missingEntryPoints(pkg);
    if (absent.length > 0) {
      console.error(
        `  FAILED    ${id}: entry points missing (${absent.join(", ")}); run \`bun run build\` first`,
      );
      failed++;
      bad.add(pkg.name);
      continue;
    }
    const { ok, output } = await publishOne(pkg);
    if (!ok) {
      console.error(`  FAILED    ${id}\n${output}`);
      failed++;
      bad.add(pkg.name);
      continue;
    }
    console.log(`  published ${id} to npmjs`);
    console.log(`New tag: ${id}`);
    published++;
  }
  console.log(`\n${published} published, ${failed} failed.`);
  if (failed > 0) process.exit(1);
}

if (import.meta.main) {
  await main();
}
