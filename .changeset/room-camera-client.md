---
"@softistx/wavix-client": minor
---

`RoomCall` publishes this side's camera: `startCamera({ stream, ...encoderOptions })`, `stopCamera()`, `cameraOn` and the `onCameraError` callback, on the same broadcast as the microphone, with or without it, beside a screen share. Stopping the microphone ends only its group, so a camera on the broadcast goes on. `PeerCall` shares the same camera slot.
