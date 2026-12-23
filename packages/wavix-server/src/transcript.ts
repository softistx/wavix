/**
 * The transcript sink (ADR 0009): what the Wavix agent POSTs for each
 * utterance of a transcribe session. An application stores a segment once per
 * `(session, segment)`; `createFakeTranscriber()` is a stand-in for tests and
 * demos.
 */

/** One utterance of one speaker. */
export interface TranscriptSegment {
  session: string;
  room: string;
  /** The relay user who spoke, `u-<id>`. */
  speaker: string;
  /** Numbered from 1 within the session, across speakers. */
  segment: number;
  /** The session's language, or `"auto"`. */
  language: string;
  text: string;
  /** When the utterance was heard to start, in ms since the session started. */
  startMs: number;
  /** When it was heard to end. */
  endMs: number;
}

/** Why a request body is not a transcript segment, or `null` when it is one. */
export function transcriptSegmentProblem(body: unknown): string | null {
  if (typeof body !== "object" || body === null) {
    return "the body is not an object";
  }
  const segment = body as Record<string, unknown>;
  for (const key of ["session", "room", "speaker", "language", "text"]) {
    if (typeof segment[key] !== "string") {
      return `${key} is not a string`;
    }
  }
  for (const key of ["segment", "startMs", "endMs"]) {
    if (!Number.isInteger(segment[key])) {
      return `${key} is not an integer`;
    }
  }
  return null;
}

export interface FakeTranscriberOptions {
  /** The bearer the agent must send; omitted, none is checked. */
  bearer?: string;
  /** How many posts to answer with 503 before accepting. */
  failures?: number;
}

export interface FakeTranscriber {
  /** A fetch-style handler: mount it on any server, or call it directly. */
  handle(request: Request): Promise<Response>;
  /** The segments kept, one per `(session, segment)`, in order of arrival. */
  readonly segments: readonly TranscriptSegment[];
  /** How many authorized posts carried a segment, retries included. */
  readonly posts: number;
}

/**
 * A sink for tests and demos: it checks the bearer, can fail first to show the
 * retries, and keeps each segment once.
 */
export function createFakeTranscriber(options: FakeTranscriberOptions = {}): FakeTranscriber {
  const segments: TranscriptSegment[] = [];
  const seen = new Set<string>();
  let failures = options.failures ?? 0;
  const state = { posts: 0 };

  return {
    segments,
    get posts() {
      return state.posts;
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
      if (transcriptSegmentProblem(body) !== null) {
        return new Response(null, { status: 400 });
      }
      state.posts += 1;
      if (failures > 0) {
        failures -= 1;
        return new Response(null, { status: 503 });
      }
      const segment = body as TranscriptSegment;
      const key = JSON.stringify([segment.session, segment.segment]);
      if (!seen.has(key)) {
        seen.add(key);
        segments.push(segment);
      }
      return new Response(null, { status: 204 });
    },
  };
}
