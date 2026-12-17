# 툴킷

툴킷은 `oah` 가 권하는 스킬, 플러그인, MCP 서버, 명령줄 도구의 모음이며, 항목마다 출처와 라이선스를 적는다.
세 가지 형태로 제공한다.

- **번들 스킬**은 `skills/<name>/` 에 들어 있다. 고정한 업스트림 커밋의 파일을 한 바이트도 바꾸지 않고 담으며,
  업스트림 라이선스 파일과 출처 기록 `UPSTREAM.json` 을 함께 둔다. 재배포를 허락하는 라이선스의 스킬만 번들한다.
  **선택 사용** 항목은 `--all` 로 설치되지 않으며, 지정한 작업에만 고른다. **지역별** 항목은 한 언어를 위한
  스킬이다(예: 한국어 글을 위한 `humanize-korean`, 표기 `regional: Korean`). 지역별 항목도 선택 사용이다.
- **연결 항목**은 공식 설치 명령과 출처만 싣는다. 라이선스가 재배포를 허락하지 않거나, 고치지 않은 파일이
  이 저장소의 개인정보 검사를 통과하지 못하는 경우다.
- **MCP 템플릿**(`mcp/`)은 Claude Code 나 Codex 에서 서버를 띄운다. 값은 절대 넣지 않고 `${NAME}` 자리표시자(Claude)나
  `env_vars` 이름(Codex)만 둔다. 키를 어디에 두는지는 `mcp/README.md` 에 있다.
  템플릿마다 npm 버전을 고정하고, 갱신 검사는 더 새 버전이 있으면 알려 준다.

## 명령

| 명령 | 하는 일 |
|---|---|
| `oah skills list` | 번들·캐시·연결·설치된 스킬을 버전이나 커밋, 출처, 라이선스, 위치, MCP 템플릿 핀과 함께 보여 준다. 읽기만 한다. |
| `oah skills install <name>` | 번들 스킬을 이 프로젝트의 `.claude/skills/`, `.agents/skills/` 에 복사한다(`--target claude\|codex\|both`). 짧은 자체 리스 아래에서 하며 계획을 먼저 보여 준다. |
| `oah skills install <name> --global` | 사용자 폴더 `~/.claude/skills/`, `~/.agents/skills/` 에 복사한다. 전역 파일이라 먼저 묻는다(`--yes` 로 동의). |
| `oah skills install <연결 항목>` | 물어본 뒤 공식 설치 명령을 실행하거나, Claude Code 에 직접 입력할 단계를 알려 준다. |
| `oah skills update` | 키트 캐시를 지금 갱신하고 MCP 템플릿 핀의 새 버전을 알려 준다. `--check` 는 보고만 한다. |
| `oah skills update --project` | 이 프로젝트가 추적하는 스킬 사본을 자체 리스 작업으로 갱신한다. |
| `oah skills update --global` | 확인을 받은 뒤 사용자 수준 사본을 갱신한다. |
| `oah skills schedule install\|remove\|status` | 자동 검사를 위한 매일 실행 항목(macOS launchd, Windows 작업 스케줄러)을 동의를 받아 추가하거나 지운다. |
| `oah skills find` | 설계의 단계, 확인 항목, 기술에 맞는 전문 스킬을 찾는다. 공개된 낱말만 보낸다. |
| `oah skills review` | GitHub 스킬 폴더 하나를 고정하고 라이선스, front matter, 호스트, 선별 결과를 기록한다. 아무것도 설치하지 않는다. |
| `oah skills candidates` | 저장된 검토와 검색 결과를 현재 결정과 맞춰 보여 준다. 읽기만 한다. |
| `oah skills read` | 검토했거나 설치된 스킬 본문, 또는 run 스킬 묶음의 항목 하나를 데이터로 출력한다. |
| `oah skills plan` | 작업의 다음 발주가 어떤 스킬 본문을 담을지, 아니면 왜 거절될지 보여 준다. 아무것도 쓰지 않는다. |

