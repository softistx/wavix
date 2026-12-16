import type { Limits } from "./claims";
import type { Minter, TransportTokens } from "./minter";

const ID = /^[A-Za-z0-9._:@-]{1,60}$/;
/** A token holds at most 32 patterns per list; a listened id takes two when screens are covered. */
const MAX_PATTERNS = 32;
/** The suffix of a participant's screen broadcast: `u-<me>-screen`. */
const SCREEN_SUFFIX = "-screen";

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
   * Whether this person may share their screen, as its own broadcast
   * `u-<me>-screen` beside the camera and microphone. Independent of
   * `publish`: a presenter may share a screen without opening a microphone.
   * Default false.
   */
  screen?: boolean;
  /**
   * Whose broadcasts this person may subscribe to: opaque user ids (at most
   * 32, or 16 while `listenScreens` is on), or `"all"` for every participant
   * of the room (the default).
   */
  listen?: readonly string[] | "all";
  /**
   * Whether the listen grant also covers each listened participant's screen
   * broadcast (`u-<id>-screen`). Default true. `"all"` always covers it.
   */
  listenScreens?: boolean;
  /** Optional session limits, e.g. `{ maxKbps: 1500 }` for a video publisher. */
  lim?: Limits;
}

/** What `mintRoomTokens` returns: the two transport tokens and the names the client needs. */
export interface RoomTokens extends TransportTokens {
  /** The room, `r-<roomId>`. */
  room: string;
  /** The broadcast `me` publishes, `u-<me>`, or `undefined` for a listen-only token. */
  self: string | undefined;
  /** The screen broadcast `me` may publish, `u-<me>-screen`, or `undefined` without `screen: true`. */
  screenSelf: string | undefined;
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

/** A user id: also not ending in `-screen`, since `u-bob-screen` is bob's screen, not a user. */
function checkUser(name: string, id: string): void {
  checkId(name, id);
  if (id.endsWith(SCREEN_SUFFIX)) throw new Error(`${name} must not end with "${SCREEN_SUFFIX}"`);
}

/**
 * Tokens for one person of a room with many listeners. A listen-only token
 * (`publish` left false) carries no publish grant at all, so a listener can
 * never speak even with a modified client. A publisher may publish only its
 * own broadcast, and its screen broadcast only with `screen: true`. Subscriptions default to every participant (the single-segment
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
  checkUser("me", input.me);
  const listen = input.listen ?? "all";
  const withScreens = input.listenScreens ?? true;
  if (listen !== "all") {
    if (listen.length === 0) throw new Error('listen needs at least one id, or "all"');
    const max = withScreens ? MAX_PATTERNS / 2 : MAX_PATTERNS;
    if (listen.length > max) throw new Error(`listen holds at most ${max} ids`);
    for (const id of listen) checkUser("listen id", id);
  }
  const room = roomName(input.roomId);
  const self = `u-${input.me}`;
  const screenSelf = input.screen ? `${self}${SCREEN_SUFFIX}` : undefined;
  const subs =
    listen === "all"
      ? ["*"]
      : listen.flatMap((id) =>
          withScreens ? [`u-${id}`, `u-${id}${SCREEN_SUFFIX}`] : [`u-${id}`],
        );
  const pubs = [...(input.publish ? [self] : []), ...(screenSelf ? [screenSelf] : [])];
  const tokens = await minter.mintForTransports({
    sub: self,
    room,
    pubs,
    subs,
    ...(input.lim ? { lim: input.lim } : {}),
  });
  return {
    ...tokens,
    room,
    self: input.publish ? self : undefined,
    screenSelf,
    listen: subs,
  };
}
