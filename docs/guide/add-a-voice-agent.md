# Add a voice agent to your app

Four pieces, in the order a session uses them: your API mints a token and asks
the agent to join; the browser connects through the relay; the agent calls your
brain endpoint for each turn; your React UI shows it.

```
browser  --POST /api/voice/start-->  your API  --POST /sessions-->  wavix-agent
   |                                    | mints a token                |
   +-------- relay (WebTransport, else WebSocket) --------------------+
                                        ^                              |
                                        +--- POST /brain/turn (SSE) ---+
```

You run a relay and an agent (see their READMEs under `crates/`). This guide is
about your application.

## 1. Mint the token and start the agent (your API)

Do both in one endpoint, so the browser never sees the agent's secret.

```ts
import { createMinter } from "@softistx/wavix-server";

const minter = await createMinter({
  keyFile: "/run/secrets/wavix-key.json", // Ed25519 JWK, mode 0600
  kid: "2026-12",
  app: "my-app", // the relay's path is wavix/my-app/<room>
  audience: "https://relay.example.com",
});

const agentUrl = "http://agent.internal:7451";
const agentSecret = (await Bun.file("/run/secrets/wavix-agent").text()).trim();

// "Idempotent per conversation" means: one live agent per room at a time. A
// reconnect (`reconnect: true`, after a network drop) reuses the running agent
// and only mints a new token. A fresh start (`reconnect: false`) stops the
// agent of the room it knows (so the room never holds two) and starts a new one.
// The entry is dropped when the session ends (see `endVoice`).
const agents = new Map<string, string>();

export async function startVoice(
  user: { id: string; language: "en" | "fr" },
  conversation: string,
  reconnect: boolean,
) {
  const room = `conversation-${conversation}`;
  const grant = { sub: `u-${user.id}`, room, pubs: [`u-${user.id}`], subs: ["agent"] };
  let agentSessionId = reconnect ? agents.get(room) : undefined;
  if (agentSessionId === undefined) {
    const previous = agents.get(room);
    // `reconnect: false` with an agent already on record: stop it first, or
    // two agents would share the room. A 404 (it already left) is harmless.
    if (previous !== undefined) await stopAgent(previous);
    agentSessionId = await startAgent(user, room);
    agents.set(room, agentSessionId);
  }

  // One token per transport: the browser races WebTransport and WebSocket.
  const token = await minter.mintForTransports(grant);
  return {
    agentSessionId,
    credentials: {
      url: `https://relay.example.com/wavix/my-app/${room}`,
      token,
      user: `u-${user.id}`,
    },
  };
}

async function stopAgent(id: string) {
  const answer = await fetch(`${agentUrl}/sessions/${id}`, {
    method: "DELETE",
    headers: { authorization: `Bearer ${agentSecret}` },
  });
  if (!answer.ok && answer.status !== 404) throw new Error(`the agent would not stop: ${answer.status}`);
}

// Call it when the user ends the conversation (or your API learns the agent left).
export async function endVoice(conversation: string) {
  const room = `conversation-${conversation}`;
  const id = agents.get(room);
  agents.delete(room);
  if (id !== undefined) await stopAgent(id);
}

