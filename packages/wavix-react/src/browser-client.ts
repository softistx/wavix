import { assertBrowserSupport, Session } from "@softistx/wavix-client";
import { asVoiceError, type Contexts, createContexts, microphone, runAll } from "./browser-media";
import { open } from "./browser-open";
import type { BrowserClientDeps, BrowserClientOptions } from "./browser-session";
import type { VoiceClient } from "./types";

export { runAll } from "./browser-media";
export type { BrowserClientDeps, BrowserClientOptions, SessionLike } from "./browser-session";

/** The real `VoiceClient`, over `@softistx/wavix-client`. */
export function createBrowserClient(options: BrowserClientOptions = {}): VoiceClient {
  return createClient({ connect: (connectOptions) => Session.connect(connectOptions) }, options);
}

/** `createBrowserClient` over a given `Session` factory, for tests. */
export function createClient(deps: BrowserClientDeps, options: BrowserClientOptions): VoiceClient {
  return {
    async connect(getCredentials, handlers) {
      const { signal } = handlers;
      // Everything up to the first `await` runs inside the user gesture.
      let contexts: Contexts;
      try {
        assertBrowserSupport();
        contexts = createContexts();
      } catch (cause) {
        throw asVoiceError(cause);
      }
      let stream: MediaStream | undefined;
      try {
        stream = await microphone(options.audio);
        signal.throwIfAborted();
        const credentials = await getCredentials();
        signal.throwIfAborted();
        const connection = await open(deps, credentials, stream, contexts, handlers, options);
        if (signal.aborted) {
          connection.close();
          throw signal.reason;
        }
        return connection;
      } catch (cause) {
        runAll([
          () => {
            for (const track of stream?.getTracks() ?? []) track.stop();
          },
          () => contexts.playout.close(),
          () => contexts.capture.close(),
        ]);
        throw cause;
      }
    },
  };
}
