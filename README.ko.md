<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-ko-dark.svg">
    <img src="docs/assets/banner-ko-light.svg" alt="Open Agent Harness. 에이전트 감시는 끝, 믿고 맡기세요. 규칙, 경로 리스, 검증 게이트가 환경을 알아서 지킵니다. macOS, Windows 및 Linux용 OAH 데스크톱." width="100%">
  </picture>
</p>

<p align="center">
  <a href="https://oah.rodeo/ko/"><img src="docs/assets/badge-website.svg" alt="웹사이트: oah.rodeo"></a>
  <a href="https://github.com/KenSuh/open-agent-harness/actions/workflows/ci.yml"><img src="https://github.com/KenSuh/open-agent-harness/actions/workflows/ci.yml/badge.svg?event=pull_request" alt="CI status"></a>
  <a href="LICENSE"><img src="docs/assets/badge-license.svg" alt="License: MIT"></a>
  <img src="docs/assets/badge-macos.svg" alt="macOS 13+">
  <img src="docs/assets/badge-windows.svg" alt="Windows 11, native">
  <img src="docs/assets/badge-linux.svg" alt="Linux x86_64">
</p>

<p align="center"><a href="README.md">English</a> · <strong>한국어</strong></p>

# open-agent-harness (`oah`)

**`v1.9.10` · `100% Pure Rust` · `macOS / Windows / Linux`** — **에이전트 감시는 끝, 믿고 맡기세요.** 워커가 잘 돌고 있는지, 코드를 망치지 않았는지 일일이 들여다볼 필요 없습니다. 토큰 0원 내장 Rust 자동 Supervisor, 결정적 영향 지도, 경로 예약 리스, 증거 게이트가 환경을 알아서 지킵니다. **Orca, tmux, VS Code, Cursor, 단독 터미널** 어디서든 **로그인된 에이전트 하나만 있으면** 바로 시작할 수 있습니다.

<p>
  <a href="https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.10/OAH_1.9.10_aarch64.dmg"><img src="docs/assets/badge-download-macos.png" width="208" alt="macOS 13 이상 Apple Silicon Mac용 OAH 다운로드"></a>
  <a href="https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.10/OAH_1.9.10_x64-setup.exe"><img src="docs/assets/badge-download-windows.png" width="208" alt="Windows 11 x64용 OAH 다운로드"></a>
  <a href="https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.10/OAH_1.9.10_amd64.AppImage"><img src="docs/assets/badge-download-linux.png" width="208" alt="Linux x86_64 AppImage용 OAH 다운로드"></a>
</p>

