<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-ko-dark.svg">
    <img src="docs/assets/banner-ko-light.svg" alt="Open Agent Harness. AI 개발팀 구성하기. Git 프로젝트를 열고 역할을 배정한 뒤 규칙을 동기화합니다. 선택한 에이전트 도구에서 작업을 시작합니다. macOS 및 Windows용 OAH 데스크톱." width="100%">
  </picture>
</p>

<p align="center">
  <a href="https://oah.rodeo/ko/"><img src="docs/assets/badge-website.svg" alt="웹사이트: oah.rodeo"></a>
  <a href="https://github.com/KenSuh/open-agent-harness/actions/workflows/ci.yml"><img src="https://github.com/KenSuh/open-agent-harness/actions/workflows/ci.yml/badge.svg?event=pull_request" alt="CI status"></a>
  <a href="LICENSE"><img src="docs/assets/badge-license.svg" alt="License: MIT"></a>
  <img src="docs/assets/badge-macos.svg" alt="macOS 13+">
  <img src="docs/assets/badge-windows.svg" alt="Windows 11, native">
</p>

<p align="center"><a href="README.md">English</a> · <strong>한국어</strong></p>

# open-agent-harness (`oah`)

**OAH 데스크톱에서 프로젝트에 맞는 AI 개발팀을 구성하세요.** Git 프로젝트를 열고 첫 설정을 따라가면 프로젝트 준비 상태, 에이전트별 작업 범위, 증거가 남은 검사를 한곳에서 확인할 수 있습니다.

**OAH 데스크톱 v1.9.0 다운로드**

<p>
  <a href="https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.0/OAH_1.9.0_aarch64.dmg"><img src="docs/assets/badge-download-macos.png" width="208" alt="macOS 13 이상 Apple Silicon Mac용 OAH 다운로드"></a>
  <a href="https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.0/OAH_1.9.0_x64-setup.exe"><img src="docs/assets/badge-download-windows.png" width="208" alt="Windows 11 x64용 OAH 다운로드"></a>
</p>

<a name="v171-스킬플러그인과-github-인기-저장소"></a>

