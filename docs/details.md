# SessionGlow in detail

## What the lamps show

| State | Colour | When |
|---|---|---|
| Thinking, working | blue | The agent is busy |
| Needs input | red, pulsing | A permission prompt or a question |
| Plan ready | cyan, pulsing | A plan waits for your approval |
| Finished | green | The turn is complete; then the lamps go back to how they were |
| Error | orange | The turn failed |
| Rate limited | yellow | The turn stopped at a usage limit |
| Compacting | purple, pulsing | A long conversation is being shortened |

You can change the colour, brightness, effect, speed and sound of each state, or switch it off. White lamps show brightness and effects only. Not every agent reports every state; Connectors says which are missing.

With several sessions, the lamps show the most urgent state. You can also give a project folder its own lamps.

## Options

Everything here is off until you switch it on.

- **On this PC's screen:** the edges glow, a thin bar appears at the top, or a small lamp sits in the corner. The taskbar button can flash too.
- **Sounds** for each state: five built in, or your own WAV or MP3 file.
- **More insistent while you are needed:** after 2 minutes the lamps pulse faster and brighter, and after 10 more they blink. You set the delays.
- **Finished stays lit until seen:** if you were away, the green waits for you, for at most an hour by default.
- **Glow up on a change:** the lamps swell once when a session changes, in its new colour. Govee lamps cannot fade, so they jump.
- **Quiet hours,** when your lamps are left alone.
- **Claude usage:** how full the context and your limits are, on the Sessions screen.

## Screens

- **Sessions:** every open session with its subagents and the last 15 minutes.
- **Room:** every session is a lamp. Drag them around, or drop one on another to combine them.

## Privacy

SessionGlow listens on `127.0.0.1` only. It talks to the lamps and hubs you set up, and to `discovery.meethue.com` while it searches for a Hue Bridge. If you connect Home Assistant, it talks to the address you enter. When you click **Check for updates**, it asks GitHub for the latest version number, never on its own.

From each event of your agent it reads the session id, event name, working folder, subagent id and type, and notification type. The tool name and error type are only compared with one fixed value each ("is this a plan?", "is this a usage limit?") and dropped. Prompts, tool inputs and transcripts are never stored or logged.

- **Claude usage** adds a small mod to Claude Code. It passes on percentages and reset times, with the session id.
- **Finished stays lit until seen** asks Windows how long ago you last used the keyboard or mouse, nothing else.

## Remove it

Uninstall SessionGlow in Windows Settings. This also disconnects your agents and removes the usage mod. Updating keeps them connected.

To disconnect a single agent, open its **Settings** under **Connectors** and choose **Remove**.

## Limits

- Windows only. The code is meant to be portable, but nobody has tried it on macOS or Linux.
- IKEA lamps use an unofficial local interface that IKEA may change.