[빠른 설치](#데스크톱-앱) · [원샷 설정 프롬프트](#데스크톱-앱-경로-팀-구성하기) · [자동 Supervisor](#자동-supervisor-동작-원리) · [토큰 80% 절감](#oah가-토큰과-시간을-최대-80-줄이는-방법) · [작업 흐름](#어떻게-동작하는가) · [문서](#문서) · [릴리스 노트](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.10) · [SHA256SUMS](https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.10/SHA256SUMS) · [♡ GitHub Sponsors 후원](https://github.com/sponsors/KenSuh)

---

## 빠른 설치

### 데스크톱 앱

`PATH`에 [Git 2.31 이상](https://git-scm.com/downloads)만 있으면 됩니다(`git --version`) — **Python 런타임 불필요**. 실행 전에 [`SHA256SUMS`](https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.10/SHA256SUMS)로 체크섬을 확인하세요.

| 플랫폼 | 다운로드 및 해시 검증 | 첫 실행 및 CLI 안내 |
|---|---|---|
| **macOS** (Apple Silicon, 13+) | [`OAH_1.9.10_aarch64.dmg`](https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.10/OAH_1.9.10_aarch64.dmg) · `shasum -a 256` | **응용 프로그램**으로 복사. ad hoc 서명 앱이므로 처음 한 번 **시스템 설정 → 개인정보 보호 및 보안 → 그래도 열기** 허용. [macOS 안내](docs/ko/install-macos.md) |
| **Windows** (Windows 11 x64) | [`OAH_1.9.10_x64-setup.exe`](https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.10/OAH_1.9.10_x64-setup.exe) · `Get-FileHash -Algorithm SHA256` | 미서명 NSIS 설치 파일. 해시 확인 후 SmartScreen에서 **추가 정보 → 실행** 선택. [Windows 안내](docs/ko/install-windows.md) |
| **Linux** (`x86_64`) | [`OAH_1.9.10_amd64.AppImage`](https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.10/OAH_1.9.10_amd64.AppImage) · [`.deb` / `.tar.gz`](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.10) · `sha256sum` | `.deb`은 `/usr/bin/oah` 자동 설치, `.AppImage`는 `~/.oah/bin`을 `PATH`에 추가하거나 단독 CLI `.tar.gz` 사용. [Linux 안내](docs/ko/install-linux.md) |

- **터미널 CLI** — OAH 데스크톱 **설정 → 일반 → 터미널 명령 → 'oah' CLI를 PATH에 설치**(또는 `cargo build --release -p oah-cli` 소스 빌드) 후 `oah --version`(`oah 1.9.10`)으로 확인합니다.
- **앱 업데이트** — **설정 → 일반 → 앱 업데이트 확인 → 설치 후 다시 시작**에서 서명 검증 후 자동 업데이트합니다.

---

## 처음 실행과 원샷 에이전트 설정

### 데스크톱 앱 경로: 팀 구성하기

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/desktop-v1.7.11/start-dark-ko.jpg">
  <img src="docs/assets/desktop-v1.7.11/start-ko.jpg" alt="OAH 데스크톱 시작 화면. 프로젝트 열기, 첫 설정 세 단계, 예제 서점 프로젝트를 이어서 열 수 있는 카드가 보입니다." width="960">
</picture>

1. **OAH 데스크톱에서 프로젝트 열기** — **시작 → 프로젝트 열기…**에서 Git 폴더를 열고, **첫 설정**에서 에이전트 로그인을 확인한 뒤 **규칙 적용**으로 `AGENTS.md`와 `.oah/config.toml`을 동기화합니다.
2. **평소 쓰는 에이전트 아무거나 열고 원샷 프롬프트 붙여넣기** — Claude Code, Codex, Antigravity, Gemini CLI, Cursor, Copilot, OpenCode 등에서 같은 프로젝트를 열고 아래 프롬프트를 그대로 실행하세요.

```text
이 프로젝트의 OAH 규칙과 AGENTS.md를 읽고, 프로젝트가 미초기화 상태면 `oah init`을 실행해 줘. 빠진 OAH 기본 스킬과 MCP 서버(Supervisor 직접 제어용 `oah mcp serve`, 선택형 `context-mode` 옵션 A PreToolUse OFF 및 Aside)를 점검·설정하고 `oah supervisor status`로 정상 동작을 확인해 줘. 전역 설치나 설정 변경 전에는 먼저 내 확인을 받아 줘.
```

3. **평소 말로 작업 시작** — “로그인 기능을 oah로 만들어 줘.” → “리뷰 끝났어? 게이트 다 통과했어?” → “이 버전을 반영해 줘.”

---

## 자동 Supervisor 동작 원리

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme-v1.9.0/supervisor-2layer-ko-dark.svg">
  <img src="docs/assets/readme-v1.9.0/supervisor-2layer-ko-light.svg" alt="로그인된 아무 에이전트나 Root로 쓰면 내장 Rust 데몬이 토큰 0원으로 규칙 주입·리스·무인 감시를 맡는다." width="100%">
</picture>

- **Supervisor가 자동으로 연결되나요?** 네. **경로 A(CLI·훅)**는 Orca, tmux, VS Code, Cursor, 단독 터미널에서 `oah start`, `oah checkin`, `oah finish` 실행 시 자동 연결됩니다. **경로 B(MCP 직접 제어)**는 `oah mcp serve`로 6개 정본 도구(`oah_worker_spawn`, `oah_worker_status`, `oah_worker_watch`, `oah_lease_status`, `oah_rule_bundle`, `oah_evidence_check`)와 실시간 알림을 제공하며 위 원샷 프롬프트로 한 번에 등록됩니다.
- **어떤 에이전트든 Root / Supervisor로 고를 수 있나요?** 네. **2계층**은 토큰 비용 0의 Pure Rust 데몬이 기계적 감독을 맡고, **1계층**은 로그인된 아무 에이전트(`Claude`, `Codex`, `Antigravity`, `Gemini`, `Cursor`, `Copilot`, `OpenCode`, `Grok` 또는 커스텀)를 Root로 선택합니다. **에이전트 1개만 있어도** Root·Worker를 겸임하며, 여러 에이전트가 있으면 `oah_worker_spawn(engine: "...")`로 구현·리뷰·수정을 분산합니다.
- **규칙·도구 누락 제로** — 실행되거나 체크인한 모든 워커에 SHA-256 고정 프로젝트 규칙, `SKILL.md` 스킬, 선택 MCP(`context-mode` 옵션 A `PreToolUse` OFF, Aside, 위키·영향 지도), 자동 추론 강도 상한(`effort <= high`), 리스 범위, 원출력 증거 규율이 자동 주입됩니다.
- **이벤트 기반 워치독** — 폴링 폭주 없는 OS/Tokio 이벤트로 멈춤·오류 종료·리스 만료를 감지해 Root와 OAH 데스크톱에 실시간 알림을 보내고, 유휴 시 자동 종료합니다(`--no-supervisor`로 비활성화 가능). ([v1.9.0 Supervisor 설계 문서](docs/design/v1.9.0-auto-supervisor.md))

---

## OAH가 토큰과 시간을 최대 80% 줄이는 방법

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme-v1.9.0/search-methods-ko-dark.svg">
  <img src="docs/assets/readme-v1.9.0/search-methods-ko-light.svg" alt="단순 grep과 전체 파일 읽기 대신 gbrain·Graphify·oah impact 3계층 탐색으로 토큰과 시간을 최대 80% 줄인다." width="100%">
</picture>

| 파이프라인 | OAH 3계층 탐색 | 단순 `grep`·전체 읽기 대비 장점 |
|---|---|---|
| **프로젝트 위키** | `gbrain`(BM25 + 로컬 `bge-m3` 벡터) → `Graphify`(`path` / `explain`) → 인용 노트 직접 읽기 | 용어나 파일명이 바뀌어도 의미 기반으로 과거 결정을 찾고, 오래된 대화 로그 재독을 없앱니다. |
| **코드·DB 영향 지도** | `oah impact`(`pin` / `exec` / `link`) → `--call-sites`(컴파일러 TS 호출부) & `db_table:` / `db_routine:` → 표적 읽기 | 실제 호출부·SQL 트리거·RLS와 재실행할 게이트만 정확히 뽑아 무관한 테스트를 생략합니다. |

---

## 이 프로젝트의 목적

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/features-ko-dark.svg">
  <img src="docs/assets/features-ko-light.svg" alt="영향 지도, 경로를 예약하는 리스, 선택형 판정기 TypeSafe Jev가 구현과 검토를 돕는다. 사용자는 단계마다 에이전트를 고른다. 게이트와 위키에 증거와 결정을 남긴다. 판단이 필요할 때 답하고 반영 전에 확인한다." width="100%">
</picture>

- **[영향 지도](docs/ko/concepts.md#영향-지도) & [프로젝트 위키](docs/ko/concepts.md#프로젝트-위키)** — 변경이 닿는 코드·SQL 객체·게이트와 설계 결정 이유를 Pure Rust로 로컬에서 추적합니다.
- **[리스](docs/ko/concepts.md#리스) & [증거 게이트](docs/ko/concepts.md#게이트)** — 작업 경로를 예약해 충돌을 막고, “완료”를 기록된 통과 증거로 검증합니다.
- **[구현·리뷰·수정](docs/ko/concepts.md#리뷰-루프와-수정) + Pure Rust 로컬 라우터 & 선택형 [TypeSafe Jev](docs/ko/how-it-works.md#선택형-판정기-jev)** — 반복 문제나 설계 선택이 나오면 멈추고 묻습니다. 내장 `<1ms` 15차원 Pure Rust 로컬 라우터가 로그인된 에이전트·지원 모델·추론 강도(상한 `high`)를 Fail-closed로 선택하며, 선택형 Jev는 스킬 선택(`skill-route`)과 영향 지도 재순위에만 사용됩니다.

---

## 어떻게 동작하는가

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/how-it-works-v1-ko-dark.svg">
  <img src="docs/assets/how-it-works-v1-ko-light.svg" alt="변경을 요청하면 설치된 규칙에 따라 의도와 범위, 리스, 영향 지도를 준비한다. 배정한 에이전트가 구현하고 검토하고 고친다. 게이트에 검사 결과를, 위키에 결정을 남긴다. 사용자는 판단이 필요할 때 답하고 반영 전에 확인한다. Jev는 선택 사항이다. 안내형 설계는 선택한 에이전트와 100% Pure Rust oah design CLI를 사용한다." width="100%">
</picture>

### 안내형 설계

[안내형 설계](docs/ko/skills-and-capabilities.md#안내형-설계)

### 데스크톱 시각 탐색기 (위키 그래프 & DB 연결 지도)

OAH 데스크톱 상단에서 **위키 그래프**와 **DB 연결 지도**를 바로 열어 프로젝트 노트 링크와 SQL 테이블·루틴·권한·트리거의 연결 근거를 시각적으로 확인합니다.

| 위키 그래프 | DB 연결 지도 |
|---|---|
| [![OAH 데스크톱의 위키 연결지도 화면. 프로젝트 노트 간 링크와 연결 근거를 보여 줍니다.](docs/assets/desktop-v1.7.16/wiki-graph-ko.jpg)](docs/assets/desktop-v1.7.16/wiki-graph-ko.jpg) | [![OAH 데스크톱의 DB 영향지도 화면. SQL 테이블, 루틴, 연결 관계와 근거를 보여 줍니다.](docs/assets/desktop-v1.7.16/db-map-ko.jpg)](docs/assets/desktop-v1.7.16/db-map-ko.jpg) |

---

## 문서

| 문서 | 다루는 내용 |
|---|---|
| [v1.9.0 자동 Supervisor 설계](docs/design/v1.9.0-auto-supervisor.md) | 2계층 아키텍처, `oah mcp serve`, `oah checkin`, 워치독, 로컬 IPC 보안. |
| [명령 안내](docs/ko/commands.md) | 네이티브 Rust `oah` CLI 명령, `--call-sites`, `oah impact`, 스킬, Supervisor 제어. |
| [동작 방식](docs/ko/how-it-works.md) · [따라 하기 예제](examples/hello-oah/README.ko.md) | 전체 작업 흐름, 요구 사항, 단계별 예제 실습. |
| [개념](docs/ko/concepts.md) · [스킬과 능력](docs/ko/skills-and-capabilities.md) | 리스, 패킷, 추론 강도 상한, 안내형 설계, 스킬 검토, 관리 입장 규칙. |
| [설치: macOS](docs/ko/install-macos.md) · [Windows](docs/ko/install-windows.md) · [Linux](docs/ko/install-linux.md) | 플랫폼별 데스크톱·CLI 설치, `PATH` 등록, 검증 안내. |
| [문제 해결](docs/ko/troubleshooting.md) · [키](docs/ko/keys.md) · [업그레이드](docs/ko/upgrade.md) | `OAH_*` 거절 코드, 선택형 API 키, 버전 업그레이드 안내. |
| [툴킷](docs/ko/toolkit.md) · [동반 앱](docs/ko/companions.md) · [CI 스타터](docs/ko/ci-starter.md) | 동봉 스킬, MCP 템플릿, Orca/Aside 동반 앱, `oah ci init`. |
| [릴리스 기록](docs/ko/release-history.md) · [프로젝트 계획](docs/ko/PLAN.md) · [oah.rodeo](https://oah.rodeo/ko/) | 이전 버전 변경 사항, 로드맵, 공식 웹사이트. |

<details>
<summary>v0.4.0 릴리스 기록 링크</summary>

## v0.4.0의 새 기능

당시 추가된 기능과 `OAH_SKILLS_BUDGET_EXCEEDED` 오류는 [v0.4.0 릴리스 기록](docs/ko/release-history.md#v040의-새-기능)에서 확인할 수 있습니다. 현재 규칙은 [일반 작업과 관리 입장](docs/ko/skills-and-capabilities.md#일반-작업과-관리-입장)을 참고하세요.

</details>

---

## 개발, 보안 및 라이선스

- **개발** — 테스트, CI, 개인정보 스캔 규칙은 [기여 안내](CONTRIBUTING.md)와 [개발 검사](docs/ko/how-it-works.md#개발)를 참고하세요.
- **보안** — API 키, 토큰, 비밀번호, 쿠키, OAuth 시크릿, 계정 식별자는 저장소·이력·릴리스·로그 어디에도 넣지 않습니다. [보안 정책](SECURITY.md) · [보안 규칙](docs/ko/how-it-works.md#보안)
- **라이선스** — [MIT 라이선스](LICENSE)(copyright open-agent-harness contributors). `skills/`의 동봉 스킬은 원본 라이선스를 따르며 다이어그램은 MIT 라이선스인 diagram-design 템플릿을 바탕으로 만들었습니다. [제3자 고지](THIRD_PARTY_NOTICES.md)