async function startAgent(user: { id: string; language: "en" | "fr" }, room: string) {
  // The agent joins as itself: it publishes the broadcast `agent` and subscribes to the user.
  const agentToken = await minter.mint({
    sub: "agent",
    room,
    pubs: ["agent"],
    subs: [`u-${user.id}`],
  });
  const answer = await fetch(`${agentUrl}/sessions`, {
    method: "POST",
    headers: { authorization: `Bearer ${agentSecret}`, "content-type": "application/json" },
    body: JSON.stringify({
      token: agentToken,
      relay: `https://relay.example.com/wavix/my-app/${room}`, // no token in it
      room,
      user: `u-${user.id}`,
      brain: "main", // a name the agent was started with (--brain main=<url>)
      language: user.language,
    }),
  });
  if (!answer.ok) throw new Error(`the agent refused: ${answer.status} ${await answer.text()}`);
  const { id } = (await answer.json()) as { id: string };
  return id;
}
```

Mind these rules:

- A token lives 60 seconds at most and is single use. Mint a new one for every
  attempt; the React hook calls your endpoint again on a reconnect for that
  reason, so the endpoint must be safe to call several times (reuse the agent
  only when `reconnect` is true; otherwise start a new one, see `startVoice`).
- The agent's control API is authenticated by its bearer secret and stays on
  your internal network. Only your API talks to it.
- `mintForTransports` (the user's tokens) refuses `sub: "agent"`: that id
  belongs to the agent's own token, minted with `mint`. Only
  `mintForTransports` refuses it; `mint` mints any `sub`, so build the grant
  of a user token on your side (`u-${user.id}`), never from client input.
- Check that the user may join this conversation before you mint anything: the
  token is the authorisation the relay trusts.
- Stop the agent session when the user ends it: `DELETE {agentUrl}/sessions/{id}`
  (the session also leaves by itself after 30 s alone in the room). `endVoice`
  above does it and drops the room from your `agents` map
  (`agents.delete(room)`), so the next fresh start does not reuse a dead agent.
  Call it on the agent's end too, when your API learns it left.

Return only `credentials` to the browser.

### A room with several people

To have the agent hear everyone and answer only when called, post `listen` and
`address` in place of `user`, with a token that publishes `agent` and
subscribes to `*`. The body is typed `VoiceSessionStart`; the fields, the
barge-in rules and the cost are in the
[agent's README](../../crates/wavix-agent/README.md#voice-sessions-in-a-room).

## 2. The brain endpoint (your API)

Each time the user finishes a turn, the agent POSTs to the brain URL you gave
it and reads a `text/event-stream` answer. It is where your model, your tools
and your persona live.

Request body (JSON):

```ts
{
  session: string;     // the agent session id
  room: string;
  turn: number;        // 1, 2, 3...
  language: string;    // "en" | "fr"
  text: string;        // what the user said
  speaker: string;     // who said it, "u-<id>"
  addressed?: string;  // the name it was addressed to (a session with `address`)
  context?: { speaker: string; text: string; startMs: number; endMs: number }[]; // with `contextUtterances`
  interrupted?: { turn: number; heardText: string }; // the previous reply, cut off: only heardText was spoken
}
```

Answer: `Content-Type: text/event-stream` with these events, in this order:

```
event: delta
data: {"text":"Hello, "}

event: delta
data: {"text":"how can I help?"}

event: done
data: {}
```

or `event: error` with `data: {"code":"my-model-failed"}` (a plain identifier
that is counted and logged; put no secret or user text in it).

```ts
import { brainRequestProblem, type BrainRequest, sseFrame } from "@softistx/wavix-server";

const brainSecret = (await Bun.file("/run/secrets/brain-bearer").text()).trim();
declare function yourModel(turn: BrainRequest, signal: AbortSignal): AsyncIterable<string>; // yours

