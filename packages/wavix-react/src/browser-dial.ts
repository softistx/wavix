import type { ConnectOptions } from "@softistx/wavix-client";

/** What the credentials of a session, a call or a room say about reaching the relay. */
export interface RelayCredentials {
  url: string;
  token?: NonNullable<ConnectOptions["token"]>;
  certificateFingerprint?: ConnectOptions["certificateFingerprint"];
  root?: string;
}

/** The connect options, with nothing the credentials leave out. */
export function connectOptionsOf(credentials: RelayCredentials): ConnectOptions {
  return {
    url: credentials.url,
    ...(credentials.token ? { token: credentials.token } : {}),
    ...(credentials.certificateFingerprint
      ? { certificateFingerprint: credentials.certificateFingerprint }
      : {}),
  };
}

/**
 * The relay roots a session at the room it was dialled at, so names are
 * relative to it: the default is "" and `credentials.root` only adds a prefix.
 */
export function rootOf(credentials: RelayCredentials): string {
  return (credentials.root ?? "").replace(/^\/+|\/+$/g, "");
}
