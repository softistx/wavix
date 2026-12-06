import { expect, test } from "bun:test";
import { mkdtemp, rm, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { generateKeyFile, loadKeyFile } from "../src/key-file";

test("generateKeyFile writes a 0600 file and refuses to overwrite one", async () => {
  const dir = await mkdtemp(join(tmpdir(), "wavix-key-"));
  try {
    const path = join(dir, "key.json");
    const { x } = await generateKeyFile(path);
    expect(((await stat(path)).mode & 0o777).toString(8)).toBe("600");
    expect((await loadKeyFile(path)).x).toBe(x);
    await expect(generateKeyFile(path)).rejects.toThrow();
    expect((await loadKeyFile(path)).x).toBe(x);
  } finally {
    await rm(dir, { recursive: true });
  }
});
