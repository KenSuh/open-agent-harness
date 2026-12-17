# macOS에 설치하기

**데스크톱 앱부터 설치하려면** [README 데스크톱 설치 안내](../../README.ko.md#데스크톱-앱)에서 Apple Silicon용 DMG(`macOS 13+`)와 `SHA256SUMS`를 받아 `shasum -a 256`으로 검증한 뒤 **응용 프로그램** 폴더로 옮겨 실행하세요. 처음 실행이 막히면 **시스템 설정 → 개인정보 보호 및 보안 → 그래도 열기**에서 허용한 다음 [처음 실행하기](../../README.ko.md#데스크톱-앱-경로-팀-구성하기)를 따라 프로젝트를 열고 에이전트에게 요청하면 됩니다.

아래 안내는 macOS 13 이상에서 **네이티브 Rust `oah` CLI**를 설치하거나 소스에서 빌드할 때 사용한다. v1.8.0부터 OAH는 100% Pure Rust이며 **Python 런타임이 필요 없다**. 가장 빠른 방법은 위 OAH 데스크톱을 설치한 뒤 **설정 → 일반 → 터미널 명령 → 'oah' CLI를 PATH에 설치**를 고르는 것이며, 소스에서 직접 빌드(`cargo build --release -p oah-cli`)할 수도 있다.

## 1. 설치 방법 고르기

방법은 두 가지다. 어느 쪽이든 같은 설치 프로그램이 같은 질문을 한다.

**클론에서 설치한다.** 먼저 `git`이 있어야 한다.
`git --version`이 실패하면 `xcode-select --install`을 실행하고 열리는 창에서 설치를 끝낸다. 그다음 아래
명령을 실행한다.

```bash
git clone https://github.com/KenSuh/open-agent-harness.git
cd open-agent-harness
bash install/install.sh
```

**릴리스에서 설치한다.** [최신 정식 릴리스](https://github.com/KenSuh/open-agent-harness/releases/latest)에서
소스 압축 파일과 `SHA256SUMS`를 받는다. `SHA256SUMS`에 적힌 파일과 이름이 같은 압축 파일을 사용한다.
`oah`를 쓰려면 Git이 필요하다.

압축을 풀기 전에 SHA-256을 계산한다. `<downloaded-archive>`는 받은 파일 이름으로 바꾼다.

```bash
shasum -a 256 "./<downloaded-archive>"
```

전체 지문을 릴리스의 `SHA256SUMS`에서 해당 파일의 값과 비교한다. 16진수 문자의 대소문자는 무관하다.
**일치할 때만 압축을 풀고 설치 프로그램을 실행한다.** 지문이 다르거나 항목이 없으면 멈추고 릴리스 페이지에서
서로 맞는 압축 파일과 지문 파일을 다시 받거나 클론 방법을 쓴다. 검증한 뒤 압축을 풀고 소스 폴더에서 터미널을
열어 안에 있는 설치 프로그램을 실행한다.

```bash
bash install/install.sh
```

설치 프로그램 소스에 적힌 릴리스 링크 형식은
`https://github.com/KenSuh/open-agent-harness/releases/download/<version>/install.sh`이다.
실제 공개된 파일은 저장소의 릴리스 페이지에서 찾는다. 체크아웃 사본에는 아직 릴리스 핀 자리표시자가 있으므로
위의 검증된 소스 압축 파일 방법은 별도 설치 파일이 공개되었다고 가정하지 않는다.

## 2. 설치 프로그램이 하는 일

아무것도 바꾸지 않고 단계만 먼저 보려면 `--dry-run`을 붙인다. 설치 프로그램은 순서가 있는 계획을 만들고
출력만 한다. 도구나 버전 검사, 안내식 설정을 실행하거나 프로필을 읽지 않는다. 설치된 도구는 실제 실행에서만
확인하므로 계획에는 조건별 명령이 함께 나온다. 직접 받은 압축 파일의 지문을 검증해 주지는
않으므로 위의 지문 확인을 먼저 마친다. 동의하면서 계획을 실행하려면 `--dry-run` 없이 다시 실행한다. 실제 릴리스 다운로드와 모든 리디렉션은 HTTPS만 허용한다.

설치는 다섯 단계로 진행된다.

1. **Rust 툴체인 확인(소스 빌드 시에만).** OAH 데스크톱은 Python 런타임 없이 바로 동작하는 네이티브 `oah` 바이너리를 함께 싣고 있다. 소스에서 직접 빌드하려면 [rustup](https://rustup.rs)으로 Rust를 설치한 뒤 `cargo build --release -p oah-cli`를 실행한다.
2. **`oah`가 쓰는 도구를 확인한다.** 찾은 도구와 없는 도구를 표로 보여 주고 설치 계획을 이어서 보여 준다.
   빠진 도구마다 **공식 설치 명령을 그대로** 보여 준다. 짧은 안내와 공식 페이지도 함께 보여 주고
   `Install now? [y/N]`라고 묻는다. `y`를 입력해야만 설치하고 다른 답은 건너뛴다. 비밀번호가 필요한
   설치 프로그램은 직접 비밀번호를 묻는다. `oah`는 비밀번호를 보지 않는다.
3. **`oah`를 설치한다.** uv가 있으면 `uv tool install --force <이 폴더>`로 설치한다. uv가 없으면
   `pipx`를 쓰고 그것도 없으면 마지막으로 `python -m pip install --user`를 쓴다.
4. **새 터미널이 `oah`를 찾는지 확인한다.** 새 터미널 창이 열릴 때와 같은 방식으로 셸을 띄워 `oah`를
   찾아본다. 찾지 못하면 `uv tool update-shell`을 권한다. 이 명령은 셸 프로필을 고친다. 그래서 `y`라고
   답할 때만 실행한다. pipx나 pip로 설치했다면 `~/.zprofile`에 넣을 한 줄을 대신 보여 준다.
5. **`oah doctor`를 실행한다.** 모든 도구를 나열하고 빠진 도구마다 설치 명령을 알려 준다.

모두 갖춰지면 마지막 줄이 `OAH_INSTALL_OK`다. 필수 도구 가운데 아직 없거나 쓸 수 없는 것이 있으면
`OAH_INSTALL_INCOMPLETE`가 나오고 그 위의 목록이 할 일을 알려 준다. 끝나면 새 터미널 창을 열고 프로젝트
폴더로 가서 `oah init`을 실행한다.

### Bridge on Gemini와 Chrome, Antigravity 연결

OAH 데스크톱을 한 번 실행하면 네이티브 CLI가 설치됩니다. uv나 pipx로 소스 CLI도 설치했다면,
`oah bridge …`는 `~/.oah/bin/oah` 또는 `OAH_HOME` 아래의 네이티브 CLI로 명령을 전달합니다.
PATH에서 다른 `oah`가 선택되면 `oah doctor`가 두 경로를 보여줍니다. IDE의 MCP 설정에는
데스크톱에서 등록한 네이티브 CLI의 절대 경로를 사용하세요.

1. **OAH 데스크톱 → 설정 → Gemini 연결**에서 연결합니다. Gemini를 쓸 Chrome에서
   `chrome://inspect/#remote-debugging`을 열어 원격 디버깅을 켭니다.
2. `needs_macos_permission`이 나오면 **시스템 설정 → 개인정보 보호 및 보안 → 파일 및 폴더**에서
   MCP를 실행한 앱(Antigravity 또는 터미널 등)의 **Google Chrome** 접근을 허용합니다.
   호스트 앱이 목록에 없으면 **전체 디스크 접근 권한**을 이용하세요. 오류가 계속되면 호스트 앱을
   재시작합니다. 아래 명령으로 설정 페이지를 바로 열 수 있습니다.

   ```sh
   open "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders"
   ```

3. `bridge_status`가 `access: "unverified"`이면 확인된 로컬 에이전트 세션을 사용하거나
   **프로젝트 설정 → 에이전트의 Gemini 사용**에서 허용합니다. 터미널의 프로젝트 폴더에서도 허용한 뒤
   OAH를 통해 Antigravity를 시작할 수 있습니다.

   ```sh
   oah bridge workers allow
   oah bridge run agy
   ```

   별도로 열어 둔 Antigravity GUI에는 프로젝트 권한이 소급 적용되지 않습니다. 새 세션에서
   `access: "worker"` 또는 확인된 로컬 세션에서 `access: "interactive"`가 표시되는지 확인하세요.
4. `chrome_approval_required` 상태에서는 OAH 데스크톱의 **Chrome 접근 요청**을 누르거나
   지원되는 로컬 터미널에서 `oah bridge setup --check`를 실행합니다. Chrome에 뜨는 OAH 전용
   팝업에서 **허용**을 누르고, 필요하면 Gemini에 로그인한 후 `bridge_status`를 다시 확인합니다.
   OAH가 현재 Chrome 세션에서 Gemini 로그인을 확인하면 `ready`가 표시됩니다. 상태 조회만으로
   승인 팝업이 열리지는 않습니다.

브라우저 조작이 필요하면 [Chrome DevTools MCP의 공식 Antigravity 설정](https://github.com/ChromeDevTools/chrome-devtools-mcp/blob/main/docs/client-configurations.md#antigravity)을
따르세요. [자동 연결 문제 해결 안내](https://github.com/ChromeDevTools/chrome-devtools-mcp/blob/main/docs/troubleshooting.md)로
호스트 권한을 확인할 수 있습니다. Chrome 승인은 클라이언트별로 필요합니다. OAH는 로컬의
`DevToolsActivePort`로 Chrome을 찾으므로 Chrome 확장을 로드하거나 다른 클라이언트를 승인해도
OAH 연결에는 별도 승인이 필요합니다. `oah-gemini-planner`는 텍스트 자문용입니다. Gemini의
이미지 생성 화면을 포함한 웹 UI 조작에는 브라우저 도구를 사용하세요.

### 옵션

| 옵션 | 하는 일 |
|---|---|
| `--yes` | 하나씩 묻지 않고 빠진 도구를 모두 설치한다. 그래도 셸 프로필은 고치지 않는다. |
| `--dry-run` | 모든 단계를 보여 주기만 하고 아무것도 바꾸지 않는다. |
| `--skip-tools` | 2단계를 건너뛰고 `oah`만 설치한다. |

## 3. Claude Code와 Codex에 로그인하기

2단계에서 로그인 상태도 확인한다. 로그인되어 있지 않으면 다음 순서를 안내한다.

1. **새** 터미널 창을 연다.
2. 안내된 명령을 실행한다. Claude Code는 `claude auth login`이고 Codex는 `codex login`이다.
3. 브라우저에서 로그인을 마치고 돌아와 Enter를 누른다.

그러면 각 도구의 상태 명령(`claude auth status`, `codex login status`)으로 다시 확인한다. 비밀번호와
키는 그 도구에만 남는다. `s`를 입력해 건너뛰고 나중에 로그인해도 된다. `oah doctor`가 언제든 다시
확인한다.

Claude Code를 쓰려면 Pro, Max, Team, Enterprise 또는 Console 계정이 있어야 한다. Codex는 ChatGPT 요금제
로그인이나 API 키로 쓸 수 있다.

## 도구 목록

| 도구 | 필요 여부 | macOS 공식 명령 |
|---|---|---|
| git | 필수 | `brew install git` 또는 `xcode-select --install` |
| Rust (`cargo`) | 소스 빌드 전용(데스크톱 사용 시 불필요) | `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \| sh` |
| Claude Code | 필수 | `curl -fsSL https://claude.ai/install.sh \| bash` |
| Codex CLI | 필수 | `brew install --cask codex` 또는 `npm install -g @openai/codex` |
| uv | 권장 | `curl -LsSf https://astral.sh/uv/install.sh \| sh` |
| Node.js | 권장, 게이트를 쓰는 프로젝트에서는 필수 | `brew install node` |
| unlazy | 권장 (게이트) | `oah init --with-unlazy`로 `oah` 게이트를 검증한 고정 커밋 설치 |
| graphify | 권장 | `uv tool install graphifyy` |
| gh | 권장 | `brew install gh` |
| gitleaks | 권장 | `brew install gitleaks` |
| jq | 권장 | `brew install jq` |
| ripgrep (`rg`) | 권장 | `brew install ripgrep` |

`brew`로 시작하는 명령은 [Homebrew](https://brew.sh)가 있어야 실행된다. Homebrew가 없으면 안내 화면이
그 도구의 다운로드 페이지를 대신 보여 준다. `brew install node`는 현재 Node.js 릴리스를 설치하고 PATH에
올린다. unlazy는 Node 16 이상에서 돌아간다.

설치 프로그램은 unlazy를 설치하지 않는다. 프로젝트 안에서 `oah init --with-unlazy`가 설치한다. `oah` 게이트를
검증한 커밋을 설치하고, 게이트 명령을 실행하기 전에 그 커밋과 스크립트 지문을 검증한다.

프로젝트가 게이트를 쓰기 시작하면 `oah doctor`는 Node를 필수로 센다. `.oah/tasks/*/GATES.md` 파일이
있거나 `.oah/config.toml`에 `[gates]` 섹션이 있으면 게이트를 쓰는 것으로 본다. 단 그 섹션에
`enabled = false`가 있으면 쓰지 않는 것으로 본다. 그 전까지 Node는 권장 도구다.

Aside(브라우저 작업)와 Orca(데스크톱 앱)는 꼭 필요하지 않다. 쓰고 싶으면 각자의 다운로드 페이지에서
설치한다.

## 문제가 생기면

- **설치한 뒤 `oah: command not found`가 나온다.** 새 터미널 창을 연다. 그래도 안 되면
  `uv tool update-shell`을 실행하거나 설치 프로그램이 보여 준 줄을 `~/.zprofile`에 넣는다.
- **pip가 "externally managed environment"라고 한다.** 위의 명령으로 uv를 설치하고 설치 프로그램을
  다시 실행한다.
- **어떤 도구의 설치가 실패했다.** 그 도구가 남긴 메시지를 읽고 원인을 고친 뒤 `bash install/install.sh`를
  다시 실행한다. 이미 설치된 도구는 건드리지 않는다.
- **전체를 다시 확인하고 싶다.** `oah doctor`를 실행한다.
