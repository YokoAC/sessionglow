# Design overview

Reference mockups for the settings window and the architecture. They show intended layout, content and behaviour; they are not production code.

## Files

The `.dc.html` files are the canvas sources. They need the canvas runtime (`support.js`) and do not render when opened directly in a browser. Read them as markup reference: structure, copy, inline styles and, in `Main.dc.html`, the state-editor logic.

| File | Screen |
|---|---|
| `Main.dc.html` | States editor: one row per state; colour swatches, brightness, effect (steady, pulse, blink, flash once), speed, live preview dot, "Preview on lamps", "Reset to default" |
| `Lamps.dc.html` | Lamp picker: bridge status, lamps grouped by room with checkboxes and Identify, white-only lamps disabled, behaviour options |
| `Sessions.dc.html` | Sessions and hooks: current aggregate state, open sessions, hook install status, tray menu |
| `Architecture.dc.html` | Flow: Claude Code hooks, intake, session registry, aggregator, outputs, Hue Bridge; settings window and config file attached to the same process |

## Look

- Dark, neutral utility UI. Font: Inter.
- Ground `#15171c`, sidebar `#111318`, panels `#1e2128`, borders `#2a2f3a` / `#4a5160`.
- Text `#e8eaee`, secondary `#c3c8d1`, muted `#a3aab6`.
- Selected controls: light fill `#e8eaee` with dark text.
- Default state colours: thinking `#40c8e0`, working `#2f7bff`, needs input `#ff3b30`, finished `#30d158`, error `#ff9500`.
- Layout: left sidebar (Lamps, States, Sessions and hooks), content area with cards; wraps to one column on narrow widths.
- Controls are real buttons, links, inputs with labels; touch targets at least 44 px; state is never shown by colour alone.

Lamp names, session names and timings in the mockups are sample data.
