/**
 * Dev helper for the echo page in token mode. It generates a throwaway key in a
 * temp directory (never in the repository), writes the public JWKS, tells you
 * how to start the relay with it, then mints the two single-use tokens the page
 * needs and prints the page URL. Tokens live 60 s: start the relay first.
 *
 *   bun scripts/mint-dev-token.ts [--relay https://localhost:4443] [--page http://localhost:3000]
 */
import { mkdtemp } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline/promises";
import { createMinter, generateKeyFile } from "../packages/wavix-server/src";

function option(name: string, fallback: string): string {
  const at = process.argv.indexOf(name);
  return at >= 0 ? (process.argv[at + 1] ?? fallback) : fallback;
}

const relay = option("--relay", "https://localhost:4443");
const page = option("--page", "http://localhost:3000");
const app = "dev";
const kid = "dev-1";
const room = `echo-${crypto.randomUUID().slice(0, 8)}`;

const dir = await mkdtemp(join(tmpdir(), "wavix-dev-"));
const keyFile = join(dir, "key.json");
await generateKeyFile(keyFile);
const minter = await createMinter({ keyFile, kid, app, audience: relay });
const jwksFile = join(dir, "jwks.json");
await Bun.write(jwksFile, JSON.stringify(minter.jwks()));

console.log("1. Start the relay (another terminal, from the repository root):\n");
console.log(
  `   cargo run -p wavix-relay -- --jwks ${jwksFile} --audience ${relay} --tls-self-signed\n`,
);
console.log("2. Start the page:  bun run --cwd examples/echo dev\n");
const prompt = createInterface({ input: process.stdin, output: process.stdout });
await prompt.question("3. Press Enter to mint the tokens (valid 60 s, single use) ");
prompt.close();

// One token per transport: the page races WebTransport against a WebSocket.
const a = await minter.mintForTransports({ sub: "u-a", room, pubs: ["u-a"], subs: ["u-b"] });
const b = await minter.mintForTransports({ sub: "u-b", room, pubs: ["u-b"], subs: ["u-a"] });
const query = new URLSearchParams({
  app,
  room,
  tokenA: a.webtransport,
  tokenAws: a.websocket,
  tokenB: b.webtransport,
  tokenBws: b.websocket,
});
console.log(`\nOpen: ${page}/?${query}\n`);
console.log(`(key and JWKS are in ${dir}; delete it when done)`);