Bun.serve({
  port: 8788,
  async fetch(request) {
    if (request.headers.get("authorization") !== `Bearer ${brainSecret}`) {
      return new Response(null, { status: 401 });
    }
    const body = await request.json();
    if (brainRequestProblem(body)) return new Response(null, { status: 400 });
    const turn = body as BrainRequest;
    const stream = new ReadableStream({
      async start(controller) {
        const encoder = new TextEncoder();
        try {
          for await (const text of yourModel(turn, request.signal)) {
            controller.enqueue(encoder.encode(sseFrame({ type: "delta", text })));
          }
          controller.enqueue(encoder.encode(sseFrame({ type: "done" })));
        } catch {
          controller.enqueue(encoder.encode(sseFrame({ type: "error", code: "model-failed" })));
        }
        controller.close();
      },
    });
    return new Response(stream, { headers: { "content-type": "text/event-stream" } });
  },
});
```

Notes:

- The examples use Bun for file reads and `Bun.serve`; `@softistx/wavix-server`
  itself runs on Node 20+ and Bun. The brain is a web-standard
  `(Request) => Response` handler: on Node, read the secret with
  `node:fs/promises` and mount the handler through an adapter that speaks
  `Request` / `Response` (for example `@hono/node-server`).
- Stream the first words as soon as you have them: the agent starts speaking
  at the first clause, and your first token is the largest part of the delay
  you control.
- The agent aborts the request when the user talks over it. Pass
  `request.signal` to your model so the generation stops.
- Do not redirect (a redirect is refused, `brain-redirect`), keep answers under
  the agent's size cap and answer within its timeout (`brain-oversized`,
  `brain-timeout`).
- Start the agent with `--brain main=https://your-api/brain/turn` and, to send
  a bearer, `--brain-secret main=/run/secrets/brain-bearer`.
- To try this without a model, `createFakeBrain()` from
  `@softistx/wavix-server` answers with an echo or a script.

## 3. The React hook (your UI)

```tsx
import {
  type SessionRequest,
  useAudioLevel,
  useVoiceSession,
  type VoiceCredentials,
  VoiceSessionProvider,
} from "@softistx/wavix-react";

// `conversationId` is yours: the route that calls `startVoice` on your API.
declare const conversationId: string;

// Called for the first connection (`reconnect: false`) and again for each
// automatic retry (`reconnect: true`, with the `previous` credentials). Your API
// is idempotent per conversation on a retry only: it gets a fresh token for the
// same room and the same agent. A new `start()` (`reconnect: false`) stops the
// old agent and starts a new one. `x-voice-reconnect` is a client hint only:
// your route decides from its own record (the `agents` map) and the user's
// rights, never from the header alone.
async function getSession({ reconnect }: SessionRequest): Promise<VoiceCredentials> {
  const response = await fetch(`/api/conversations/${conversationId}/voice`, {
    method: "POST",
    headers: { "x-voice-reconnect": String(reconnect) }, // your route passes it to startVoice
  });
  if (!response.ok) throw new Error(`start refused: ${response.status}`);
  return (await response.json()) as VoiceCredentials; // the `credentials` of step 1
}

function Voice() {
  const voice = useVoiceSession({
    getSession,
    onError: (error) => console.warn("voice", error.code),
  });
  const level = useAudioLevel("mic");
  return (
    <div>
      <p>{voice.state}</p>
      <p>{voice.transcript}</p>
      <p>{voice.reply}</p>
      <meter min={0} max={1} value={level} />
      <button onClick={() => void voice.start()}>Talk</button>
      <button onClick={voice.toggleMute}>{voice.muted ? "Unmute" : "Mute"}</button>
      <button onClick={voice.end}>Hang up</button>
    </div>
  ); // swap these for your own components
}

export const Screen = () => (
  <VoiceSessionProvider>
    <Voice />
  </VoiceSessionProvider>
);
```

`start()` must run from a click (both audio contexts are created and resumed inside it). One `VoiceSessionProvider` serves one `useVoiceSession`; give a second session its own provider. The hook ends the session and frees the
microphone when the component unmounts, retries a dropped connection twice with
a new token each time, and exposes `error.code` when it gives up. Its full
reference is in [the package README](../../packages/wavix-react/README.md), and
[`examples/agent`](../../examples/agent) is a complete page built on it.

## Before you ship

- Serve the page over https (browsers capture the microphone only on secure
  origins).
- Allow WebSocket to the relay through your proxy for the fallback (see
  [WebSocket fallback](../adr/0004-websocket-fallback.md)).
- Watch `wavix_relay_auth_refused_total` and the agent's
  `wavix_agent_brain_errors_total`: they name what is failing
  ([troubleshooting](../troubleshooting.md)).
