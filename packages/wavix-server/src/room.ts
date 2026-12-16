import type { Limits } from "./claims";
import type { Minter, TransportTokens } from "./minter";

const ID = /^[A-Za-z0-9._:@-]{1,60}$/;
const MAX_LISTEN = 32;

/** The room of a large session: `r-<roomId>`. */
export function roomName(roomId: string): string {
  return `r-${roomId}`;
}

export interface RoomTokenInput {
  /** The application's opaque room id; the room is `roomName(roomId)`. */
  roomId: string;
  /** The signed-in user's own opaque id (their broadcast is `u-<me>`). */
  me: string;
  /** Whether this person may publish their own broadcast. Default false (listen-only). */
  publish?: boolean;
  /**
   * Whose broadcasts this person may subscribe to: opaque user ids (at most
   * 32), or `"all"` for every participant of the room (the default).
   */
  listen?: readonly string[] | "all";
  /** Optional session limits, e.g. `{ maxKbps: 1500 }` for a video publisher. */
  lim?: Limits;
}

/** What `mintRoomTokens` returns: the two transport tokens and the names the client needs. */
export interface RoomTokens extends TransportTokens {
  /** The room, `r-<roomId>`. */
  room: string;
  /** The broadcast `me` publishes, `u-<me>`, or `undefined` for a listen-only token. */
  self: string | undefined;
  /** What the token lets `me` subscribe to: `["*"]` for everyone, else the `u-<id>` names. */
  listen: string[];
}

function checkId(name: string, id: string): void {
  if (!id) throw new Error(`${name} is required`);
  // One path segment of plain characters: a `*`, a `/` or a `..` in an id
  // would widen the grant or move the room.
  if (!ID.test(id) || /^\.+$/.test(id))
    throw new Error(`${name} must be 1 to 60 characters of A-Z a-z 0-9 . _ : @ -`);
}

/**
 * Tokens for one person of a room with many listeners. A listen-only token
 * (`publish` left false) carries no publish grant at all, so a listener can
 * never speak even with a modified client. A publisher may publish only its
 * own broadcast. Subscriptions default to every participant (the single-segment
 * wildcard `*`) or to the ids in `listen`.
 *
 * Mint one set per person, from your own authenticated call; `me` must be the
 * signed-in user. To let a listener start publishing (a hand raised and
 * accepted), mint a fresh token with `publish: true` and reconnect with it.
 */
export async function mintRoomTokens(
  minter: Pick<Minter, "mintForTransports">,
  input: RoomTokenInput,
): Promise<RoomTokens> {
  checkId("roomId", input.roomId);
  checkId("me", input.me);
  const listen = input.listen ?? "all";
  if (listen !== "all") {
    if (listen.length === 0) throw new Error('listen needs at least one id, or "all"');
    if (listen.length > MAX_LISTEN) throw new Error(`listen holds at most ${MAX_LISTEN} ids`);
    for (const id of listen) checkId("listen id", id);
  }
  const room = roomName(input.roomId);
  const self = `u-${input.me}`;
  const subs = listen === "all" ? ["*"] : listen.map((id) => `u-${id}`);
  const tokens = await minter.mintForTransports({
    sub: self,
    room,
    pubs: input.publish ? [self] : [],
    subs,
    ...(input.lim ? { lim: input.lim } : {}),
  });
  return {
    ...tokens,
    room,
    self: input.publish ? self : undefined,
    listen: listen === "all" ? ["*"] : subs,
  };
}