`install` 에 `--dry-run` 을 붙이면 계획만 보여 주고 아무것도 쓰지 않는다.

macOS와 Windows의 데스크톱 CLI는 내장 시작 스킬을 이름으로 하나씩 설치할 수 있다.
프로젝트를 열기 전에 `oah skills install tdd --target codex --global --dry-run`을 실행하면 설치 위치와
출처 커밋이 나온다. 설치하려면 `--dry-run`을 빼고 묻는 말에 답하거나, 스크립트에서 `--yes`로 동의한다.
`--user`도 사용자 폴더를 선택한다. 기본 대상은 `both`다. 프로젝트를 열거나 Git을 설치하지 않아도
`oah skills list --global`로 사용자 폴더의 설치 결과를 확인할 수 있다.

내장 스킬은 `diagnosing-bugs`, `tdd`, `code-review`, `writing-for-agents`다. Git 작업 트리의
프로젝트 설치, 전체 `mattpocock-skills` 묶음, 다른 툴킷 항목에는 소스 CLI를 사용한다.
각 시작 스킬의 고정된 카탈로그 출처 기록을 통해 소스 CLI가 목록, 재설치, 업데이트 계획에서
OAH 관리 사본을 알아본다. 데스크톱 CLI는 관리 사본이나 편집된 사본이 있는 경로에도 덮어쓰지 않는다.
소스 CLI는 동의를 받은 뒤 재설치 과정에서 관리 중인 사용자 사본을 교체할 수 있다.

`--target both`는 두 사본을 모두 준비한 뒤 설치 경로에 놓는다. 오류에 사본이 놓인 경로가 나오면
그 경로를 확인하고 이미 편집한 내용은 보존한다. 설치 경로가 비어 있는 대상만
`--target claude` 또는 `--target codex`로 다시 시도할 수 있다.

`find`, `review`, `plan`이 설계와 워커가 받는 스킬 본문을 어떻게 잇는지는 [스킬과 능력](skills-and-capabilities.md)에서
설명한다.

## 스킬을 읽는 순서

같은 이름의 스킬이 여러 곳에 있으면 `oah` 는 처음 찾은 사본을 쓴다.

1. 프로젝트의 `.claude/skills/` 나 `.agents/skills/` 사본.
2. oah 상태 폴더(저장소의 git 폴더 안, 작업 트리 밖)의 키트 캐시.
3. 사용자 폴더 `~/.claude/skills/`, `~/.agents/skills/` 사본, 그다음 플러그인 사본.

## 갱신을 안전하게 하는 방법

- **자동 갱신은 키트 캐시에만 쓴다.** 현재는 변경을 일으키는 `oah skills` 명령이 실행될 때, `[skills] update_interval_days`
  (기본 1일)마다 한 번까지 검사한다. 리스를 가진 작업이 있으면 기다리며, 유휴 확인부터 게시까지 상태 잠금을 쥐고
  있어 갱신 도중에 리스가 시작될 수 없다. `.oah/config.toml` 에 `auto_update = false` 를 두면 끈다.
  `oah start` 등 일반 변경 명령의 연결은 이 레인 병합 뒤 후속 작업이다. 그전에는 변경하는 스킬 명령이나
  `oah skills schedule install` 을 사용한다.
- **프로젝트 사본은 핀이다.** 추적되는 `.claude/skills/`, `.agents/skills/` 는 그 폴더에 자체 리스를 잡는
  `oah skills update --project` 로만 바뀐다.
  재설치는 기존 핀을 보존한다. 캐시가 앞서 있으면 `oah skills update --project` 를 실행한다.
