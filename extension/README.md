# Quire Clipper

Saves the page you are reading, or the part you selected, as a note in Quire. It works with Chrome, Chromium, Edge, Brave, Vivaldi and Firefox 140 or later.

The page is read as it is on your screen, so pages you are signed in to work too. It goes to `quire-cli` on the same computer through the browser's native messaging. Design: [docs/design/0.15-clipper.md](../docs/design/0.15-clipper.md).

## Set it up

1. In Quire, open **Settings**, then **Connections**, and choose **Connect browsers**.
2. Add the extension:
   - **Chrome, Edge, Brave, Vivaldi:** open `chrome://extensions`, turn on **Developer mode**, choose **Load unpacked** and pick this folder.
   - **Firefox:** open `about:debugging#/runtime/this-firefox`, choose **Load Temporary Add-on** and pick `manifest.json`. Firefox forgets it when it closes.

## Use it

Click the Quire button or press Alt+Shift+Q. You can also right-click a page or a selection.

## Files

| File | What it does |
|---|---|
| `grab.js` | Runs in the page: reads it, and the images the page itself may read |
| `clip.js` | The conversation with Quire |
| `popup.*` | The window under the button |
| `background.js` | The right-click menu |

There is no build step. `key` in `manifest.json` fixes the extension's id, which `crates/quire-app/src/clipper.rs` lists.
