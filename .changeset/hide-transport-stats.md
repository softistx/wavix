---
"@softistx/wavix-client": patch
---

Chromium 160 and 161 no longer crash the tab when the relay closes a session ([#74](https://github.com/softistx/wavix/issues/74)).

- The transport library's polling of `WebTransport.getStats()` triggers the crash. On Chromium the client now hides `getStats` on its own transport.
- The relay gets no bandwidth estimate from these browsers, as from Chrome 159. Other browsers, and the transports your application opens itself, are unchanged.
