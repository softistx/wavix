import { Session } from "@softistx/wavix-client";
import { type BrowserMedia, newMedia } from "./call-media";
import { open } from "./call-open";
import type { CallBrowserClientDeps, CallBrowserClientOptions } from "./call-session";
import type { CallClient } from "./call-types";

export type {
  CallBrowserClientDeps,
  CallBrowserClientOptions,
  CallSession,
} from "./call-session";

/** The real `CallClient`, over `@softistx/wavix-client`. */
export function createCallBrowserClient(options: CallBrowserClientOptions = {}): CallClient {
  return createCallClient(
    { connect: (connectOptions) => Session.connect(connectOptions) },
    options,
  );
}

/** `createCallBrowserClient` over a given `Session` factory, for tests. */
export function createCallClient(
  deps: CallBrowserClientDeps,
  options: CallBrowserClientOptions = {},
): CallClient {
  return {
    async connect(getCredentials, handlers, reuse) {
      const { signal } = handlers;
      const media = reuse ? (reuse as BrowserMedia) : await newMedia(options);
      try {
        signal.throwIfAborted();
        const credentials = await getCredentials();
        signal.throwIfAborted();
        const connection = await open(deps, credentials, media, handlers, options);
        if (signal.aborted) {
          connection.close(true);
          throw signal.reason;
        }
        return connection;
      } catch (cause) {
        // Reused media belongs to the controller, which releases it.
        if (!reuse) media.release();
        throw cause;
      }
    },
  };
}
