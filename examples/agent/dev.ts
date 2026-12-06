/**
 * Dev server for the agent page. It plays the part of an application's back
 * end: it holds the agent's control secret (never sent to the browser), asks
 * the agent to join a fresh room, and tells the page where it is.
 *
 *   WAVIX_AGENT_SECRET_FILE=/path/to/secret bun examples/agent/dev.ts
 *
 * Environment: WAVIX_AGENT_URL (default http://127.0.0.1:7451),
 * WAVIX_RELAY (default https://127.0.0.1:4443, a `wavix-relay --dev`),
 * PORT (default 3000).
 */
import page from "./index.html";

const agentUrl = process.env.WAVIX_AGENT_URL ?? "http://127.0.0.1:7451";
const relay = process.env.WAVIX_RELAY ?? "https://127.0.0.1:4443";
const secretFile = process.env.WAVIX_AGENT_SECRET_FILE;
if (!secretFile) {
  console.error("WAVIX_AGENT_SECRET_FILE is required (the file the agent was started with)");
  process.exit(1);
}
const secret = (await Bun.file(secretFile).text()).trim();
const authorization = { authorization: `Bearer ${secret}`, "content-type": "application/json" };

Bun.serve({
  port: Number(process.env.PORT ?? 3000),
  routes: {
    "/": page,
    "/api/start": {
      POST: async () => {
        const room = `demo-${crypto.randomUUID().slice(0, 8)}`;
        const root = `wavix/dev/${room}`;
        // The dev relay is anonymous and ignores the token; the agent only needs one.
        const answer = await fetch(`${agentUrl}/sessions`, {
          method: "POST",
          headers: authorization,
          body: JSON.stringify({
            token: "dev-relay-ignores-this",
            relay: `${relay.replace(/^https:/, "moql:")}/${root}`,
            room,
            user: "u-me",
            brain: "main",
            language: "en",
          }),
        });
        if (!answer.ok) return new Response(await answer.text(), { status: answer.status });
        const { id } = (await answer.json()) as { id: string };
        return Response.json({ id, relay, root });
      },
    },
    "/api/stop/:id": {
      POST: async (request) => {
        const answer = await fetch(
          `${agentUrl}/sessions/${encodeURIComponent(request.params.id)}`,
          {
            method: "DELETE",
            headers: authorization,
          },
        );
        return new Response(null, { status: answer.ok ? 204 : answer.status });
      },
    },
  },
});
console.log(`agent page on http://localhost:${process.env.PORT ?? 3000}`);
