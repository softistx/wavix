---
"@softistx/wavix-react": minor
---

`useRoom` publishes this side's camera: `startCamera`, `stopCamera`, `setCamera`, `toggleCamera`, `cameraOn`, `localPreview` and `cameraError`, plus an `onCameraError` option. `getCredentials` receives `camera`; a camera without a publish grant reconnects once with one. It survives reconnects and stops on leave, on unmount and when the credentials lose `me`. New error codes `camera-denied` and `camera-unavailable`. Listeners keep reading `cameras` and `videoRef` unchanged.