- **전역 사본은 `--global` 과 확인으로만 바뀌며**, 예약 실행으로는 바뀌지 않는다.
- **한 사용자의 모든 스킬 설치와 갱신은 한 번에 하나씩 게시한다.** 프로젝트·전역·번들·키트 캐시 모두
  사용자 스킬 탐색과 같은 홈의 `~/.oah/skills-publish.lock` 하나를 유지한다. 저장소 상태 잠금을 먼저 잡고,
  준비 입력을 읽을 때와 재검증·교체·되돌림 때 게시 잠금을 잡는다. 준비 자체는 잠금 없이 진행한다.
  프로젝트 폴더와 전역 폴더가 심볼릭 링크나 Windows 정션으로 같은 실제 폴더를 가리켜도 함께 보호한다.
  서로 다른 OS 계정이 스킬 폴더 하나를 공유하는 경우에는 조정되지 않으므로
  명령을 따로 실행한다. 입력이 바뀌면 설치를 거부하거나 갱신을 보류하니 현재 사본을 기준으로 명령을 다시 실행한다.
  게시 잠금 대기 시간이 초과되면 다른 명령이 끝날 때까지 기다린 뒤 다시 실행한다.
- **가져오기는 허용된 환경 변수와 임시 홈만 사용한다.** 사용자 정보가 들어 있는 프록시 URL 은 거부한다.
  자격 증명이 포함되지 않은 프록시를 설정한 뒤 다시 실행한다.
- **항목을 묶어 두려면** `[skills]` 아래에 `pins = ["<name>"]` 를 둔다. unlazy 는 이 장치로 갱신하지 않으며,
  게이트 레인이 시험한 커밋으로 설치한다.
- **모든 갱신은 게시 전에 검사한다.** 라이선스는 SPDX id 와 본문이 같아야 하고, 스킬마다 적재되어야 하며
  (`name`·`description` 문자열이 있는 머리말, 풀리는 링크), 파일은 비밀값 할당·키 모양·개인정보 검사(설치되어 있으면 gitleaks 도)를
  통과해야 한다. 새 실행 파일, 바이너리 파일, 큰 크기 증가는 수상한 변경으로 본다.
  필수 메타데이터는 YAML 1.2 core 규칙에서 문자열이어야 한다. 숫자처럼 보이는 문구는 따옴표로 감싼다.
  Windows 장치 이름과 이식 가능한 경로의 충돌은 파일을 쓰기 전에 거부한다.
- **실패하거나 수상한 갱신은 마지막 정상 사본을 지키고** 이유와 함께 보고한다. 교체가 실패하면 이전 사본을 되돌린다.
  모든 결과는 이전·새 커밋, 시각, 이유와 함께 oah 상태 폴더의 `toolkit/updates.jsonl` 에 남는다.
- **MCP 템플릿 핀은 그대로 두고 알림만 보낸다.** `oah skills update`, `--check`, `--vendored`와 자동 검사는
  카탈로그 MCP 항목마다 npm 레지스트리(`registry.npmjs.org`, 추가로 허용하는 네트워크 주소 하나)에 최신 버전을
  묻는다. 스킬을 가져올 때와 같은 프록시 허용 규칙과 제한 시간을 쓴다. 새 버전이 있으면
  `OAH_MCP_UPDATE_AVAILABLE <name> <pinned> -> <latest>`와 두 가지 할 일을 보여 준다. 사용자는 원할 때 자기 MCP
  설정의 버전을 바꾸고, 키트 관리자는 템플릿과 카탈로그를 갱신한다. oah는 `mcp/`, 카탈로그, 사용자 MCP 설정을
  고치지 않는다. 알림은 상태 폴더의 `toolkit/updates.jsonl`에 `notice` 상태와 이전·새 버전으로 기록한다.
  `oah doctor`는 네트워크에 접속하지 않고 서버별 마지막 알림을 보여 준다. 일반 semver 버전만 출력하며 다른
  응답은 `unused(registry error)`, 연결 실패는 `unused(offline)`으로 표시한다. 둘 다 명령을 실패시키지 않는다.
