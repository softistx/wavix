---
"@softistx/wavix-client": patch
"@softistx/wavix-react": patch
---

The microphone publisher no longer fails on Chromium when the capture track is not 48 kHz mono. `MediaStreamTrackProcessor` hands over the device's own rate and channels (44.1 kHz or stereo when audio processing is off, or on such a device), and the Opus encoder refused them with "Input audio buffer is incompatible with codec parameters": nothing was published, so a call stayed at `waiting-peer` on both sides. Such blocks are now downmixed and resampled to 48 kHz mono, as the AudioWorklet path already did.

`@softistx/wavix-react` is released with it so that its dependency on the client moves to the fixed version.
