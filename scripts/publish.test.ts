import { expect, test } from "bun:test";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { type Pkg, pendingChangesets, publishBlockers, unversioned } from "./publish";

const pkg = (name: string, version: string): Pkg => ({
  name,
  version,
  dir: "/x",
  deps: new Set(),
  files: [],
});

async function repoWith(files: string[]): Promise<string> {
  const root = await mkdtemp(join(tmpdir(), "wavix-pub-"));
  await mkdir(join(root, ".changeset"));
  for (const f of files) await writeFile(join(root, ".changeset", f), "---\n---\n");
  return root;
}

test("a 0.0.0 package is refused", async () => {
  expect(unversioned([pkg("a", "0.0.0"), pkg("b", "0.1.0")]).map((p) => p.name)).toEqual(["a"]);
  const root = await repoWith(["README.md"]);
  try {
    const problems = await publishBlockers([pkg("a", "0.0.0")], root);
    expect(problems).toHaveLength(1);
    expect(problems[0]).toContain("0.0.0");
  } finally {
    await rm(root, { recursive: true });
  }
});

test("pending changesets are refused, README and config are not changesets", async () => {
  const root = await repoWith(["README.md", "config.json", "fix-it.md"]);
  try {
    expect(await pendingChangesets(root)).toEqual(["fix-it.md"]);
    const problems = await publishBlockers([pkg("b", "0.1.0")], root);
    expect(problems.join()).toContain("fix-it.md");
  } finally {
    await rm(root, { recursive: true });
  }
});

test("a versioned repository with no changeset is clear", async () => {
  const root = await repoWith(["README.md"]);
  try {
    expect(await publishBlockers([pkg("b", "0.1.0")], root)).toEqual([]);
  } finally {
    await rm(root, { recursive: true });
  }
});