- **키트 관리자는** 실제 키트 저장소의 로컬 설치에서 `oah skills update --vendored --yes` 를 실행한다.
  `skills/` 와 카탈로그에 자체 리스를 잡으므로 충돌하는 작업을 먼저 끝낸다.

## 번들 스킬 (`skills/` 에 그대로 포함)

OAH 1.7.8은 기존 선택·제외 규칙과 Codex 프로필 설정이 계속 적용되도록 `computer-use` 핀을 유지한다.
설치된 스킬은 사용자가 실행하는 Orca CLI에 포함된 가이드를 불러온다.

| 이름 | 출처 | 고정 커밋 | 라이선스 | 판정 | 설치 |
|---|---|---|---|---|---|
| `computer-use` | <https://github.com/stablyai/orca> `skills/computer-use` | `a0cd1644f320` | MIT | vendor, 선택 사용 | `oah skills install computer-use` |
| `orca-cli` | <https://github.com/stablyai/orca> `skills/orca-cli` | `bfa2379e8bb8` | MIT | vendor, 선택 사용 | `oah skills install orca-cli` |
| `orchestration` | <https://github.com/stablyai/orca> `skills/orchestration` | `bfa2379e8bb8` | MIT | vendor, 선택 사용 | `oah skills install orchestration` |
| `typesafe-ai` | <https://github.com/typesafe-ai/skills> `skills/typesafe-ai` | `302eea662c54` | MIT | vendor | `oah skills install typesafe-ai` |
| `skill-creator` | <https://github.com/anthropics/skills> `skills/skill-creator` | `c82f95bc9d46` | Apache-2.0 | vendor | `oah skills install skill-creator` |
| `mattpocock-skills` | <https://github.com/mattpocock/skills> `skills` | `b2fb44151ea2` | MIT | vendor | `oah skills install mattpocock-skills` |
| `codex-plugin-cc` | <https://github.com/openai/codex-plugin-cc> `plugins/codex` | `db52e28f4d9d` | Apache-2.0 | vendor | `oah skills install codex-plugin-cc` |
| `ponytail` | <https://github.com/DietrichGebert/ponytail> `skills` | `ebd8654c2c62` | MIT | vendor | `oah skills install ponytail` |
| `humanize-korean` | <https://github.com/epoko77-ai/im-not-ai> `skills`, `scripts`, `agents`, `.claude-plugin` | `382d899021b4` | MIT | vendor, 선택 사용, regional: Korean (다음 작업에만 고름: korean-prose) | `oah skills install humanize-korean` |

## 연결 스킬·플러그인

