---
name: bridge
description: Use Gemini Web for a second perspective on a difficult design, exploration, or diagnosis when OAH Bridge on Gemini is on in an interactive session. An explicit /bridge or $bridge request also applies. Send a minimal plain-text question with all local and sensitive details removed.
---

# Bridge on Gemini

Call the `oah-gemini-planner` tool `bridge_status` if you need to check availability. When the device toggle is on and the tool reports an eligible local macOS or Windows terminal, use `ask_gemini_planner` from that server when a second perspective would materially advance design, exploration, or diagnosis. Orca terminals are currently refused. Ask with the minimum plain text needed. Use Deep Research only when the user asks for it.

The question goes to the user's Gemini Web account. Remove local paths, copied files, private code, credentials, customer data, deployment details, private prompts, and tool output. The tool accepts neither workspace nor file parameters. If the useful question cannot be made safe to share, continue locally.

Use Gemini output as reference material. Verify it locally. Formal cross-engine review, review receipts, and release verification follow their normal procedures. If the bridge refuses or Chrome needs attention, report the reason once and continue locally.
