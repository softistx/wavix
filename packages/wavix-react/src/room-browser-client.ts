import { Session } from "@softistx/wavix-client";
import { acquireDevices, type BrowserMedia, discardAfterFailure, newMedia } from "./room-media";
import { open } from "./room-open";
import type { RoomBrowserClientDeps, RoomBrowserClientOptions } from "./room-session";
import {
  type RoomClient,
  type RoomConnectRequest,
  type RoomCredentials,
  RoomSessionError,
} from "./room-types";

export type {
  RoomBrowserClientDeps,
  RoomBrowserClientOptions,
  RoomBrowserSession,
} from "./room-session";

/** The real `RoomClient`, over `@softistx/wavix-client`. */
export function createRoomBrowserClient(options: RoomBrowserClientOptions = {}): RoomClient {
  return createRoomClient(
    { connect: (connectOptions) => Session.connect(connectOptions) },
    options,
  );
}

/** `createRoomBrowserClient` over a given `Session` factory, for tests. */
export function createRoomClient(
  deps: RoomBrowserClientDeps,
  options: RoomBrowserClientOptions = {},
): RoomClient {
  return {
    async connect(getCredentials, handlers, request) {
      const { signal } = handlers;
      // Everything up to the first `await` runs inside the user gesture.
      const media = request.reuse ? (request.reuse as BrowserMedia) : newMedia();
      try {
        // A camera nobody asks for any more is not kept lit by a reused session.
        if (!request.camera) media.stopCamera();
        await acquireDevices(media, request, options);
        signal.throwIfAborted();
        const credentials = await getCredentials();
        signal.throwIfAborted();
        assertGrants(request, credentials);
        const connection = await open(deps, credentials, media, handlers, request, options);
        if (signal.aborted) {
          connection.close(true);
          throw signal.reason;
        }
        return connection;
      } catch (cause) {
        discardAfterFailure(media, request, signal.aborted, cause);
        throw cause;
      }
    },
  };
}

/** Refuses a request the credentials carry no name for. */
function assertGrants(request: RoomConnectRequest, credentials: RoomCredentials): void {
  if (request.screen && !credentials.screen) {
    throw new RoomSessionError(
      "publish-refused",
      "the credentials carry no `screen` to share a screen as",
    );
  }
  if (request.publish && !credentials.me) {
    throw new RoomSessionError("publish-refused", "the credentials carry no `me` to publish as");
  }
}
