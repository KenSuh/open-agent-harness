# Bundled image sources

Only the files in this folder are bundled. Each is an unmodified copy of the design workshop file named below
(local workshop `oah-desktop-fable-design`, `preview/icons`), whose `ICON-SOURCES.md` records the origin.

## OAH feature art (`function/`)

`folder.svg`, `wiki.svg`, `impact.svg`, `lease.svg`, `gates.svg`, `jev.svg`: the final ink-and-orange feature icons,
drawn by hand as SVG for OAH in the workshop (`preview/icons/function/`, ink `#303646` line with one orange `#dc5634`
point). The earlier generated WebP set is not bundled.

## Line icons (`../icons.tsx`)

The path data of the workshop's hand-drawn line icon sprite (`mock-src/sprite.html`), made for OAH in the same style.

## Wordmark (`../brand.tsx`, `Wordmark`)

The workshop's `preview/icons/app/oah-wordmark.svg`, drawn inline so it can take the title bar's colour.

## Fonts (`fonts/`)

`PretendardVariable.woff2` (Pretendard, SIL Open Font License 1.1, `LICENSE-Pretendard.txt`), `Geist-Variable.woff2` and
`GeistMono-Variable.woff2` (Geist, SIL Open Font License 1.1, `LICENSE-Geist.txt`): unchanged copies of the workshop's
`preview/fonts`, bundled with their licences and loaded only from the app bundle.

## Provider marks (`agents/`)

Each mark identifies its own product next to that product's name and connection state. The marks are the
trademarks of their owners and are used only to name the product; OAH claims no affiliation.

| File | Product | Source recorded by the workshop | Terms checked |
| --- | --- | --- | --- |
| `claude.png` | Claude Code | Anthropic's VS Code extension icon, `anthropic.claude-code` 2.1.345 | Trademark of Anthropic; nominative use only |
| `codex.png` | Codex | OpenAI's VS Code extension icon, `openai.chatgpt` 26.51209.21055 | Trademark of OpenAI; nominative use only |
| `gemini.png` | Gemini CLI | The installed Google Gemini app icon, `com.google.GeminiMacOS` | Trademark of Google; nominative use only |
| `opencode.png` | OpenCode | The installed OpenCode app icon, `ai.opencode.desktop` | Trademark of its owner; nominative use only |
| `antigravity.png` | Antigravity | The installed Google Antigravity app icon, `com.google.antigravity` | Trademark of Google; nominative use only |
| `copilot.svg` | Copilot CLI | GitHub Primer Octicons `copilot-24.svg` at `3f36397e` | Octicons code is MIT licensed; the Copilot name and mark remain GitHub trademarks |
| `cursor.png` | Cursor | The app icon offered on `cursor.com/brand` (`icon-192x192-light.png`) | Offered on the owner's brand page; trademark of Anysphere |
| `grok.svg` | Grok | Minimal geometric slash-ring mark drawn as SVG for OAH | Grok name is a trademark of xAI; nominative use only |

The distribution terms above were read from the recorded sources offline; the brand guideline pages themselves
were not re-fetched for this build.
