# SessionGlow

**Your lamps show what your coding agents are doing.** Blue while they work, red when they need you, green when they are done.

[![A desk with a monitor and two light bars: they glow blue, then red, then green as the sessions in SessionGlow change](docs/img/glow.webp)](docs/video/sessionglow.mp4)

[Watch the video with sound](docs/video/sessionglow.mp4) (55 seconds, sample data)

- **Every session at once.** The most urgent one decides the colour, or each project gets its own lamps.
- **No lamps needed.** The edge of your screen can glow instead.
- **Polite.** Quiet hours, a brightness limit, and every lamp goes back to how it was.
- **Local.** No cloud, no account, no telemetry. Your prompts are never stored or logged.

| Every session with its timeline | Pick the lamps that follow |
|---|---|
| ![The Sessions screen: three sessions with their states and timelines](docs/img/sessions.jpg) | ![The Lamps screen: a list of lamps with checkboxes](docs/img/lamps.jpg) |

## Install (Windows)

1. Download the setup from the Releases page and run it. It is not signed, so Windows warns you: choose **More info**, then **Run anyway**.
2. Under **Lamps**, find your bridge and tick the lamps to use.
3. Under **Connectors**, connect your coding agent. New sessions now light up.

## Works with

| | Tried with the real thing | Built, but only tested with simulations |
|---|---|---|
| **Agents** | Claude Code, Codex, OpenCode | Copilot CLI, Gemini CLI, Kiro CLI, Pi, Grok Build CLI, Cursor, Antigravity, Droid, Qwen Code |
| **Lamps** | Philips Hue | IKEA Dirigera, LIFX, WLED, Govee, Nanoleaf, Home Assistant |

Do you have one from the right column? Please open an issue and say whether it works.

## More

[All features, privacy and removal](docs/details.md) · [Build it yourself](AGENTS.md) · [How it is designed](SPEC.md)

MIT licence. An independent project, not affiliated with or endorsed by the makers of the agents or lamps named here; their names are their trademarks.
