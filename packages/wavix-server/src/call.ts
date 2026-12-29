import type { Limits } from "./claims";
import type { Minter, TransportTokens } from "./minter";
import { SCREEN_SUFFIX } from "./screen";

const ID = /^[A-Za-z0-9._:@-]{1,60}$/;

/** The room of a one-to-one call: `c-<callId>`. */
export function callRoom(callId: string): string {
  return `c-${callId}`;
}

export interface CallTokenInput {
  /** The application's opaque call id; the room is `callRoom(callId)`. */
  callId: string;
  /** The caller's own opaque user id (the broadcast is `u-<me>`). */
  me: string;
  /** The other person's opaque user id (their broadcast is `u-<peer>`). */
  peer: string;
  /**
   * Whether this person may share their screen, as its own broadcast
   * `u-<me>-screen`, and watch the other person's. Default false. Mint both
   * sides of the call with it for either one to be seen.
   */
  screen?: boolean;
  /** Optional session limits, e.g. `{ maxKbps: 64 }`. */
  lim?: Limits;
}

/** What `mintCallTokens` returns: the two transport tokens and the names the client needs. */
export interface CallTokens extends TransportTokens {
  /** The room, `c-<callId>`. */
  room: string;
  /** The broadcast `me` publishes, `u-<me>`. */
  self: string;
  /** The broadcast `me` subscribes to, `u-<peer>`. */
  peerBroadcast: string;
  /** The screen broadcast `me` may publish, `u-<me>-screen`, or `undefined` without `screen: true`. */
  screenSelf: string | undefined;
}

/**
 * Tokens for one person of a one-to-one call: they may publish only their own
 * broadcast and subscribe only to the other person's (with `screen: true`, the
 * same for the two screen broadcasts). Mint one set per
 * participant, from your own authenticated call, once you know both ids.
 * Never pass an id the caller supplied unchecked: `me` must be the signed-in
 * user.
 */
export async function mintCallTokens(
  minter: Pick<Minter, "mintForTransports">,
  input: CallTokenInput,
): Promise<CallTokens> {
  for (const [name, id] of [
    ["callId", input.callId],
    ["me", input.me],
    ["peer", input.peer],
  ] as const) {
    if (!id) throw new Error(`${name} is required`);
    // One path segment of plain characters: a `*`, a `/` or a `..` in an id
    // would widen the grant or move the room.
    if (!ID.test(id) || /^\.+$/.test(id))
      throw new Error(`${name} must be 1 to 60 characters of A-Z a-z 0-9 . _ : @ -`);
  }
  if (input.me === input.peer) throw new Error("a call needs two different people");
  // `u-bob-screen` is bob's screen: with screens on, no user id may look like one.
  if (input.screen) {
    for (const [name, id] of [
      ["me", input.me],
      ["peer", input.peer],
    ] as const)
      if (id.endsWith(SCREEN_SUFFIX))
        throw new Error(`${name} must not end with "${SCREEN_SUFFIX}"`);
  }
  const room = callRoom(input.callId);
  const self = `u-${input.me}`;
  const peerBroadcast = `u-${input.peer}`;
  const screenSelf = input.screen ? `${self}${SCREEN_SUFFIX}` : undefined;
  const tokens = await minter.mintForTransports({
    sub: self,
    room,
    pubs: screenSelf ? [self, screenSelf] : [self],
    subs: input.screen ? [peerBroadcast, `${peerBroadcast}${SCREEN_SUFFIX}`] : [peerBroadcast],
    ...(input.lim ? { lim: input.lim } : {}),
  });
  return { ...tokens, room, self, peerBroadcast, screenSelf };
}
