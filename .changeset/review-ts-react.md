---
"@softistx/wavix-react": minor
---

`getSession` receives `{ reconnect, previous }` so an API can be idempotent per conversation; an agent that leaves ends the session with `endReason: "agent-left"` and stops the microphone; the new `unsupported-browser` error code; a throwing `onEvent` is logged, not fatal; both audio contexts are created inside the click; a second `useVoiceSession` on one provider throws a clear error. Depends on `@softistx/wavix-client` with a `^` range.