[데스크톱 설치](#데스크톱-앱) · [첫 설정과 에이전트 요청](#데스크톱-앱-경로-팀-구성하기) · [v1.9.0 새 기능](#v190의-새-기능) · [계층 탐색 vs. grep](#계층-탐색-vs-단순-grep전체-읽기) · [프로젝트 도구](#프로젝트-도구-설정하기) · [스킬 관리](#데스크톱에서-스킬-찾기-설치-갱신) · [플러그인 관리](docs/ko/release-history.md#v171-스킬플러그인과-github-인기-저장소) · [릴리스 노트](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.0) · [체크섬](https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.0/SHA256SUMS) · [네이티브 CLI](#소스-cli)

## 설치

### 데스크톱 앱

[Git 2.31 이상](https://git-scm.com/downloads)이 `PATH`에 등록돼 있어야 하며(`git --version`으로 확인), 내 컴퓨터에 로컬 Git 저장소가 필요합니다.

1. **다운로드와 체크섬 검증.** [v1.9.0 다운로드](#open-agent-harness-oah)에서 설치 파일과 [`SHA256SUMS`](https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.0/SHA256SUMS)를 받고, 실행 전에 반드시 체크섬을 확인하세요.
   - **macOS (Apple Silicon, macOS 13+)** — 터미널에서 `shasum -a 256 OAH_1.9.0_aarch64.dmg`를 실행해 `SHA256SUMS`와 일치하는지 확인합니다.
   - **Windows (Windows 11 x64)** — PowerShell에서 `Get-FileHash -Algorithm SHA256 .\OAH_1.9.0_x64-setup.exe`를 실행해 `SHA256SUMS`와 일치하는지 확인합니다.
2. **설치 후 처음 실행하기.**
   - **macOS.** 검증한 DMG를 열고 OAH를 **응용 프로그램** 폴더로 옮긴 뒤 실행합니다. 앱은 ad hoc 서명(Apple 미공증) 상태이므로 처음 실행이 막힐 수 있습니다. 이 경우 **시스템 설정 → 개인정보 보호 및 보안 → 그래도 열기**를 눌러 확인하세요. 이 Mac은 OAH에 대한 선택을 기억합니다. [앱 열기에 관한 Apple 안내](https://support.apple.com/ko-kr/102445)
   - **Windows.** 검증한 NSIS 설치 파일(`OAH_1.9.0_x64-setup.exe`)을 실행합니다. 서명되지 않은 설치 파일이므로 Microsoft Defender SmartScreen 경고(“Windows의 PC 보호” / 알 수 없는 앱)가 표시될 수 있습니다. `SHA256SUMS` 해시 일치를 확인한 뒤 **추가 정보(More info) → 실행(Run anyway)**을 누르세요(조직 정책에 따라 설치가 제한될 수 있습니다). 실행 시 2.31 미만의 Git이 감지되면 OAH가 설치된 버전과 필요한 버전을 안내한 뒤 종료하므로 Git for Windows를 업데이트하고 다시 열어 주세요.

이미 OAH를 사용 중이면 **설정 → 일반 → 앱 업데이트 확인**에서 **설치 후 다시 시작**을 누르세요. OAH가 배포 서명을 검증한 뒤 업데이트를 설치합니다. v1.2.0 이전 버전을 사용 중이면 최신 설치 파일을 받으세요. 터미널에서 네이티브 CLI를 직접 쓰려면 [네이티브 CLI](#소스-cli)([macOS 안내](docs/ko/install-macos.md) · [Windows 안내](docs/ko/install-windows.md) · [Linux 안내](docs/ko/install-linux.md))를 참고하세요.

## 처음 실행하기

### 데스크톱 앱 경로: 팀 구성하기

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/desktop-v1.7.11/start-dark-ko.jpg">
  <img src="docs/assets/desktop-v1.7.11/start-ko.jpg" alt="OAH 데스크톱 시작 화면. 프로젝트 열기, 첫 설정 세 단계, 예제 서점 프로젝트를 이어서 열 수 있는 카드가 보입니다." width="960">
</picture>

**설정 → 일반**에서 앱 언어와 테마를 고른 뒤, 아래 네 단계를 따라 프로젝트를 연결하고 에이전트와 작업을 시작하세요.

1. **OAH 데스크톱에서 프로젝트 열기.** **시작 → 프로젝트 열기…**에서 이 컴퓨터의 Git 작업 폴더를 고릅니다. 최근 프로젝트는 **이 프로젝트 이어서 하기**나 **기억된 프로젝트**에서 열 수 있습니다.
2. **에이전트와 로그인 확인하기.** **첫 설정**에는 이 프로젝트에서 필요한 에이전트와 조치가 표시됩니다.
   **상세보기**에서 로그인 방법을 확인하세요. 필요한 에이전트가 없으면 설치한 뒤 다시 확인하거나 배정을 바꿀 수
   있습니다. **모든 에이전트**에서 각 도구의 기능 8개와 이 컴퓨터에서 확인한 결과를 볼 수 있습니다.
   **OpenCode** 카드에서는 저장된 연결과 기본 모델을 확인할 수 있습니다. 이때 OpenCode 백그라운드 서비스가 시작될 수 있습니다.

   [![OAH 데스크톱 첫 설정의 에이전트와 로그인 단계. 배정된 에이전트와 로그인 상태, 필요한 조치가 보입니다.](docs/assets/desktop-v1.7.11/first-setup-ko.jpg)](docs/assets/desktop-v1.7.11/first-setup-ko.jpg)

3. **프로젝트 규칙 적용하기.** **다음: 프로젝트 규칙**에서 바뀔 파일(`AGENTS.md`, `.oah/config.toml` 및 에이전트 지침 파일)과 단계 배정을 살펴보고 **규칙 적용** 또는 **나중에 하기**를 고릅니다. 커밋하기 전에 작업 폴더의 변경 내용을 확인하세요. Gemini CLI를 설치한 뒤 `GEMINI.md`가 없다면 에이전트를 다시 확인하고 규칙 미리 보기를 엽니다.
4. **아무 에이전트나 열어 스킬·MCP·플러그인 설치와 프로젝트 설정 요청하기.** **준비 결과**에서 위키와 영향 지도의 상태를 확인하고 **다음 할 일 보기**를 누릅니다. 그다음 평소 사용하는 에이전트(**Claude Code**, **Codex**, **Antigravity** 등) 아무거나 열고 같은 프로젝트에서 아래 프롬프트를 그대로 붙여넣으세요. 적용된 OAH 규칙이 에이전트의 다음 단계를 자동으로 안내합니다.
   - *원샷 설치·설정 (스킬 · MCP · 플러그인 · 규칙)* — “이 프로젝트의 OAH 규칙과 `AGENTS.md`를 읽고, 이 컴퓨터와 프로젝트에 빠진 OAH 기본 스킬, 권장 선택 MCP(`context-mode`, Aside 등), 필요한 플러그인, 프로젝트 규칙을 한 번에 점검해서 설치·설정해 줘. 전역 설치나 설정 변경 전에는 먼저 내 확인을 받아 줘.”
   - *기능 구현·수정 시작* — “로그인 기능을 oah로 만들어 줘.”
   - *리뷰와 검사 통과 확인* — “리뷰 끝났어? 게이트 다 통과했어?”
   - *결과 확인 후 반영* — “이 버전을 반영해 줘.” (결과와 검사를 직접 확인한 뒤 요청하세요.)

**담당을 바꾸려면 팀워크플로우를 엽니다.** **프로젝트 문답형 설계**에서 대화할 에이전트를 고르고 **기능별 작업 흐름**에서
설계·패킷, 구현, 리뷰, 수정 담당을 배정합니다. **기본 역할 배정**이나 **조사와 구현**은 미리 확인한 뒤 적용할 수 있습니다.
기능별 배정은 `.oah/config.toml`에 저장됩니다. 구현과 리뷰를 서로 다른 에이전트에 맡기려면
**리뷰** 카드의 **선택한 단계와 다른 에이전트 사용**에서 **구현** 체크를 유지하세요. [안내형 설계 사용법](docs/ko/skills-and-capabilities.md#안내형-설계)

[![OAH 데스크톱 팀워크플로우에서 프로젝트 문답형 설계와 기능별 담당을 확인하는 화면.](docs/assets/desktop-v1.7.11/team-workflow-ko.jpg)](docs/assets/desktop-v1.7.11/team-workflow-ko.jpg)

**조사와 구현** 미리보기에서는 Gemini CLI를 사용할 수 있으면 기능 설계 담당으로 먼저 제안한다.
설치된 다른 에이전트로 바꿀 수 있다. Gemini CLI 로그인은 터미널에서 `gemini`를 실행해 확인한다.
Google 로그인에 성공한 뒤 Code Assist 라이선스나 프로젝트 권한 오류가 나오면 Google Cloud 관리자에게
구독과 프로젝트 권한을 확인해 달라고 요청한다. 개인 Google 계정은 Google의 최신 전환 안내를 확인한다.
Antigravity가 설치돼 있으면 워크플로 에이전트로 선택할 수 있다.
[Code Assist 라이선스](https://docs.cloud.google.com/gemini/docs/codeassist/manage-licenses?hl=ko) · [Antigravity CLI 전환 안내](https://developers.googleblog.com/an-important-update-transitioning-gemini-cli-to-antigravity-cli/)

화면은 OAH 데스크톱에 예제 프로젝트 데이터를 표시한 모습입니다.
[스킬 설치](#데스크톱에서-스킬-찾기-설치-갱신) · [프로젝트 도구 설정](#프로젝트-도구-설정하기)

앱은 macOS에서 `~/.oah`, Windows에서 `%USERPROFILE%\.oah` 아래에 `settings.toml`과 `bin/`의 동봉 도구를 저장한다.
이 번들 명령은 데스크톱 설정과 함께 작동한다.

터미널에서 동봉 CLI를 쓰려면 **설정 → 일반 → 터미널 명령 → 'oah' CLI를 PATH에 설치**를 누르세요.
새 터미널을 열고 `oah --version`을 실행하세요. 수동 단계가 표시되면 확인된 CLI가 들어 있는 폴더를
셸 시작 파일의 PATH에 추가하고 터미널을 다시 여세요.

**프로젝트 규칙**에 OAH 0.4 형식의 설정 파일이 있다고 표시되면 안내를 읽고 **설정 업그레이드 후 적용**을
누릅니다. 앱은 원본을 `.oah/config.toml.v0.4.bak`에 보관하고 규칙을 동기화합니다. 동봉 CLI에서는
`oah sections show --json`으로 호환성 안내와 `config_sha256`을 확인한 뒤, 그 지문을
`oah rules sync --approve-upgrade SHA256`에 넣어 실행합니다.

### 프로젝트 도구 설정하기

폴더를 열면 OAH가 이 컴퓨터에서 위키와 영향 지도를 차례로 준비합니다. 빠진 표준 위키 파일을 채우고 기존 노트와 최신
지도는 그대로 사용합니다. 폴더 선택, 설정 업그레이드, 복사는 검토한 뒤 진행합니다. 상단 프로젝트 이름 옆의 상태를
누르면 **준비 결과**에서 프로젝트마다 무엇이 준비됐는지 확인할 수 있습니다.

상단에서 프로젝트 이름 옆의 **위키** 또는 **영향 지도**를 누르면 해당 화면이 바로 열립니다.

[![OAH 데스크톱의 준비 결과. 프로젝트 위키와 영향 지도 상태 및 필요한 조치가 보입니다.](docs/assets/desktop-v1.7.11/preparation-ko.jpg)](docs/assets/desktop-v1.7.11/preparation-ko.jpg)

- **프로젝트 위키.** **위키 준비 및 검색**(위키 단계가 끝난 뒤에는 **위키 검색**)에서 Markdown 노트 폴더를 고르거나
  설정을 검토하거나 위키를 만든다. 같은 화면에서
  노트의 글자를 검색한다. 의미로 찾으려면 노트를 Git에 커밋하고 gbrain을 설치한다. Ollama를 실행한 뒤
  새 프로젝트에서는 `ollama pull bge-m3:latest`를 실행한다. 프로젝트에서 모델을 지정했다면 그 모델을 내려받는다.
  모델 설정이 비어 있는 기존 BGE-M3와 Qwen3 인덱스는 각자 사용하던 모델을 계속 쓴다. 모델을 바꾸려면 프로젝트에서
  원하는 모델을 지정하고 인덱스를 다시 만든다. **로컬 위키 인덱스**에서 **도구 확인**, **인덱스 만들기**를
  차례로 누른다. gbrain 경로나 Ollama 포트를 지정해야 하면 **로컬 도구 설정**을 연다.
- **기존 문서를 위키로 통합합니다.** **위키 → 기존 문서 통합**에서 문서를 고르고 로그인된 Claude Code로
  통합을 시작합니다. 새로 저장한 노트, 그대로 재사용한 노트, 찾았지만 고르지 않은 문서의 수가 표시됩니다.
  **노트 경로 보기**에서 저장된 위치를 확인하세요. 원문은 그대로 보관됩니다.

  [![위키 통합 결과. 새로 저장한 노트 한 개, 재사용한 노트 한 개와 고르지 않은 문서를 보여 줍니다.](docs/assets/desktop-v1.7.11/wiki-import-ko.jpg)](docs/assets/desktop-v1.7.11/wiki-import-ko.jpg)
- **위키 연결지도.** 프로젝트 상단에서 **위키 그래프**를 열어 프로젝트 노트 사이의 연결 관계를 시각적으로 탐색하고, 노트를 검색하며 각 연결의 근거를 확인한다.

  [![OAH 데스크톱의 위키 연결지도 화면. 프로젝트 노트 간 링크와 연결 근거를 보여 줍니다.](docs/assets/desktop-v1.7.16/wiki-graph-ko.jpg)](docs/assets/desktop-v1.7.16/wiki-graph-ko.jpg)
- **영향 지도와 DB 영향지도.** 첫 커밋이 있는 작업 폴더라면 준비 과정이 지도를 만들거나 새로 고친다. 일반 폴더에는 영향 지도가 없다.
  체크아웃이 바뀌면 **영향 지도 새로 고침**을 누른다. 프로젝트 상단에서 **DB 연결 지도**를 열면 SQL 테이블, 루틴, 권한, 트리거의 연결 관계를 시각적으로 확인할 수 있다. 이미 Graphify 파일이 있다면 선택 기능인 **Graphify 확인**으로 현재 체크아웃과 맞는지 볼 수 있다.
  macOS, Linux, Windows 전 플랫폼에서 네이티브 `oah impact`로 영향을 받는 파일, DB 객체와 검사를 조회한다.
  특정 Git 리비전에서 TypeScript 함수가 어디서 호출되는지 확인하려면 [직접 호출 위치 조회](docs/ko/commands.md#typescript-직접-호출-위치-찾기)를 사용한다.

  [![OAH 데스크톱의 DB 영향지도 화면. SQL 테이블, 루틴, 연결 관계와 근거를 보여 줍니다.](docs/assets/desktop-v1.7.16/db-map-ko.jpg)](docs/assets/desktop-v1.7.16/db-map-ko.jpg)
- **Jev.** **설정 → Jev**에서 API 키를 저장하고 연결과 이 기기의 자동 사용을 설정합니다.
  **프로젝트 설정 → Jev**에서 프로젝트 설정을 편집하고 승인된 기능을 확인합니다.
  [키와 승인 설정](docs/ko/keys.md)
- **Gemini.** **설정 → Gemini 연결**에서 이 기기를 연결합니다.
  **프로젝트 설정 → 에이전트의 Gemini 사용**에서 열린 프로젝트의 에이전트 접근을 허용하거나 철회합니다.

### 작업 중인 세션과 검증 증거 보기

**작업 중**에서 세션을 고르면 어느 에이전트가 어떤 경로를 예약했는지 리스로 볼 수 있습니다. 다른 세션과 겹치는
범위와 1차·2차 영향도 표시됩니다. **세션 자세히**와 **이 세션의 증거**를 열어 기록을 확인하세요.

[![OAH 데스크톱 작업 중 화면. 고치는 파일, 바로 이어진 1차 영향, 한 다리 건너 이어진 2차 영향과 다른 세션의 범위가 보입니다.](docs/assets/desktop-v1.7.11/working-ko.jpg)](docs/assets/desktop-v1.7.11/working-ko.jpg)

**검증**에서 **게이트별**, **세션별**, **실패가 있을 때**를 고릅니다. **증거**를 열면 결과와 원장을 확인할 수
있습니다. 통과 증거가 기록된 검사만 통과로 집계됩니다. 리스와 검사 결과 자동 추적은 동봉 네이티브 `oah` CLI와
승인된 게이트 도구로 바로 동작합니다.

[![OAH 데스크톱 검증 화면. 진행 막대, 원장별 게이트, 세션, 기록된 증거를 여는 버튼이 보입니다.](docs/assets/desktop-v1.7.11/verification-ko.jpg)](docs/assets/desktop-v1.7.11/verification-ko.jpg)

### 데스크톱에서 스킬 찾기, 설치, 갱신

1. **스킬 폴더를 찾는다.** [OAH 툴킷 목록](docs/ko/toolkit.md)에서 저장소와 라이선스를 확인하거나, GitHub에서
   `SKILL.md`가 들어 있는 폴더를 찾는다. Ponytail(MIT)을 써 보려면 **스킬/플러그인 찾기 → 스킬**의 **GitHub 스킬 폴더 또는 링크**에
   `dietrichgebert/ponytail/skills/ponytail`을 붙여 넣는다. GitHub 저장소, 스킬 폴더, `SKILL.md`의 링크를 붙여 넣어도 된다.
   저장소 링크는 기본 브랜치의 현재 커밋에서 스킬 폴더를 찾고, 여러 개면 하나를 고르게 한다. 지원되는 플러그인 선언이 있으면 에이전트별 플러그인 옵션도 표시한다. 폴더를 직접 입력할 때는
   `owner/repo/folder` 형식에서 `folder`에 저장소 안의 전체 폴더 경로를 쓴다.
2. **검토하고 설치한다.** **검토**를 누르면 출처와 고정된 커밋, 라이선스, 검토 결과를 볼 수 있다. 설치 가능한
   스킬이면 설치할 곳을 고른다. **이 프로젝트만**은 프로젝트를 열어야 하고, **내 사용자 스킬(모든 프로젝트)**은
   프로젝트 없이도 고를 수 있다. 설치된 호환 에이전트를 골라 대상 경로를 확인한다. Claude Code는 프로젝트의
   `.claude/skills/`나 홈 폴더의 `~/.claude/skills/`를, Codex는 `.agents/skills/`나 `~/.agents/skills/`를 쓴다.
   `~/.agents/skills/`를 읽는 다른 에이전트도 그 스킬을 불러올 수 있다. OAH는 검토한 폴더만 복사하고 그 폴더를 둘러싼
   플러그인이나 저장소는 설치하지 않는다. 경고가 있으면 읽고 확인한 뒤 **설치 확인**을 누른다.
   [탐색에서 검토한 스킬 설치](docs/ko/skills-and-capabilities.md#탐색에서-검토한-스킬-설치)

   [![OAH 데스크톱의 스킬과 플러그인 찾기 화면. 스킬 링크 입력란과 검색 목록을 보여 줍니다.](docs/assets/desktop-v1.7.11/skills-discovery-ko.jpg)](docs/assets/desktop-v1.7.11/skills-discovery-ko.jpg)
3. **설치된 스킬과 갱신 여부를 확인한다.** **스킬 관리**에는 열어 둔 프로젝트와 사용자 폴더의 스킬이 각각 에이전트,
   범위, 경로와 함께 표시된다. 에이전트를 고르면 해당 에이전트의 스킬과 공유 스킬을 함께 볼 수 있다.
   **Refresh inventory**는 폴더를 다시 읽는다. 갱신할 수 있는 OAH 관리 프로젝트 사본에서
   **Check for update**를 누르면 원본의 최신 버전을 검토한다. 호환되는 새 버전이 검토를 통과하면 결과를 살피고
   경고가 있으면 확인한 뒤 **Apply update**를 눌러 갱신을 확정한다.

   [![OAH 데스크톱의 스킬 관리 화면. 설치된 스킬 사본과 관리 버튼이 보입니다.](docs/assets/desktop-v1.7.11/skills-installed-ko.jpg)](docs/assets/desktop-v1.7.11/skills-installed-ko.jpg)

   *설치됨 화면에 예제 스킬 목록을 표시한 모습.*

4. **기존 스킬의 출처를 등록하거나 삭제한다.** **스킬 관리**에서 스킬 옆 **Manage…**를 연다. **Register Git source**에
   GitHub 폴더나 `SKILL.md` 링크를 붙여 넣는다. 검토 파일과 일치하는 Claude Code·Codex 프로젝트 사본은
   **Check for update**로 갱신을 확인할 수 있다. **Remove…**에서는 대상 폴더와 사용하는 에이전트를 확인한 뒤
   폴더를 복구 위치로 옮길 수 있다.

**스킬 관리**에서 같은 일을 하는 네이티브 `oah` CLI 명령을 확인할 수 있다.
동봉된 네이티브 CLI에서는 `oah skills list`로 로컬 스킬 폴더를 확인할 수 있다. `--json`을 붙이면 해당 위치를 공유하는
에이전트가 있을 때 `compatible_agents`도 나타난다. [기존 스킬 관리 안내](docs/ko/skills-and-capabilities.md#이미-설치한-스킬-관리)

기술별 스킬 검색과 툴킷 관리는 [네이티브 `oah` CLI](#cli에서-스킬-확인하고-고르기)를 쓴다.

## v1.9.0의 새 기능

> [!TIP]
> **OAH v1.9.0은 내장 자동 시작 Supervisor와 엔진·멀티플렉서 중립 오케스트레이션을 제공합니다.** **Orca, tmux, VS Code, Cursor, 단독 CLI** 어디서든 **로그인된 에이전트 단 하나만 있어도** 별도 데몬 설정이나 멀티플렉서 종속 없이 작업을 오케스트레이션할 수 있습니다.

| 영역 | v1.9.0 주요 변경 |
|---|---|
| **내장 자동 시작 Supervisor** | OAH 데스크톱과 `oah` CLI가 로컬 Supervisor를 자동으로 띄우고 유지해 실시간 실행 상태, 하트비트, 워커 복구, 구조화된 협업을 별도 수동 실행 없이 처리합니다. |
| **`oah mcp serve`** | 6개 정본 Supervisor 도구(`oah_worker_spawn`, `oah_worker_status`, `oah_worker_watch`, `oah_lease_status`, `oah_rule_bundle`, `oah_evidence_check`)와 SHA-256 고정 규칙 번들 힌트, 실시간 워치독 알림을 표준 stdio MCP 서버로 노출해 MCP를 지원하는 모든 클라이언트와 IDE 에이전트가 OAH를 직접 호출할 수 있습니다. |
| **`oah checkin`** | 가벼운 CLI 체크인 명령으로 어떤 터미널이나 훅에서든 실행 중인 에이전트가 상태를 등록하고 진행 상황을 보고하며 Supervisor 지시를 받을 수 있습니다. |
| **엔진·멀티플렉서 중립 오케스트레이션** | Orca, tmux, VS Code, Cursor, 단독 CLI 터미널에서 Claude Code, Codex, Antigravity, Gemini CLI, OpenCode 등 로그인된 단일 에이전트만으로 동작합니다. |

## v1.8.0의 새 기능

> [!TIP]
> **v1.8.0은 Python 런타임이 전혀 필요 없는 100% Pure Rust입니다.** OAH 데스크톱을 설치하거나 `oah-cli`를 한 번 빌드하면 macOS, Linux, Windows 어디서나 모든 네이티브 워크플로 명령을 바로 실행할 수 있습니다.

| 영역 | v1.8.0 주요 변경 |
|---|---|
| **100% Pure Rust CLI & 데스크톱** | `oah-core`, `oah-cli`, `oah-desktop` 전반의 네이티브 Rust 전환을 완료했습니다. `src/oah/`, `pyproject.toml`, `source_compat` 릴레이를 제거하고 모든 템플릿을 `crates/oah-core/templates/`로 옮겼습니다. |
| **전 플랫폼 네이티브 `oah impact`** | 영향 지도 생성, 증분 갱신, 영향 파일·DB·호출 위치 조회를 macOS, Linux, Windows에서 네이티브 Rust로 실행합니다. |
| **자동 추론 강도 상한 `high`** | 자동 난이도 판정 기반 추론 강도의 상한을 `high`로 제한해 지연과 비용을 안정적으로 관리하며, 사용자 명시 설정은 그대로 존중합니다. |
| **`context-mode` 옵션 A stdio MCP** | `oah context-mode` 네이티브 설정으로 stdio MCP 서버를 등록해 대용량 로그와 테스트 출력을 에이전트 컨텍스트 밖에서 검색합니다. |
| **위키 연결지도 & DB 영향지도** | 데스크톱 상단에서 바로 여는 **위키 그래프**와 **DB 연결 지도**로 노트 링크와 SQL 테이블·루틴·권한·트리거의 근거를 탐색합니다. |

## 계층 탐색 vs. 단순 grep·전체 읽기

단순 `grep`이나 저장소 전체 읽기는 무관한 일치 결과로 컨텍스트 토큰을 소모하면서도, 의미 기반 의사결정·파일 간 호출 체인·하위 SQL 의존성을 놓치기 쉽습니다. OAH는 두 가지 3계층 탐색 파이프라인으로 에이전트가 꼭 필요한 노트·호출부·검사만 정확히 읽도록 안내합니다.

### 1. 위키 계층 탐색 (`gbrain` 의미 검색 → `Graphify` 지식 그래프 → 큐레이션 위키 롤오버)

[![3계층 위키 탐색 깊이 그래프. 하단 gbrain 의미 벡터 그리드, 중단 Graphify 지식 그래프 링크, 상단 강조된 큐레이션 위키 노트를 보여 줍니다.](docs/assets/desktop-v1.8.0/wiki-search-depth-graph.jpg)](docs/assets/desktop-v1.8.0/wiki-search-depth-graph.jpg)

| 계층 | 역할 | 단순 grep·전체 읽기 대비 장점 |
|---|---|---|
| **1. `gbrain` 의미 검색** | 커밋된 노트를 로컬 임베딩(`bge-m3:latest`)으로 검색 | 용어나 파일 이름이 바뀌어도 의미 기반으로 과거 결정을 찾아냅니다. |
| **2. `Graphify` 지식 그래프** | 노트 간 링크, 커뮤니티, 최단 경로를 따라 관계 탐색 | 무관한 문서를 열지 않고도 여러 단계로 이어진 제약과 설계 배경을 파악합니다. |
| **3. 큐레이션 위키 롤오버** | 인용된 원문 마크다운 노트(`index.md`, `log.md`, 결정 노트)만 직접 읽기 | 세션이 바뀌어도 핵심 근거만 간결하게 유지해 오래된 대화 로그를 다시 읽지 않습니다. |

### 2. 코드·DB 영향 지도 탐색 (영향 파일 → TS 직접 호출 위치 → DB 영향 지도)

[![3계층 코드·DB 영향 탐색 깊이 그래프. 상단 변경된 소스 모듈, 중단 TypeScript 직접 호출 위치 그래프, 하단 하위 SQL 테이블·루틴·트리거를 보여 줍니다.](docs/assets/desktop-v1.8.0/code-impact-depth-graph.jpg)](docs/assets/desktop-v1.8.0/code-impact-depth-graph.jpg)

| 계층 | 역할 | 단순 grep·전체 읽기 대비 장점 |
|---|---|---|
| **1. 영향 파일·게이트 (`oah impact`)** | 변경 경로를 `pin`, `exec`, `link`, `mention` 의존 대상으로 매핑 | 전체를 무작정 다시 돌리지 않고 정확히 재실행할 테스트·워크플로·게이트를 뽑아 줍니다. |
| **2. TypeScript 직접 호출 위치 (`--call-sites`)** | 지정 Git 리비전에서 컴파일러 기반으로 심볼 호출부 추적 | 주석·문자열·동명이인 메서드를 걸러 내고 실제 호출 위치만 남깁니다. |
| **3. DB 영향 지도 (`db_table:` / `db_routine:`)** | 마이그레이션과 코드 전반의 SQL 테이블·루틴·권한·트리거 추적 | 텍스트 검색으로 놓치기 쉬운 스키마·RLS·저장 프로시저 연쇄 영향을 잡아냅니다. |

<a name="릴리스-기록"></a>
<a name="v1711-데스크톱-작업-흐름"></a>

[이전 릴리스 주요 변경 사항](docs/ko/release-history.md) · [업데이트 예정](#업데이트-예정) · [GitHub Releases에서 전체 버전 보기](https://github.com/KenSuh/open-agent-harness/releases)

<details>
<summary>v0.4.0 릴리스 기록 링크</summary>

## v0.4.0의 새 기능

당시 추가된 기능과 `OAH_SKILLS_BUDGET_EXCEEDED` 오류는 [v0.4.0 릴리스 기록](docs/ko/release-history.md#v040의-새-기능)에서 확인할 수 있습니다. 현재 규칙은 [일반 작업과 관리 입장](docs/ko/skills-and-capabilities.md#일반-작업과-관리-입장)을 참고하세요.

</details>

## CLI로 작업하기

### 소스 CLI

OAH 데스크톱의 **설정 → 일반 → 터미널 명령 → 'oah' CLI를 PATH에 설치**에서 동봉된 네이티브 Rust `oah` CLI를 바로 설치하거나, Rust(`cargo build --release -p oah-cli`)로 소스에서 빌드할 수 있다. 실행 시 Git 2.31 이상만 있으면 되며 Python 런타임은 필요 없다.

- **macOS.** [install.sh](https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.0/install.sh) 또는 [v1.9.0 릴리스](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.0)에서 받는다. [macOS CLI 설치 안내](docs/ko/install-macos.md)
- **Windows.** [install.ps1](https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.0/install.ps1) 또는 [v1.9.0 릴리스](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.0)에서 받는다. [Windows CLI 설치 안내](docs/ko/install-windows.md)
- **Linux(`x86_64`).** GitHub Releases에서 단독 CLI `.tar.gz`나 데스크톱 `.AppImage` / `.deb`를 받거나 소스에서 빌드한다. [Linux 설치 안내](docs/ko/install-linux.md)

그다음 새 터미널을 열어 버전을 확인한다.

```console
$ oah --version
oah 1.9.0
```

### 다른 경로: 별도 프로젝트에서 소스 CLI 초기화하기

이 예제 실습에는 별도 작업 복사본을 사용한다. 소스 CLI의 `oah init`과 `oah rules sync`는 `AGENTS.md`의
관리 블록을 바꿀 수 있다. 소스 CLI를 설치한 뒤 원격 저장소가 연결된 Git 저장소에서 `oah init`을
실행한다. 설정 계획을 검토하고 승인한 뒤 생성된 프로젝트 파일을 커밋한다. 그 프로젝트에서 AI를 열고
평소 말로 요청한다.

- “로그인 기능을 oah로 만들어 줘.”
- “리뷰 끝났어? 게이트 다 통과했어?”
- “이 버전을 반영해 줘.” 결과와 검사를 살핀 뒤 확인한다.

[소스 CLI 첫 작업 따라 하기](examples/hello-oah/README.ko.md)를 진행한다.
[설정 상세](docs/ko/how-it-works.md#처음-실행하기)에서 설정 계획과 생성 파일을 설명한다.

### CLI에서 스킬 확인하고 고르기

다음 명령은 Git 프로젝트 폴더에서 네이티브 [`oah` CLI](#소스-cli)로 실행한다. 설계가 없어도 내장 목록에서 기술별로 스킬을 찾을 수 있다.

```sh
oah skills find --tech database=postgresql --provider seed
oah skills review --seed S1
oah skills read --review REVIEW_ID
```

내장 목록에서 `supabase-postgres-best-practices`는 `S1`로 표시된다. `REVIEW_ID` 자리에 `review`가 출력한 ID를 넣으면
검토한 본문을 읽을 수 있다. 검토 기록에는 출처의 커밋과 라이선스가 담긴다. 저장된 검색 결과를 돌려주는 제공자를 썼다면
`find --json`에 나온 검색 ID와 결과 번호를 `--hit QUERY_ID:N`에 넣는다.

기존 설계에서는 `oah skills find --design PROJECT/DESIGN --provider seed`로 후보를 찾는다.
`oah design coverage edit PROJECT DESIGN --from EDITS.json`의 `link-skill` 작업으로 검토한 스킬을 단계에 연결하고,
출력된 `oah design save` 명령을 실행한다.
[스킬 찾기와 검토](docs/ko/skills-and-capabilities.md#스킬-찾기와-검토) · [설계 단계](docs/ko/skills-and-capabilities.md#아홉-설계-단계)

프로젝트에 설치할 스킬은 `oah skills list`에 나온 동봉 또는 연결 툴킷 항목의 이름으로 고른다. 아래 명령으로
Codex용 `ponytail` 항목의 설치 계획을 미리 보고, `--dry-run`을 빼고 실행해 설치한다.

```sh
oah skills list
oah skills install ponytail --project --target codex --dry-run
oah skills install ponytail --project --target codex
```

`oah skills update --project --check`로 갱신할 내용을 확인하고 `oah skills update --project`로 프로젝트가 추적하는
OAH 툴킷 사본을 갱신한다. 설치 대상은 `claude`, `codex`, `both`다. [툴킷 명령](docs/ko/toolkit.md#명령)

v1.7.0에는 워커에게 스킬을 전달하는 데 필요한 검증된 호스트 프로필이 없다. `oah skills select --needs FILE --review REVIEW_ID`에
쓰는 파일을 `oah skills find --task`로 만들려면 해당 프로필이 필요하다.
[관리형 전달 요구 사항](docs/ko/skills-and-capabilities.md#필수-관리-전달)

## 이 프로젝트의 목적

**하네스**는 코딩 에이전트의 작업을 안내하는 도구, 규칙과 기록의 묶음이다. OAH를 쓰면 Git 프로젝트마다
여러 에이전트에 같은 프로젝트 규칙을 적용할 수 있다. 사용하는 도구나 팀이 바뀌면 에이전트 배정과 스킬을 바꾼다.

### 역할마다 에이전트 고르기

**팀 워크플로**에서 설계, 구현, 리뷰, 수정을 맡을 에이전트를 정한다. OAH가 배정을 `.oah/config.toml`에
저장하고 `AGENTS.md`의 관리 규칙을 동기화한다. 배정된 단계는 각 에이전트의 도구에서 진행한다.

<a id="어떤-ai-구성에도-맞춰-쓴다"></a>

### 지원 에이전트와 명령

데스크톱 앱에서는 **Claude Code, Codex, Gemini CLI, Copilot CLI, OpenCode, Antigravity**를
단계에 배정할 수 있다. **에이전트**에는 스킬과 규칙에 쓸 수 있는 Cursor도 표시된다. 내 컴퓨터에서 쓸 수 있는
도구 중에서 고른다.

네이티브 Rust CLI는 Python 런타임 없이 `init`, `doctor`, `sections`, `rules`, `impact`, `wiki`, `context-mode`, `bridge`, 설계 작업, 리스와 작업 완료, 게이트, 패킷, 스킬과 소스 관리를 직접 처리한다. 다른 에이전트는 각 도구에서 실행한다.

## oah가 챙겨 주는 일

데스크톱 프로젝트 도구와 네이티브 Rust `oah` CLI로 변경이 어떤 파일, 검사, 결정에 영향을 주는지 확인한다.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/features-ko-dark.svg">
  <img src="docs/assets/features-ko-light.svg" alt="영향 지도, 경로를 예약하는 리스, 선택형 판정기 TypeSafe Jev가 구현과 검토를 돕는다. 사용자는 단계마다 에이전트를 고른다. 게이트와 위키에 증거와 결정을 남긴다. 판단이 필요할 때 답하고 반영 전에 확인한다." width="100%">
</picture>

- **[영향 지도](docs/ko/concepts.md#영향-지도).** AI가 파일을 고치면 관련 코드, 문서, 다시 돌릴 검사를 보여 줘서
  작은 변경도 끝까지 챙기기 쉽다.
- **[프로젝트 위키](docs/ko/concepts.md#프로젝트-위키).** AI가 작업 이력과 결정, 그 이유를 코드 옆에 남긴다.
  다음 세션이 읽을 수 있는 기록이 남아 처음부터 다시 설명할 부담이 줄어든다.
- **[리스](docs/ko/concepts.md#리스).** 작업이 바꿀 경로를 예약하고 겹치는 리스는 거절한다.
  작업마다 범위가 분명해지고, 끝낼 때 실제 변경이 그 안에 있는지 확인한다.
- **[게이트](docs/ko/concepts.md#게이트).** AI가 “끝났다”의 기준을 검사로 만들고 결과를 기록한다.
  무엇이 통과했는지 물어보고 증거를 확인할 수 있다.
- **[구현과 리뷰](docs/ko/concepts.md#리뷰-루프와-수정).** 단계에 배정한 에이전트가 구현, 검토, 수정을 이어 간다.
  같은 문제가 반복되거나 설계 선택이 필요하면 멈추고 사용자에게 답을 구한다.
- **[TypeSafe Jev](docs/ko/how-it-works.md#선택형-판정기-jev).** 권장 선택형 판정기로, 고른 스킬의 순서를 다시 매긴다.
  확신도와 최저 기준을 지키면서 난이도를 판정해 그 등급으로 모델을 고를 수 있다. 키가 없으면 규칙이 판단한다.

## 어떻게 동작하는가

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/how-it-works-v1-ko-dark.svg">
  <img src="docs/assets/how-it-works-v1-ko-light.svg" alt="변경을 요청하면 설치된 규칙에 따라 의도와 범위, 리스, 영향 지도를 준비한다. 배정한 에이전트가 구현하고 검토하고 고친다. 게이트에 검사 결과를, 위키에 결정을 남긴다. 사용자는 판단이 필요할 때 답하고 반영 전에 확인한다. Jev는 선택 사항이다. 안내형 설계는 선택한 에이전트와 Python 소스 CLI를 사용한다." width="100%">
</picture>

소스 CLI의 전체 작업 흐름에서는 `oah init`이 설치한 규칙과 각 명령의 안내에 따라 에이전트가 목표와 범위를
적고, 경로를 예약하고, 모델과 스킬을 고르며 리뷰 라운드 사이에 영향 지도를 확인한다. Jev를 켜면 난이도를
판정하고 고른 스킬의 순서를 다시 매길 수 있다. 구현을 맡은 에이전트가 변경을 만들고, 게이트는 검사 결과를,
위키는 이유를 남긴다. 리뷰를 맡은 에이전트가 검토하고 수정을 맡은 에이전트가 지적 사항을 고친다.
같은 문제가 반복되거나 설계 선택이 필요하면 멈추고 사용자에게 묻는다. 반복 횟수에 상한을 둘 수도 있다.

“리뷰 끝났어?”, “게이트 다 통과했어?”라고 물어본다. 결과를 살피고 확인한 뒤 프로젝트의 기본 브랜치에
반영한다. [CLI 작업 흐름](docs/ko/how-it-works.md)에서 내부 명령을 볼 수 있다.
선택한 에이전트에서 네이티브 `oah` CLI를 사용해 [안내형 설계 대화](docs/ko/skills-and-capabilities.md#안내형-설계)를
시작하거나 이어갈 수 있다.

## 로드맵

도구가 바뀌면 계획도 바뀔 수 있다. [프로젝트 계획](docs/ko/PLAN.md)과 [릴리스 이력](https://github.com/KenSuh/open-agent-harness/releases)을 참고한다.

### 안내형 설계

[안내형 설계](docs/ko/skills-and-capabilities.md#안내형-설계)

### 업데이트 예정

<a name="예정-작업"></a>

#### Pure Rust 아키텍처 (v1.8.0 전환 완료)

v1.8.0부터 OAH CLI(`oah-cli`), 공용 라이브러리(`oah-core`), OAH 데스크톱(`oah-desktop`)은 100% Pure Rust로 동작합니다. 레거시 `src/oah/` Python 패키지, `pyproject.toml`, `source_compat` Python 릴레이를 제거하고 모든 템플릿을 `crates/oah-core/templates/`로 옮겼습니다.

<details>
<summary>전환 단계와 설계에서 결정할 사항</summary>

1. **현재 동작을 기록합니다.** 이식·검토 도구를 검토하고 전체 커밋 SHA로 고정합니다. Python 의존성과 테스트를 정리하고 `oah-cli`에 명령 진입점과 Python 대체 실행 경로를 설계합니다. 격리된 가상 테스트 데이터와 비밀 정보 스캔을 사용하고, 가능한 곳에서는 테스트 시간을 고정합니다. 표준 출력, 표준 오류, 종료 코드와 파일 변경을 기록합니다. `.oah/config.toml`, 패킷과 리스 기록, 오류 코드, 커밋 트레일러의 호환성을 유지합니다. [rust-anything](https://github.com/erkamyaman/rust-anything/tree/f30047fe935e2aabc672bab1b582740322364b7c) · [BeautifulRust](https://github.com/morganlinton/BeautifulRust)
2. **한 번에 한 종류의 명령을 옮깁니다.** `oah-core`의 설정 처리와 네이티브 명령 `doctor`, `sections`, `rules`를 검증합니다. `skills`의 빠진 기능을 채우고 번들에 포함된 `oah`를 `PATH`에 설치하는 방식을 통일합니다. 각 명령 묶음을 연결하고 기록한 사례를 재실행해 결과가 100% 일치해야 다음 단계로 넘어갑니다. 포맷 검사와 Clippy를 실행하고, 임시 구현과 `unsafe` 오용을 확인합니다. 터미널 상호작용, 워크트리 작업, 어댑터를 직접 테스트하고 독립적인 Rust 리뷰를 받습니다.
3. **핵심 작업 흐름을 순서대로 옮깁니다.** 리스와 작업 범위, 의도와 패킷, 영향 지도, 증거 게이트, 리뷰와 `oah land --check`, 위키 순서로 진행합니다. 전환 중에는 Python 동작과 차이가 생기는지 확인합니다. 로컬 상태를 원자적으로 갱신하고 Tauri가 파일 변경을 감시해 CLI 작업을 데스크톱에 실시간으로 보여 주며, `NEEDS_DECISION`은 OS 알림으로 알려 줄 수 있게 합니다. 외부 AI와 검색 도구는 어댑터를 통해 연결합니다.
4. **Python을 제거하기 전에 전환을 검증합니다.** 명령의 동작과 파일 변경 결과가 일치하고 Python으로 실행하는 명령이 없어지면 Apple Silicon Mac과 Windows 11 x64에서 새로 설치해 검증합니다. 번들에 포함된 `oah`를 `PATH`에 설치하고 Python과 `uv`가 없는 환경에서 네이티브 `doctor`, `gates check`, `land --check`를 실행합니다. 설치와 업데이트의 안전성, macOS 서명과 공증, Windows 실행 파일 잠금 처리, `PATH`에 남은 이전 Python CLI 감지를 확인합니다.

설계 검토에서 Cargo와 CLI 진입점을 연결하는 방식, 시스템 Git과 읽기 전용 `gix` 중 선택, OAH의 Rust 코딩·오류 처리 규칙, 로컬 상태 형식(JSON/JSONL 또는 SQLite WAL), 첫 전환 패킷의 작업 범위와 리스 경계를 결정할 예정입니다.

</details>

프로젝트에 맞는 기술 조합을 제안하고, 작업을 재개할 때 등록한 출처를 다시 확인하는 기능을 검토하고 있다.
승인한 설계가 바뀌었을 때 영향을 받는 작업 지시, 리뷰와 위키 기록을 찾는 기능도 검토 중이다.
호스트의 관리형 스킬 전달 능력을 검증하고 같은 리뷰 문제가 반복되면 원인을 추적하는 작업도 계획에 포함된다.
범위와 선행 조건은 프로젝트 계획에서 확인할 수 있다.

## 문서

| 문서 | 내용 |
|---|---|
| [동작 방식](docs/ko/how-it-works.md) | 각 부분의 연결, 전체 흐름, 검사, 요구 사항과 설정 상세. |
| [명령 안내](docs/ko/commands.md) | 필요한 명령과 실행 결과의 뜻. |
| [따라 하기 예제](examples/hello-oah/README.ko.md) | 작업 하나를 전체 흐름에 태워 단계별로 진행한다. |
| [개념](docs/ko/concepts.md) | 리스, 패킷과 의도, 난이도, 스킬, 영향 지도, 위키, 설계, 게이트, 리뷰, 반영, 업데이트, 툴킷, 임시 작업 폴더, CI, 동반 앱. |
| [설계 출처](docs/ko/design-sources.md) | 설계가 쓰는 라이브러리와 문서 따라가기, 스냅샷, 라이선스, 일일 검사. |
| [스킬과 능력](docs/ko/skills-and-capabilities.md) | 아홉 설계 단계, 스킬 찾기와 검토, 네이티브 하위 에이전트, 도구 경로, 관리형 전달의 한계. |
| [문제 해결](docs/ko/troubleshooting.md) | 자주 만나는 `OAH_*` 거절의 뜻과 다음에 실행할 명령. |
| [키](docs/ko/keys.md) | 선택 기능의 키를 어디에 두는지, 없으면 무엇이 꺼지는지. |
| [업그레이드](docs/ko/upgrade.md) | `oah`, 프로젝트 파일, 스킬, MCP 템플릿, 모델 업데이트와 릴리스별 변경 사항. |
| [macOS에 설치하기](docs/ko/install-macos.md), [Windows에 설치하기](docs/ko/install-windows.md), [Linux에 설치하기](docs/ko/install-linux.md) | 설치 프로그램 단계별 안내. |
| [CI 스타터](docs/ko/ci-starter.md) | `oah ci init`, CI 결과 읽기, 검사를 필수로 만들기. |
| [동반 앱](docs/ko/companions.md) | Orca와 Aside가 더해 주는 것과 설정 방법. |
| [툴킷](docs/ko/toolkit.md) | 함께 싣거나 연결한 스킬, MCP 템플릿, 명령줄 도구와 각각의 출처, 라이선스. |
| [계획](docs/ko/PLAN.md) | 전체 설계와 규칙마다의 이유. |

## 개발

[기여 안내](CONTRIBUTING.md)를 참고한다.
[개발 검사](docs/ko/how-it-works.md#개발)에서 테스트, CI, 개인정보 스캔과 커밋 작성 엔진 기록을 설명한다.

## 보안

API 키, 토큰, 비밀번호, 쿠키, OAuth 시크릿, 계정 식별자는 저장소와 그 이력, 릴리스, 이슈, CI 로그
어디에도 넣지 않는다.
[보안 규칙](docs/ko/how-it-works.md#보안)에서 키 보관, 스캔과 전체 정책을 설명한다. 취약점은 비공개로 신고한다. [보안 정책](SECURITY.md)

## 라이선스

`oah`는 [MIT 라이선스](LICENSE)로 배포하며 저작권자는 open-agent-harness 기여자다.
`skills/`의 스킬은 각 라이선스가 허락하는 것만 원본을 싣고 해당 라이선스를 함께 둔다.
다이어그램 HTML과 SVG는 MIT 라이선스인 diagram-design의 템플릿과 스타일을 바탕으로 만들었다.
[외부 저작물 고지](THIRD_PARTY_NOTICES.md)에 이 저작물과 oah가 실행하거나 연결하는 도구인
unlazy, superpowers, graphify, Claude Code, Codex CLI 등의 출처와 라이선스가 있다.
