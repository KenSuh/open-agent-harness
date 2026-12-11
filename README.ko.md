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

**OAH 데스크톱 v1.7.11 다운로드**

<p>
  <a href="https://github.com/KenSuh/open-agent-harness/releases/download/v1.7.11/OAH_1.7.11_aarch64.dmg"><img src="docs/assets/badge-download-macos.png" width="208" alt="macOS 13 이상 Apple Silicon Mac용 OAH 다운로드"></a>
  <a href="https://github.com/KenSuh/open-agent-harness/releases/download/v1.7.11/OAH_1.7.11_x64-setup.exe"><img src="docs/assets/badge-download-windows.png" width="208" alt="Windows 11 x64용 OAH 다운로드"></a>
</p>

[첫 프로젝트 설정](#데스크톱-앱-경로-팀-구성하기) · [데스크톱 설치](#데스크톱-앱) · [프로젝트 도구](#프로젝트-도구-설정하기) · [스킬 관리](#데스크톱에서-스킬-찾기-설치-갱신) · [플러그인 관리](#v171-스킬플러그인과-github-인기-저장소) · [릴리스 노트](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.7.11) · [체크섬](https://github.com/KenSuh/open-agent-harness/releases/download/v1.7.11/SHA256SUMS) · [소스 CLI](#소스-cli)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/desktop-v1.7.11/start-dark-ko.jpg">
  <img src="docs/assets/desktop-v1.7.11/start-ko.jpg" alt="OAH 데스크톱 시작 화면. 프로젝트 열기, 첫 설정 세 단계, 예제 서점 프로젝트를 이어서 열 수 있는 카드가 보입니다." width="960">
</picture>

예제 프로젝트를 연 OAH 데스크톱 v1.7.11 화면을 보며 따라 할 수 있습니다. [첫 프로젝트 설정 안내](#데스크톱-앱-경로-팀-구성하기)

## v1.7.11 데스크톱 작업 흐름

- **첫 설정**에서 폴더를 열고 에이전트의 로그인 상태와 적용할 규칙을 확인하세요. 준비 결과를 확인한 뒤 **다음 할 일**에서 필요한 작업을 바로 열 수 있습니다.
- **위키**는 통합한 문서, 새로 저장하거나 재사용한 노트와 선택에서 빠진 문서를 보여 줍니다. **작업 중**은 에이전트별 리스와 1차·2차 영향을 보여 주고, **검증**은 각 검사의 결과와 증거를 모아 보여 줍니다.
- **Jev 자동 사용**을 켜면 이 기기에서 프로젝트에 승인된 기능을 이어서 쓸 수 있습니다. **Antigravity**는 CLI에서 확인한 로그인 상태를 보여 주며, **OpenCode**는 저장된 연결과 확인이 필요한 경우를 표시합니다.
- 새 OAH 앱 아이콘과 시작·작별 화면을 적용했습니다. 종료 확인에서는 읽을 수 있는 진행 중 세션과 검증 상태를 요약합니다. [v1.7.11 전체 릴리스 노트](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.7.11)

<details>
<summary>시작·종료 확인·작별 화면 보기</summary>

[![새 이미지와 함께 에이전트 확인 및 최근 프로젝트 열기 진행 상태를 보여 주는 OAH 시작 화면.](docs/assets/desktop-v1.7.11/launch-ko.jpg)](docs/assets/desktop-v1.7.11/launch-ko.jpg)
[![창을 닫기 전에 예제 프로젝트의 작업 상태를 보여 주는 OAH 종료 확인.](docs/assets/desktop-v1.7.11/quit-ko.jpg)](docs/assets/desktop-v1.7.11/quit-ko.jpg)
[![새 OAH 앱 아이콘과 진행 중인 작업 표시 개수를 보여 주는 작별 화면.](docs/assets/desktop-v1.7.11/farewell-ko.jpg)](docs/assets/desktop-v1.7.11/farewell-ko.jpg)

</details>

## v1.7.10 Bridge on Gemini

OAH 데스크톱의 **설정 → Bridge on Gemini**에서 스위치를 켜세요. macOS나 Windows에 Chrome이 없으면 OAH가 정식판을 설치하고 Gemini 로그인 페이지를 엽니다. 디버깅 설정이 필요하면 `chrome://inspect/#remote-debugging`을 엽니다. Chrome에서 원격 디버깅을 켜고 연결 창에서 **허용**을 누르세요. OAH는 질문을 보내지 않고 Gemini 로그인 여부를 확인합니다.

OAH 데스크톱과 사용 권한이 있는 로컬 세션은 승인된 연결이 유지되는 동안 그 연결을 공유합니다. Chrome을 다시 시작했거나 연결이 끊겼다면 Bridge 설정에서 **로그인 다시 확인**을 누른 뒤 Chrome에서 새 연결을 승인하세요.

Node.js 22 이상과 호환되는 [Bridge on Gemini 설치본](https://github.com/xodn-sell/bridge-on-gemini/tree/8ecf68f2979ca20fdef6c22729e81d5fd9f87013)이 필요합니다. OAH는 `~/Projects/bridge-on-gemini`와 `~/bridge-on-gemini`에서 설치본을 찾습니다. 다른 위치에 있다면 설치 폴더를 입력하세요.

브릿지 명령은 OAH 데스크톱이 설치한 네이티브 CLI를 사용합니다. 기본 경로는 macOS의 `~/.oah/bin/oah`와 Windows의 `%USERPROFILE%\.oah\bin\oah.exe`입니다. `OAH_HOME`을 따로 지정했다면 그곳의 실행 파일을 사용하세요. 대화형 터미널에서 실행 파일 뒤에 `bridge on`, `bridge setup --check`, `bridge setup --status`, `bridge off`를 붙여 각각 켜기, 로그인 확인, 상태 확인, 끄기를 실행할 수 있습니다.

등록을 바꿨다면 agy, Claude Code, Codex 세션을 다시 열거나 새로고침하세요. OAH는 `oah-gemini-planner`를 등록합니다. 별도로 설치한 `bridge` 스킬이 있으면 OAH 스킬은 `/oah-bridge`(Codex는 `$oah-bridge`)로 등록됩니다.

기본값은 OFF입니다. ON이면 확인된 macOS·Windows 로컬 터미널의 에이전트가 설계·탐색·원인 분석에 필요할 때 Gemini 웹에 자동으로 물어볼 수 있습니다. 허용된 세션에서는 `/bridge`와 Codex의 `$bridge`로 직접 요청할 수도 있습니다. Gemini에는 질문 텍스트만 보내며, 링크 안의 패턴을 포함해 알려진 민감 경로와 자격 증명은 거절합니다. Gemini 답변은 참고 자료로 사용합니다.

OAH 데스크톱과 사용 권한이 있는 에이전트 세션은 승인된 Chrome 연결을 공유합니다. 연결이 끊기면 OAH 데스크톱에서 **로그인 다시 확인**을 누르거나 확인된 로컬 터미널에서 `bridge setup --check`를 실행하세요. 승인된 백그라운드 워커는 기존 연결을 사용하고 재연결이 필요하면 알려줍니다.

로컬 워커나 무인 CLI에서 사용하려면 Chrome 설정을 마친 뒤 일반 로컬 터미널의 프로젝트 폴더에서 네이티브 CLI로 `bridge workers allow`를 실행하세요. macOS에서는 예를 들어 `"$HOME/.oah/bin/oah" bridge run claude -- -p "공개된 설계 선택지를 정리해줘"`로 시작합니다. `codex`와 `agy`도 같은 방식으로 실행할 수 있습니다.

로컬 Orca CLI 워커에서는 **Orca → 설정 → Agents**의 사용자 지정 명령에 따옴표로 감싼 네이티브 CLI 절대 경로와 `bridge run claude --`를 지정하고, 필요에 따라 에이전트 이름을 바꿉니다. 브릿지는 지원되는 로컬 대화형 세션과 Claude Code `--print`, Codex `exec`, Antigravity `-p`처럼 문장으로 요청하는 로컬 실행에 적용됩니다. 다른 모드는 브릿지 접근을 끈 상태로 실행합니다. 승인된 실행에서는 홈 디렉터리 안의 Claude Code 또는 Codex 프로필을 등록합니다. 승인은 프로젝트에 등록된 Git 워크트리 또는 독립 폴더에 적용됩니다. `bridge workers status`로 승인 상태와 등록된 CLI 경로를 확인하고 `bridge workers revoke`로 철회할 수 있습니다. 데스크톱 스위치는 브릿지가 관리하는 모든 프로필에 적용됩니다.

워커 권한은 네이티브 CLI가 직접 시작한 에이전트에 적용됩니다. npm 런처가 에이전트를 별도 프로세스로 띄우는 설치 방식이라면 `PATH`에 네이티브 에이전트 실행 파일이 있는 설치판을 사용하세요. 에이전트가 실행하는 하위 프로세스에는 별도의 승인된 실행이 필요합니다. 선택한 Claude Code 또는 Antigravity 프로필의 시작 시 원격 제어가 켜져 있으면 해당 설정을 끄고 워커를 다시 시작하세요.

## v1.7.8 기본 툴킷과 위키 검색

- 새 위키의 의미 검색 색인은 Ollama의 `bge-m3:latest`를 기본으로 사용합니다. 기존 Qwen3 색인은 같은 모델로 계속 검색하고 다시 만들 수 있습니다.
- 기본 제공 Orca CLI·오케스트레이션·TypeSafe·skill-creator 스킬과 Matt Pocock·Ponytail·Humanize Korean 플러그인의 버전을 갱신했습니다. Context7 템플릿은 4.9.7을 사용합니다. [툴킷 카탈로그](docs/ko/toolkit.md)에서 각 버전을 확인할 수 있습니다.

## v1.7.7 프로젝트 위키와 영향 지도 바로가기

- 프로젝트 이름 옆의 **위키**를 누르면 목차 노트가 열립니다. 목차가 없으면 위키 검색 또는 준비 화면이 열립니다.
- **영향 지도**를 누르면 선택한 프로젝트의 탐색기가 열립니다. 파일, 테이블, 루틴을 찾아 연결 관계를 더 불러올 수 있습니다.
- 창이 좁으면 제목 줄이 여러 줄로 나뉘어 프로젝트 이름과 두 바로가기를 볼 수 있습니다.

## v1.7.4 데스크톱 업데이트

- **플러그인 관리**에서 Claude Code 플러그인을 업데이트하면 선택한 마켓플레이스를 새로 고치고 실제 설치 버전을 확인합니다.
- **스킬 관리**에서 OAH가 설치한 사용자 스킬의 새 버전을 검토하고 바로 적용할 수 있습니다.

## v1.7.3 기존 문서의 위키 통합과 Grilling

- **프로젝트 도구 → 기존 문서 통합**에서 폴더 범위를 정하거나 찾은 문서를 전체 선택할 수 있습니다. 로그인된 Claude Code로 통합을 시작하면 분석과 저장 진척도가 표시됩니다. OAH는 문서를 링크가 달린 위키 노트로 정리하고, 설정과 승인이 있는 경우 Jev를 사용합니다. [기존 문서 통합](docs/ko/concepts.md#프로젝트-위키)
- **팀워크플로우**에서 문답형 설계를 시작하거나 이어갈 때 Grilling을 적용해 한 번에 한 질문씩 진행합니다.

## v1.7.2 프로젝트 준비 및 작업 스킬

- 데스크톱에서 프로젝트를 열면 위키를 먼저 준비하고 영향 지도를 만듭니다. **프로젝트 도구**에서 진행 상태와 필요한 조치를 확인할 수 있습니다. 이미 준비된 위키와 영향 지도는 그대로 이어서 사용합니다.
- OAH가 시작하는 Claude와 Codex 작업은 최신 스킬·플러그인 상태를 읽습니다. UI 작업은 설치된 프런트엔드와 시각 QA 스킬을 고를 수 있습니다. Python 소스 CLI의 `oah capabilities show --engine claude` 또는 `--engine codex`로 플러그인 상태를 봅니다. [스킬 선택과 사용 기록](docs/ko/skills-and-capabilities.md)

## v1.7.1 스킬·플러그인과 GitHub 인기 저장소

- **스킬/플러그인 찾기**에 저장소 링크를 붙여 넣으면 스킬 폴더와 확인된 플러그인 선택지가 표시됩니다. 해당 저장소의 플러그인이 설치돼 있거나 설치할 수 있는 에이전트만 선택지에 나타납니다. 스킬 폴더는 하나씩 골라 검토할 수 있습니다.
- 검색 아래에 **오늘의 GitHub 인기 저장소**가 표시됩니다. 앱을 다시 열어도 자동 요청은 24시간에 최대 한 번입니다. **지금 새로 고침**은 즉시 조회하고, 저장소를 누르면 브라우저에서 엽니다. 마지막 갱신 시각을 표시하고 새로고침에 실패하면 마지막 목록을 유지합니다.
- **스킬 관리**와 **플러그인 관리**에서 같은 일곱 에이전트를 고를 수 있습니다. Codex 플러그인으로 설치한 Ponytail은 **플러그인 관리 → Codex**에서 확인할 수 있습니다.
- 플러그인 변경은 확인을 거친 뒤 적용합니다. 제공하는 작업은 에이전트, 플러그인과 설치 범위에 따라 다릅니다. 에이전트에서 직접 처리해야 하는 작업은 OAH가 해당 경로를 안내합니다.

## v1.7.0 에이전트 확인 및 업데이트

- **에이전트**에서 Claude Code, Codex, Gemini CLI, Copilot CLI, OpenCode, Antigravity, Cursor 중 하나를 고릅니다. 기능 표에서 항목별 **확인** 또는 **이 컴퓨터에서 8개 모두 확인**을 누르면 해당 기능의 결과와 확인할 수 없는 이유가 표시됩니다.
- 설치 방법을 지원하는 에이전트는 **설치**를 눌러 설치할 수 있습니다. 설치된 에이전트는 새 버전이 있을 때 **업데이트**를 선택할 수 있고, 완료 후 실제 설치 버전을 확인합니다.
- 모델 목록을 불러온 뒤 원하는 모델을 고릅니다. OAH에서 모델 설정을 지원하는 에이전트는 저장 결과를 화면에서 확인할 수 있습니다.

## v1.6.2 Jev 수정 사항

- 데스크톱 설정에서 API 키를 한 번 저장한다. 프로젝트마다 승인한 영향 지도 순서, 스킬 순서, 난이도 조언, 모델 선택에 같은 키를 쓸 수 있다.
- 연결 확인과 CLI에서 키 없음, 키 저장소 사용 불가, 기능 승인 필요를 구분해 안내한다. [Jev 설정 및 승인](docs/ko/keys.md#키만으로는-재정렬기가-켜지지-않는다)

## v1.6.1 수정 사항

- **Windows 콘솔 창.** 백그라운드에서 에이전트를 확인하거나 프로젝트 명령을 실행할 때 별도의 콘솔 창이 열리지 않습니다.
- **Windows의 구버전 Git.** Git 2.31 미만이 감지되면 현재 버전과 필요한 버전을 안내합니다. 경고창을 닫으면 OAH가 종료됩니다.

[v1.6.1 전체 릴리스 노트](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.6.1)

## 설치

### 데스크톱 앱

DMG는 macOS 13 이상을 실행하는 Apple Silicon Mac용이다. NSIS 설치 파일은 Windows 11 x64용이다.
[v1.7.11 다운로드](#open-agent-harness-oah)에서 설치 파일과 `SHA256SUMS`를 받는다. macOS에서는 `shasum -a 256`,
PowerShell에서는 `Get-FileHash -Algorithm SHA256`으로 받은 파일을 검사한다. 체크섬이 일치하면 파일을 연다.

- **macOS.** DMG를 열고 OAH를 응용 프로그램 폴더로 옮긴다. 앱은 임시 서명만 적용했고 Apple 공증은 받지 않아
  처음 열 때 경고가 나올 수 있다. 파일을 검증한 뒤 Apple의 안내를 따른다. [앱 열기에 관한 Apple 안내](https://support.apple.com/en-us/102445)
- **Windows.** 설치 파일을 실행한다. 서명되지 않은 설치 파일이므로 Microsoft Defender SmartScreen이 경고할 수 있고,
  조직 정책에 따라 설치가 제한될 수 있다.

OAH를 사용 중이면 왼쪽 아래의 **앱 업데이트 확인**을 누른다. 새 버전이 있으면 **설치 후 다시 시작**을 선택한다.
OAH가 배포 서명을 검증한 뒤 업데이트를 설치한다. v1.2.0 이전 버전을 사용 중이면 최신 설치 파일을 받는다.

[OAH 데스크톱에서 첫 프로젝트 열기](#데스크톱-앱-경로-팀-구성하기)

## 처음 실행하기

### 데스크톱 앱 경로: 팀 구성하기

[Git 2.31 이상](https://git-scm.com/downloads)을 설치해 PATH에 등록하고, 내 컴퓨터에 Git 작업 폴더를 준비하세요.
터미널에서 `git --version`을 실행해 설치를 확인할 수 있습니다.
Windows에서 이전 버전의 Git을 감지하면 OAH는 설치된 버전과 필요한 버전을 안내한 뒤 종료합니다.
Git for Windows를 업데이트하고 OAH를 다시 여세요.

**설정 → 앱 언어**에서 한국어, 영어 또는 시스템 언어에 맞춤을 고릅니다. 앱을 다시 열어도 선택이 유지됩니다.

1. **프로젝트를 엽니다.** **시작 → 프로젝트 열기…**에서 이 컴퓨터의 Git 작업 폴더를 고릅니다. 최근 프로젝트는
   **이 프로젝트 이어서 하기**나 **기억된 프로젝트**에서 열 수 있습니다.
2. **에이전트와 로그인을 확인합니다.** **첫 설정**에는 이 프로젝트에서 필요한 에이전트와 조치가 표시됩니다.
   **상세보기**에서 로그인 방법을 확인하세요. 필요한 에이전트가 없으면 설치한 뒤 다시 확인하거나 배정을 바꿀 수
   있습니다. **모든 에이전트**에서 각 도구의 기능 8개와 이 컴퓨터에서 확인한 결과를 볼 수 있습니다.
   **OpenCode** 카드에서는 저장된 연결과 기본 모델을 확인할 수 있습니다. 이때 OpenCode 백그라운드 서비스가 시작될 수 있습니다.

   [![OAH 데스크톱 첫 설정의 에이전트와 로그인 단계. 배정된 에이전트와 로그인 상태, 필요한 조치가 보입니다.](docs/assets/desktop-v1.7.11/first-setup-ko.jpg)](docs/assets/desktop-v1.7.11/first-setup-ko.jpg)

3. **프로젝트 규칙을 확인합니다.** **다음: 프로젝트 규칙**에서 바뀔 파일과 단계 배정을 살펴보고 **규칙 적용** 또는
   **나중에 하기**를 고릅니다. 커밋하기 전에 작업 폴더의 변경 내용을 확인하세요. Gemini CLI를 설치한 뒤
   `GEMINI.md`가 없다면 에이전트를 다시 확인하고 규칙 미리 보기를 엽니다.
4. **준비 상태를 봅니다.** **준비 결과**에서 위키와 영향 지도의 상태를 확인하고 **다음 할 일 보기**를 누릅니다.
   구현에 배정한 도구에서 같은 프로젝트를 열어 작은 변경을 요청하고, 리뷰에 배정한 도구에서 변경 내용을 확인해 보세요.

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
- **영향 지도.** 첫 커밋이 있는 작업 폴더라면 준비 과정이 지도를 만들거나 새로 고친다. 일반 폴더에는 영향 지도가 없다.
  체크아웃이 바뀌면 **영향 지도 새로 고침**을 누른다. 이미 Graphify 파일이 있다면 선택 기능인 **Graphify 확인**으로 현재 체크아웃과 맞는지 볼 수 있다.
  영향을 받는 파일과 검사는 Python 소스 CLI에서 `oah impact`로 조회한다.
  특정 Git 리비전에서 TypeScript 함수가 어디서 호출되는지 확인하려면 [직접 호출 위치 조회](docs/ko/commands.md#typescript-직접-호출-위치-찾기)를 사용한다.
- **Jev.** **설정 → Jev API 키**에서 키를 저장하고 **연결 확인**을 누릅니다. 키는 macOS 키체인 또는 Windows 자격 증명
  관리자에 보관됩니다. **설정 → Jev 자동 사용**에서 기기 설정을 켜고 열린 프로젝트에서 승인된 기능을 확인하세요.
  키 확인을 마치면 프로젝트를 열 때 승인한 기능을 이어서 쓸 수 있습니다. 프로젝트별 기능 승인과 사용 중지 설정이 적용됩니다.
  [키와 승인 설정](docs/ko/keys.md)

### 작업 중인 세션과 검증 증거 보기

**작업 중**에서 세션을 고르면 어느 에이전트가 어떤 경로를 예약했는지 리스로 볼 수 있습니다. 다른 세션과 겹치는
범위와 1차·2차 영향도 표시됩니다. **세션 자세히**와 **이 세션의 증거**를 열어 기록을 확인하세요.

[![OAH 데스크톱 작업 중 화면. 고치는 파일, 바로 이어진 1차 영향, 한 다리 건너 이어진 2차 영향과 다른 세션의 범위가 보입니다.](docs/assets/desktop-v1.7.11/working-ko.jpg)](docs/assets/desktop-v1.7.11/working-ko.jpg)

**검증**에서 **게이트별**, **세션별**, **실패가 있을 때**를 고릅니다. **증거**를 열면 결과와 원장을 확인할 수
있습니다. 통과 증거가 기록된 검사만 통과로 집계됩니다. 리스와 검사 결과를 자동으로 따라가려면 Python 소스 CLI와
승인된 게이트 도구가 필요합니다.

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

**스킬 관리**의 **Manage skills with the source CLI**를 펼치면 같은 일을 하는 Python 소스 CLI 명령이 나온다.
동봉된 네이티브 CLI에서는 `oah skills list`로 로컬 스킬 폴더를 확인할 수 있다. `--json`을 붙이면 해당 위치를 공유하는
에이전트가 있을 때 `compatible_agents`도 나타난다. [기존 스킬 관리 안내](docs/ko/skills-and-capabilities.md#이미-설치한-스킬-관리)

기술별 스킬 검색과 툴킷 관리는 [Python 소스 CLI](#cli에서-스킬-확인하고-고르기)를 쓴다.

## 소스 CLI로 작업하기

### 소스 CLI

프로젝트 초기 설정, 스킬, 전체 작업 흐름에는 소스 CLI를 쓴다. Git과 Python 3.11 이상이 필요하다.
설치 프로그램은 필요한 도구를 확인하고 빠진 도구를 설치하기 전에 묻는다.

- **macOS.** [install.sh](https://github.com/KenSuh/open-agent-harness/releases/download/v1.7.11/install.sh)를 받아 `SHA256SUMS`와 대조한 뒤, 파일을 받은 폴더에서 `bash ./install.sh`를 실행한다. [macOS CLI 설치 안내](docs/ko/install-macos.md)
- **Windows.** [install.ps1](https://github.com/KenSuh/open-agent-harness/releases/download/v1.7.11/install.ps1)를 받아 `SHA256SUMS`와 대조한 뒤, 파일을 받은 폴더에서 `powershell -ExecutionPolicy Bypass -File .\install.ps1`을 실행한다. [Windows CLI 설치 안내](docs/ko/install-windows.md)

[macOS용 소스 압축 파일](https://github.com/KenSuh/open-agent-harness/releases/download/v1.7.11/open-agent-harness-v1.7.11.tar.gz)
또는 [Windows용 소스 압축 파일](https://github.com/KenSuh/open-agent-harness/releases/download/v1.7.11/open-agent-harness-v1.7.11.zip)을
검증해서 풀고 `install/` 안의 해당 설치 프로그램을 실행해도 된다. `--dry-run`(Windows에서는 `-DryRun`)을 붙이면 진행 단계를 미리 볼 수 있다.

그다음 새 터미널을 열어 버전을 확인한다.

```console
$ oah --version
oah 1.7.11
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

다음 명령은 Git 프로젝트 폴더에서 전체 기능을 제공하는 [Python 소스 CLI](#소스-cli)로 실행한다.
데스크톱 앱에는 별도 동봉 도구가 있다. 설계가 없어도 내장 목록에서 기술별로 스킬을 찾을 수 있다.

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

데스크톱 동봉 도구는 `doctor`, `sections show`, `rules check`, `rules sync`를 제공한다. Python 소스 CLI는
구현, 리뷰, 수정 단계의 배정을 읽는다. 소스 CLI의 `oah call`은 Claude Code와 Codex CLI를 직접 실행한다. 다른 에이전트는
각 도구에서 실행한다. 소스 CLI의 `oah review`는 Codex를 쓰며, 자동 수정 명령인 `oah fix`를 쓰려면
수정 역할에 Codex를 배정해야 한다.

## oah가 챙겨 주는 일

프로젝트 도구와 Python 소스 CLI를 사용해 변경이 어떤 파일, 검사, 결정에 영향을 주는지 확인한다.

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
선택한 에이전트에서 Python 소스 CLI를 사용해 [안내형 설계 대화](docs/ko/skills-and-capabilities.md#안내형-설계)를
시작하거나 이어갈 수 있다.

## 릴리스 기록

<details>
<summary>v0.4.0 릴리스 상세 보기</summary>

## v0.4.0의 새 기능

데스크톱 앱이 나온 v1.0.0에 앞서 [v0.4.0 릴리스](https://github.com/KenSuh/open-agent-harness/releases/tag/v0.4.0)에는
아래 기능이 추가됐다. [v0.4.0 업그레이드 안내](docs/ko/upgrade.md#7-030에서-040으로)

- **설계 기록.** `oah design`은 번호를 매긴 설계 리비전과 승인 기록을 프로젝트 위키에 남겼다.
  `oah packet new --design`은 작업을 승인된 리비전에 연결하고 작업 중에 그 연결을 검사하도록 했다. [설계](docs/ko/concepts.md#설계)
- **확인할 수 있는 출처.** `oah sources`로 설계에 쓰인 공개 출처의 버전과 라이선스를 검증해 스냅샷을 남기고,
  원본이 바뀌었는지 확인할 수 있게 됐다. [설계 출처](docs/ko/design-sources.md)
- **아홉 설계 단계와 검토한 스킬.** `oah design coverage`는 남은 검사와 다시 확인할 검사를 보여 줬다.
  `oah skills find --design`, 스킬을 특정 커밋에 고정하는 검토, 설계나 작업에 맞춰 스킬을 고르는 기능이 추가됐다.
- **네이티브 하위 에이전트와 도구 경로.** `oah call ... --launcher native`는 검사를 마친 작업 지시를 리드가
  네이티브 하위 에이전트에게 넘길 수 있게 했다. `oah capabilities`에는 도구 확인, 경로 설정과 중계 기록이 추가됐다.
  관리형 스킬 전달과 `oah skills find --task`에는 검증된 호스트 프로필이 필요했다. v0.4.0에 그런 프로필이
  포함되지 않아 아무것도 보내기 전에 `OAH_SKILLS_BUDGET_EXCEEDED(target-capacity-unknown)`로 멈췄다.
  [일반 작업과 관리 입장](docs/ko/skills-and-capabilities.md#일반-작업과-관리-입장)
- **리뷰, Jev 호출과 반영 검사.** v0.4.0은 Codex 버전 고정, Jev 오류가 반복된 뒤 쉬는 시간, CI에 맡긴 게이트에
  대한 정확한 HEAD 검사를 추가했다. 리뷰와 평가의 임시 파일은 사용자 전용 폴더로 옮겼다.
  [임시 작업 폴더](docs/ko/concepts.md#임시-작업-폴더)

</details>

## 로드맵

도구가 바뀌면 계획도 바뀔 수 있다. [프로젝트 계획](docs/ko/PLAN.md)과 [릴리스 이력](https://github.com/KenSuh/open-agent-harness/releases)을 참고한다.

### 안내형 설계

[안내형 설계](docs/ko/skills-and-capabilities.md#안내형-설계)

### 예정 작업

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
| [macOS에 설치하기](docs/ko/install-macos.md), [Windows에 설치하기](docs/ko/install-windows.md) | 설치 프로그램 단계별 안내. |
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