| 이름 | 출처 | 버전 | 라이선스 | 판정 | 설치 | 연결로 두는 이유 |
|---|---|---|---|---|---|---|
| `unlazy` | <https://github.com/Leonxlnx/unlazy> | 2.1.0 (16671491f667) | MIT | link | oah init --with-unlazy installs unlazy at the commit and scripts digest that lane P5 contract-tests (available once P5 lands); upstream: https://github.com/Leonxlnx/unlazy | 게이트가 쓰는 운영 의존성이라 P5 가 계약 시험한 핀으로만 설치하고 자동 갱신하지 않는다. 저장소의 테스트 파일에 절대 홈 경로가 있어 이 키트의 개인정보 검사도 통과하지 못하며, 번들 파일은 고치지 않는다. |
| `superpowers` | <https://github.com/obra/superpowers> | 7.0.0 (bb92a7774141) | MIT | link | Claude Code 에 입력: `/plugin install superpowers@claude-plugins-official` | 스킬 파일 두 개(토큰 변수 대입, 절대 홈 경로)가 고치지 않은 상태로는 이 키트의 개인정보 검사를 통과하지 못해 연결로 둔다. |
| `graphify` | <https://github.com/Graphify-Labs/graphify> | 0.9.93 (PyPI graphifyy) | Apache-2.0 | link | `pipx install graphifyy`<br>`graphify install` | 업스트림에 스킬 폴더가 없고 CLI 가 템플릿에서 스킬을 써 넣으므로, 고치지 않고 번들할 대상이 없다. |
| `vercel-react-best-practices` | <https://github.com/vercel-labs/agent-skills> | 1.0.0 (063bee94c3f4) | NOASSERTION | link | `npx skills add vercel-labs/agent-skills` | 업스트림이 라이선스를 밝히지 않아 키트가 재배포할 수 없다. |
| `docx` | <https://github.com/anthropics/skills> | main (dbd4588f9e10) | LicenseRef-Anthropic-Proprietary | link | Claude Code 에 입력: `/plugin marketplace add anthropics/skills`<br>Claude Code 에 입력: `/plugin install document-skills@anthropic-agent-skills` | 라이선스가 독점이라 키트가 재배포할 수 없다. Claude Code 플러그인 마켓에서 설치한다. |
| `pdf` | <https://github.com/anthropics/skills> | main (dbd4588f9e10) | LicenseRef-Anthropic-Proprietary | link | Claude Code 에 입력: `/plugin marketplace add anthropics/skills`<br>Claude Code 에 입력: `/plugin install document-skills@anthropic-agent-skills` | 라이선스가 독점이라 키트가 재배포할 수 없다. Claude Code 플러그인 마켓에서 설치한다. |
| `pptx` | <https://github.com/anthropics/skills> | main (dbd4588f9e10) | LicenseRef-Anthropic-Proprietary | link | Claude Code 에 입력: `/plugin marketplace add anthropics/skills`<br>Claude Code 에 입력: `/plugin install document-skills@anthropic-agent-skills` | 라이선스가 독점이라 키트가 재배포할 수 없다. Claude Code 플러그인 마켓에서 설치한다. |
| `xlsx` | <https://github.com/anthropics/skills> | main (dbd4588f9e10) | LicenseRef-Anthropic-Proprietary | link | Claude Code 에 입력: `/plugin marketplace add anthropics/skills`<br>Claude Code 에 입력: `/plugin install document-skills@anthropic-agent-skills` | 라이선스가 독점이라 키트가 재배포할 수 없다. Claude Code 플러그인 마켓에서 설치한다. |
| `lazycodex` | <https://github.com/code-yeongyu/oh-my-openagent> | 5.1.40 | LicenseRef-Sustainable-Use-1.0 | link | `npx lazycodex-ai install` | 소스 공개 라이선스(Sustainable Use 1.0)는 오픈소스 라이선스가 아니어서 키트가 재배포하지 않는다. |

## MCP 서버

context7은 코딩 에이전트가 요청할 때 최신 라이브러리·프레임워크 문서를 제공한다. 문서는 context7 서비스에서
오므로 최신 내용을 받는다. 템플릿이 고정하는 것은 서비스와 통신하는 작은 클라이언트 패키지뿐이며,
`CONTEXT7_API_KEY`는 선택 사항이다. npm에 새 클라이언트가 나오면 `oah skills update`가
`OAH_MCP_UPDATE_AVAILABLE`과 MCP 설정에서 바꿀 버전을 알려 준다. oah가 핀을 대신 고치지는 않는다.

