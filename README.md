# App Snapper

A Rust menu bar app for macOS 14 or later. Pick one window with the cursor. App Snapper checks it every 800 ms and saves a shot only when its pixels differ from the last saved shot. App Snapper uses ScreenCaptureKit's single-window filter, not a crop of the desktop. Other windows may cover the selected window.

## Build and run

Install current stable Rust and the Xcode Command Line Tools, then run:

```sh
cargo build --release
scripts/bundle.sh
open "dist/App Snapper.app"
```

The script creates an ad-hoc signed app with the bundle ID `my.season.appsnapper`. Look for the camera viewfinder in the menu bar. The app has no Dock icon or main window.

## Pick and capture

1. Choose **Pick window…**. Move the cursor until the frame surrounds the window you want. Click to select it, or press Esc to cancel. No capture starts yet.
2. Choose **Start**. On the first capture, allow the macOS Screen Recording request. If macOS blocks capture, open **System Settings → Privacy & Security → Screen & System Audio Recording**. Enable **App Snapper** (add the built app if necessary). Quit and reopen the app if macOS requests it.
3. Look in `~/Pictures/<app name>/<YYYY-MM-DD HH-MM-SS>/`. Each `HH-MM-SS.mmm.webp` contains one shot at one pixel per window point on any display, encoded at WebP quality 80. The menu counts saved files. A failed capture skips its tick.
4. Choose **Pause** to stop new files. **Start** resumes in the same folder. **Stop** ends the session but keeps the selection. The next **Start** creates a new folder.

A new ad-hoc signature can require a new permission grant. Keep the same bundle for a test session. Live Zoom capture, Retina output, and the actual capture rate still need a manual check.
