#!/usr/bin/env bun
/**
 * Packs every public package, installs the tarballs the way a consumer does
 * (siblings resolved to each other's tarballs through `overrides`), imports
 * every subpath each one declares, and checks each manifest and tarball.
 *
 * `bun run build` exiting 0 proves little: the specs import sources, so
 * nothing they run loads `dist/`. Only importing the packed artifact catches a
 * broken entry point.
 */

import { mkdir, mkdtemp, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { $ } from "bun";

const ROOT = new URL("..", import.meta.url).pathname.replace(/\/$/, "");
const FORBIDDEN = [
  /(^|\/)\.env/,
  /\.(pem|key|onnx|gguf|safetensors|bin)$/,
  /(^|\/)(src|test|tests|fixtures)\//,
  /\.tsbuildinfo$/,
];
const BAD_SPEC = /^(link|file|workspace):/;

type Manifest = {
  name: string;
  version: string;
  private?: boolean;
  license?: string;
  files?: string[];
  exports?: Record<string, unknown>;
  publishConfig?: { access?: string };
  dependencies?: Record<string, string>;
  peerDependencies?: Record<string, string>;
};

const problems: string[] = [];
const fail = (msg: string): void => {
  problems.push(msg);
};

async function listTarball(tgz: string): Promise<string[]> {
  const out = await $`tar -tzf ${tgz}`.text();
  return out
    .split("\n")
    .filter(Boolean)
    .map((p) => p.replace(/^package\//, ""));
}

async function main(): Promise<void> {
  const dirs = (await readdir(join(ROOT, "packages"))).sort();
  const work = await mkdtemp(join(tmpdir(), "wavix-artifacts-"));
  try {
    const packed: { manifest: Manifest; tgz: string }[] = [];
    for (const d of dirs) {
      const dir = join(ROOT, "packages", d);
      const manifest = (await Bun.file(join(dir, "package.json")).json()) as Manifest;
      if (manifest.private) continue;
      if (manifest.publishConfig?.access !== "public") {
        fail(`${manifest.name}: publishConfig.access is not "public"`);
      }
      if (manifest.license !== "MIT") fail(`${manifest.name}: license is not MIT`);
      const dest = join(work, "tarballs");
      await mkdir(dest, { recursive: true });
      await $`bun pm pack --destination ${dest} --quiet`.cwd(dir).quiet();
      const tgz = join(
        dest,
        `${manifest.name.replace("@", "").replace("/", "-")}-${manifest.version}.tgz`,
      );
      const files = await listTarball(tgz);
      if (!files.includes("LICENSE")) fail(`${manifest.name}: no LICENSE shipped`);
      if (!files.includes("README.md")) fail(`${manifest.name}: no README shipped`);
      for (const f of files) {
        if (FORBIDDEN.some((re) => re.test(f))) {
          fail(`${manifest.name}: tarball holds ${f}`);
        }
      }
      const unpack = join(work, "unpack", d);
      await mkdir(unpack, { recursive: true });
      await $`tar -xzf ${tgz} -C ${unpack}`.quiet();
      const shipped = (await Bun.file(join(unpack, "package", "package.json")).json()) as Manifest;
      for (const field of ["dependencies", "peerDependencies"] as const) {
        for (const [dep, spec] of Object.entries(shipped[field] ?? {})) {
          if (BAD_SPEC.test(spec)) {
            fail(`${manifest.name}: ${field}.${dep} is "${spec}" in the tarball`);
          }
          if (field === "dependencies" && dep.startsWith("@softistx/") && !spec.startsWith("^")) {
            fail(`${manifest.name}: dependencies.${dep} is "${spec}", expected a "^" range`);
          }
        }
      }
      for (const f of manifest.files ?? []) {
        if (!files.some((p) => p === f || p.startsWith(`${f}/`))) {
          fail(`${manifest.name}: files entry "${f}" is not in the tarball`);
        }
      }
      packed.push({ manifest, tgz });
    }
    if (problems.length > 0) return;

    // Install every tarball as a consumer, siblings resolved to each other.
    const app = join(work, "app");
    await mkdir(app, { recursive: true });
    const dependencies: Record<string, string> = {};
    for (const { manifest, tgz } of packed) {
      dependencies[manifest.name] = `file:${tgz}`;
    }
    await writeFile(
      join(app, "package.json"),
      JSON.stringify(
        {
          name: "consumer",
          private: true,
          type: "module",
          dependencies,
          overrides: dependencies,
        },
        null,
        2,
      ),
    );
    const install = await $`bun install`.cwd(app).quiet().nothrow();
    if (install.exitCode !== 0) {
      fail(`consumer install failed:\n${install.stderr}`);
      return;
    }

    // Import every declared subpath of every package.
    for (const { manifest } of packed) {
      for (const sub of Object.keys(manifest.exports ?? { ".": 1 })) {
        const spec = sub === "." ? manifest.name : `${manifest.name}/${sub.slice(2)}`;
        const run = await $`bun --eval ${`await import(${JSON.stringify(spec)})`}`
          .cwd(app)
          .quiet()
          .nothrow();
        if (run.exitCode !== 0) {
          fail(`${spec} fails to import:\n${run.stderr}`);
        } else {
          console.log(`  ok  import ${spec}`);
        }
      }
    }
  } finally {
    await rm(work, { recursive: true, force: true });
  }
}

await main();
if (problems.length > 0) {
  console.error("\nArtifact check failed:\n");
  for (const p of problems) console.error(`  ${p}`);
  process.exit(1);
}
console.log("\nArtifacts verified.");