| 이름 | 출처 | 버전 | 라이선스 | 판정 | 설치 |
|---|---|---|---|---|---|
| `context7` | <https://github.com/upstash/context7> | `@upstash/context7-mcp@4.9.7` | MIT | template | `mcp/claude/context7.json`, `mcp/codex/context7.toml` |
| `mcp-openai` | <https://github.com/mzxrai/mcp-openai> | `@mzxrai/mcp-openai@0.1.1` | MIT | template | `mcp/claude/mcp-openai.json`, `mcp/codex/mcp-openai.toml` |
| `aside` | <https://aside.com/> | CLI 1.26.1010.1739 | LicenseRef-Proprietary | link | <https://aside.com/download> 에서 받은 뒤 `aside mcp` 로 등록한다 |
| `context-mode` | <https://github.com/mksglu/context-mode> | `2.2.20` (npm `context-mode@2.2.20`) | Elastic-2.0 | link | `npm install -g context-mode@2.2.20` 설치 뒤 `oah context-mode on --dry-run` / `--yes`로 선택 등록(옵션 A: `PreToolUse` 훅 OFF, `context-mode setup` 금지, URL fetch 미사용, 증거 명령 원출력 보존) |
| `openaiDeveloperDocs` | <https://developers.openai.com/mcp> | 호스팅 서비스 | NOASSERTION | link | `codex mcp add openaiDeveloperDocs --url https://developers.openai.com/mcp` |

## 명령줄 도구

| 이름 | 출처 | 버전 | 라이선스 | 판정 | 설치 (macOS · Windows 명령은 `oah doctor` 가 알려 줌) |
|---|---|---|---|---|---|
| `git` | <https://github.com/git/git> | 2.50.1 (Apple Git-155) | GPL-2.0-only | link | xcode-select --install (or: brew install git) |
| `gh` | <https://github.com/cli/cli> | 2.91.0 | MIT | link | brew install gh |
| `node` | <https://github.com/nodejs/node> | v24.6.0 | MIT | link | brew install node |
| `npm` | <https://github.com/npm/cli> | 11.5.1 | Artistic-2.0 | link | ships with node |
| `npx` | <https://github.com/npm/cli> | 11.5.1 | Artistic-2.0 | link | ships with node |
| `pnpm` | <https://github.com/pnpm/pnpm> | 10.32.1 | MIT | link | npm install -g pnpm (or: corepack enable pnpm) |
| `uv` | <https://github.com/astral-sh/uv> | 0.12.17 | MIT OR Apache-2.0 | link | brew install uv |
| `python3` | <https://github.com/python/cpython> | 3.14.4 | PSF-2.0 | link | brew install python@3.14 |
| `claude` | <https://github.com/anthropics/claude-code> | 2.1.309 | LicenseRef-Anthropic-Commercial | link | npm install -g @anthropic-ai/claude-code |
| `codex` | <https://github.com/openai/codex> | codex-cli 0.163.0 | Apache-2.0 | link | npm install -g @openai/codex (or: brew install --cask codex) |
| `gitleaks` | <https://github.com/gitleaks/gitleaks> | 8.30.1 | MIT | link | brew install gitleaks |
| `graphify` | <https://github.com/Graphify-Labs/graphify> | 0.9.93 (PyPI graphifyy) | Apache-2.0 | link | pipx install graphifyy (or: uv tool install graphifyy) |
| `aside` | <https://aside.com/> | 1.26.1010.1739 | LicenseRef-Proprietary | link | Download from https://aside.com/download |
| `orca` | <https://github.com/stablyai/orca> | 1.4.237 | MIT | link | Download from https://github.com/stablyai/orca/releases (note: the Homebrew cask named 'orca' is a different project) |
| `jq` | <https://github.com/jqlang/jq> | 1.8.1 | MIT | link | brew install jq |
| `rg` | <https://github.com/BurntSushi/ripgrep> | 15.2.0 | Unlicense OR MIT | link | brew install ripgrep |
| `context-mode` | <https://github.com/mksglu/context-mode> | 2.2.20 | Elastic-2.0 | link | npm install -g context-mode@2.2.20 (옵션 A stdio MCP 전용 · `context-mode setup` 실행 금지) |

## 제외 항목

소유자 전용·비공개 스킬, 계정에 묶인 커넥터, 다른 제품 안에 들어 있는 도구는 키트에 넣지 않는다. 개수만 적는다.

| 분류 | 제외 개수 |
|---|---|
| 스킬 | 13 |
| 플러그인 | 4 |
| MCP 서버 | 4 |
| 명령줄 도구 | 0 |
