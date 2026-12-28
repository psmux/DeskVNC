# Session screen

The remote desktop viewer of the phone app. `SessionScreen.tsx` exports
`SessionScreen` with props `{ api, target, title, onExit }`.

## Files

| Path | What it does |
|---|---|
| `SessionScreen.tsx` | The screen: stage, gestures, toolbar, key bar, sheets |
| `useRemoteSession.ts` | Connect, frames to the renderer, events, background and return |
| `render/` | WebGL2 renderer and frame parser, copied from the desktop `ui/src/render/` |
| `input/packets.ts` | Input bodies in the `send_input` layout, `InputSender` with `x-input-seq` |
| `input/gestures.ts` | Touch gestures as a pure state machine |
| `input/viewport.ts` | Zoom and pan math, for each screen fit |
| `screenFit.ts` | Screen fit choices (Fit, Fill width, Stretch, Original) and their words |
| `render/canvasBox.ts` | Sizes the canvas, box and pixels together and as tall as the screen, so the keyboard never resizes it and the picture never stretches |
| `input/keys.ts` | Key bar keys, sticky modifiers, the hidden text field differ |
| `input/keysyms.ts` | Copied from the desktop `ui/src/render/keysyms.ts` |
| `ui/` | Connecting scene, toolbar, key bar, coach, sheets, illustrations |
| `dev/` | A dev page with a pretend computer, see below |
| `preview/` | Screenshots from the dev page |

## Gestures

Trackpad: slide one finger to move the pointer, tap to click, tap twice to
double click, tap then slide to hold the button, two finger tap for a right click, two finger slide to
scroll. The phone keyboard opens from its button or the toolbar, never from a gesture.

Touch: tap where you want to click, tap twice to double click (the second
click lands where the first did, so the desktop counts it), press and hold, then lift, for a right
click (a ring fills first), slide one finger to drag, two finger slide to scroll. A finger that rests
on something and then slides drags it, however long it rested, so a scrollbar thumb or a title bar
can be held a moment before it is pulled.

Trackpad pointer speed follows the finger: slow moves go slower than the finger, so the pointer can
stop on a scrollbar a few pixels wide with the whole desktop showing, and fast ones go further.

Both: pinch to zoom around the fingers, with a glide when let go. A double
tap is always a double click; it used to zoom in while the whole desktop was
showing, which made icons impossible to open without pinching first. When zoomed,
the view follows the pointer near the edges, and a drag that reaches an edge
slides the picture along. "Show the whole screen" zooms back out.

## Typing

The phone keyboard types into a hidden text field. `TextDiffer` compares the
field with what was already sent: what disappeared becomes backspaces, what
is new goes to `api.sessionText`. Autocorrect and suggestions work that way.
While an IME composes (Japanese, Chinese, Korean) nothing is sent until the
composition ends; Latin keyboards that compose every word (Android) are sent
letter by letter. With a key bar modifier lit, characters go as key events
with the modifier held, so Ctrl and C is a real Ctrl+C. Special keys from a
hardware keyboard (iPad, Android tablets) go straight through as key events.

The field has to hold what the keyboard thinks it holds. Gboard keeps its
own idea of the caret and only hears about changes some calls later, more
so while the main thread is busy drawing frames. So script does not write
to the field while someone types: a Backspace key is applied to the field
by the browser and the differ sends it, and the field starts over only when
the keyboard opens or after two quiet seconds (past an Enter, or past 256
characters). After an Enter the field keeps the old line, and a keyboard
rewrite that reaches back into it (Gboard still offers suggestions for the
last word) is dropped, since on the computer that word is on the line
above. `HiddenField` in `input/keys.ts` holds the handlers;
`__tests__/gboard.test.ts` replays Gboard as traced on an emulator.

## Keyboard button

A round button floats at the bottom right (`ui/KeyButton.tsx`, math in
`input/keyButton.ts`). A tap shows the phone keyboard through the same
`openKeyboard` the toolbar uses, and hides it when it is up. When Android has
hidden the keyboard but the field kept focus, the tap blurs and focuses again
so it comes back. A press that moves more than 8 pixels is a drag and never
a tap; when let go the button settles on the nearer side edge. It sits
outside the stage, so its touches never reach the gestures or the computer,
and it cancels its pointerdown so the hidden field keeps focus, like the key
bar. It stays clear of the top band (toolbar and connection chip), and above
the keyboard and the key bar. The position is saved in prefs as an edge and a
fraction of the free height, so it holds after turning or folding the phone.
When the free height is too short for the top band (a phone held sideways
with the keyboard up), the button rises into it and shows on the right edge,
since the connection chip holds the top left corner.
Settings, Feel, Keyboard button hides it. It hides itself while the toolbar,
a sheet, the coach or the Leave prompt is open.

## H.264 and the fallback

H.264 rects (format 3) decode with WebCodecs `VideoDecoder`, as on the
desktop. WKWebView has it from iOS 16.4 and Android System WebView from
Chrome 94. Where it is missing, `wireQuality` sends the "quality" preset
instead of "auto", so the computer keeps to JPEG and raw tiles, and the
quality sheet says so. If an H.264 rect still arrives, the renderer reports
`no-h264` and the screen switches to that preset and tells the person.

## App lifecycle

Going to the background sends release all keys and stops drawing. Coming
back starts drawing again, or, when the session ended meanwhile (Rust keeps
it about 30 seconds), shows a card with one Reconnect button.

## Dev page

```
npx vite mobile/ui/src/session/dev
```

Query strings pick a scenario: `?cred=1`, `?cred=user`, `?trunc=1`,
`?cert=1`, `?cert=change`, `?fail=1`, `?drop=5`, `?slow=1`, `?hold=1`, and
`?demo=1` to run against the app's own mock Api and the demo computer.
