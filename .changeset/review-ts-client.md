---
"@softistx/wavix-client": minor
---

Browser support and robustness: an AudioWorklet capture fallback where `MediaStreamTrackProcessor` is missing, `assertBrowserSupport()` and `UnsupportedBrowserError` (`unsupported-browser`), `RemoteBroadcast.onEnded()` when the agent's broadcast ends, decoder errors reported through `onError` instead of throwing, a throwing `onEvent` listener no longer stops the others, `flush()` stops scheduled sources, and every close step runs even when one fails. Drops the `@zod/mini` peer dependency.
