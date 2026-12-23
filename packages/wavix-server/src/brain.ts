/**
 * The brain port (architecture 7.3): what the Wavix agent POSTs for each turn
 * and what the application answers, as an event stream. An application's
 * brain implements `BrainHandler`; `createFakeBrain()` is a stand-in for
 * tests and demos.
 */

/** The reply the user cut off, as far as they heard it. */
export interface BrainInterruption {
  turn: number;
  heardText: string;
}

/** Something said before the turn, timed from the start of the run. */
export interface BrainContextUtterance {
  speaker: string;
  text: string;
  startMs: number;
  endMs: number;
}

/** The body the agent POSTs for one turn. */
export interface BrainRequest {
  session: string;
  room: string;
  turn: number;
  language: string;
  /** What the user said. */
  text: string;
  /** Who said it, `u-<id>`. */
  speaker: string;
  /** The name it was addressed to; absent in a follow-up or without `address`. */
  addressed?: string;
  /** Earlier utterances of anyone, oldest first; only with `contextUtterances`. */
  context?: BrainContextUtterance[];
  interrupted?: BrainInterruption;
}

/** One event of the answer: text, the end, or a failure (a code only). */
export type BrainEvent =
  { type: "delta"; text: string } | { type: "done" } | { type: "error"; code: string };

/** An application's brain: the events of one turn, aborted with the signal. */
export type BrainHandler = (
  request: BrainRequest,
  signal: AbortSignal,
) => AsyncIterable<BrainEvent> | Iterable<BrainEvent>;

/** The `text/event-stream` frame of one event. */
export function sseFrame(event: BrainEvent): string {
  switch (event.type) {
    case "delta":
      return `event: delta\ndata: ${JSON.stringify({ text: event.text })}\n\n`;
    case "done":
      return "event: done\ndata: {}\n\n";
    case "error":
      return `event: error\ndata: ${JSON.stringify({ code: event.code })}\n\n`;
  }
}

function isContext(value: unknown): value is BrainContextUtterance[] {
  return (
    Array.isArray(value) &&
    value.every((entry: unknown) => {
      const said = entry as Record<string, unknown> | null;
      return (
        typeof said === "object" &&
        said !== null &&
        typeof said.speaker === "string" &&
        typeof said.text === "string" &&
        Number.isInteger(said.startMs) &&
        Number.isInteger(said.endMs)
      );
    })
  );
}

/** Why a request body is not a brain request, or `null` when it is one. */
export function brainRequestProblem(body: unknown): string | null {
  if (typeof body !== "object" || body === null) {
    return "the body is not an object";
  }
  const request = body as Record<string, unknown>;
  for (const key of ["session", "room", "language", "text", "speaker"]) {
    if (typeof request[key] !== "string") {
      return `${key} is not a string`;
    }
  }
  if (!Number.isInteger(request.turn)) {
    return "turn is not an integer";
  }
  if (request.addressed !== undefined && typeof request.addressed !== "string") {
    return "addressed is not a string";
  }
  if (request.context !== undefined && !isContext(request.context)) {
    return "context is not a list of { speaker, text, startMs, endMs }";
  }
  const interrupted = request.interrupted;
  if (interrupted !== undefined) {
    const cut = interrupted as Record<string, unknown> | null;
    if (
      typeof cut !== "object" ||
      cut === null ||
      !Number.isInteger(cut.turn) ||
      typeof cut.heardText !== "string"
    ) {
      return "interrupted is not { turn, heardText }";
    }
  }
  return null;
}

export interface FakeBrainOptions {
  /** The bearer the agent must send; omitted, none is checked. */
  bearer?: string;
  /**
   * The answer to a turn. A string is split into word deltas; a function
   * decides per request; omitted, the brain echoes what it heard.
   */
  reply?: string | ((request: BrainRequest) => string | readonly BrainEvent[]);
  /** Fail every turn with this code instead of answering. */
  errorCode?: string;
  /** Pause between two deltas, in milliseconds. */
  deltaDelayMs?: number;
}

export interface FakeBrain {
  /** A fetch-style handler: mount it on any server, or call it directly. */
  handle(request: Request): Promise<Response>;
  /** Every turn received, in order. */
  readonly requests: readonly BrainRequest[];
  /** How many answers were cut off by the agent (aborted mid-stream). */
  readonly aborted: number;
}

function words(text: string): BrainEvent[] {
  return (text.match(/\S+\s*/g) ?? []).map((word) => ({ type: "delta", text: word }));
}

function sleep(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    const timer = setTimeout(resolve, ms);
    signal.addEventListener(
      "abort",
      () => {
        clearTimeout(timer);
        resolve();
      },
      { once: true },
    );
  });
}

/**
 * A brain for tests and demos: it echoes ("You said: ...") or replays a
 * scripted answer, checks the bearer, and counts the requests the agent
 * aborts.
 */
export function createFakeBrain(options: FakeBrainOptions = {}): FakeBrain {
  const requests: BrainRequest[] = [];
  const state = { aborted: 0 };
  const encoder = new TextEncoder();

  function events(request: BrainRequest): readonly BrainEvent[] {
    if (options.errorCode !== undefined) {
      return [{ type: "error", code: options.errorCode }];
    }
    const reply =
      typeof options.reply === "function"
        ? options.reply(request)
        : (options.reply ?? `You said: ${request.text}`);
    return typeof reply === "string" ? [...words(reply), { type: "done" }] : reply;
  }

  return {
    requests,
    get aborted() {
      return state.aborted;
    },
    async handle(http) {
      if (http.method !== "POST") {
        return new Response(null, { status: 405 });
      }
      if (
        options.bearer !== undefined &&
        http.headers.get("authorization") !== `Bearer ${options.bearer}`
      ) {
        return new Response(null, { status: 401 });
      }
      let body: unknown;
      try {
        body = await http.json();
      } catch {
        return new Response(null, { status: 400 });
      }
      if (brainRequestProblem(body) !== null) {
        return new Response(null, { status: 400 });
      }
      const request = body as BrainRequest;
      requests.push(request);
      const answer = events(request);
      const delay = options.deltaDelayMs ?? 0;
      let cancelled = false;
      const stop = new AbortController();
      const stream = new ReadableStream<Uint8Array>({
        async start(controller) {
          for (const event of answer) {
            if (delay > 0 && event.type === "delta") {
              await sleep(delay, stop.signal);
            }
            if (cancelled) {
              return;
            }
            controller.enqueue(encoder.encode(sseFrame(event)));
          }
          controller.close();
        },
        cancel() {
          cancelled = true;
          state.aborted += 1;
          stop.abort();
        },
      });
      return new Response(stream, {
        headers: { "content-type": "text/event-stream", "cache-control": "no-store" },
      });
    },
  };
}
