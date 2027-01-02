# Linux(`x86_64`)에 설치하기

이 안내는 64비트 Linux(`x86_64` / `amd64`)에서 **OAH 데스크톱**(`.AppImage` 또는 `.deb`)이나 단독 **네이티브 Rust `oah` CLI**(`oah-<version>-linux-x86_64.tar.gz`)를 설치하는 방법을 설명한다. OAH는 100% Pure Rust이며 **Python 런타임이 필요 없다**. 실행 시 `PATH`에 **Git 2.31 이상**(`git --version`)만 있으면 된다.

> **참고.** 공식 Linux 배포 파일은 별도 서명 없이 GitHub Releases에 `SHA256SUMS`와 함께 게시된다. 받은 파일은 설치하거나 실행하기 전에 반드시 SHA-256 지문을 확인한다.

## 1. 설치 방법 고르기

[최신 정식 릴리스](https://github.com/KenSuh/open-agent-harness/releases/latest)에서 `SHA256SUMS`와 함께 원하는 Linux 배포 파일을 내려받는다.

| 파일 | 추천 환경 | 구성 |
|---|---|---|
| `oah-<version>-linux-x86_64.tar.gz` | 헤드리스 서버, SSH 환경, 터미널 전용 작업 | 단독 네이티브 `oah` CLI 바이너리 |
| `OAH_<version>_amd64.deb` | Debian, Ubuntu, Linux Mint, Pop!_OS | 시스템 패키지(`/usr/bin/oah-desktop`, `/usr/bin/oah`) |
| `OAH_<version>_amd64.AppImage` | 배포판에 구애받지 않는 휴대용 데스크톱 앱 | 단일 실행형 AppImage |

아래 명령의 `<version>`은 `SHA256SUMS`에 적힌 숫자 버전(예 `1.9.10`)으로 바꾼다.

### 먼저 체크섬을 검증한다

내려받은 파일의 압축을 풀거나 설치·실행하기 전에 릴리스의 `SHA256SUMS`로 SHA-256 지문을 확인한다.

```bash
sha256sum --check --ignore-missing SHA256SUMS
```

또는 개별 파일의 해시를 계산해 `SHA256SUMS`의 64자리 16진수 값과 비교한다.

```bash
sha256sum "./<downloaded-file>"
```

**지문이 `SHA256SUMS`와 일치할 때만 압축을 풀고 설치하거나 실행한다.** 값이 다르거나 항목이 없으면 멈추고 릴리스 페이지에서 파일과 `SHA256SUMS`를 다시 받거나 소스에서 직접 빌드한다.

## 2. 단독 `oah` CLI 설치(`.tar.gz`)

`oah-<version>-linux-x86_64.tar.gz`의 체크섬을 확인한 뒤 `PATH`에 포함된 디렉터리(예 `~/.local/bin`)로 `oah` 바이너리를 푼다.

```bash
mkdir -p ~/.local/bin
tar -xzf "oah-<version>-linux-x86_64.tar.gz" -C ~/.local/bin oah
chmod 0755 ~/.local/bin/oah
```

`~/.local/bin`이 `PATH`에 없다면 사용 중인 셸 프로필(`~/.bashrc`, `~/.profile` 또는 `~/.zshrc`)에 아래 한 줄을 추가한다.

```bash
export PATH="$HOME/.local/bin:$PATH"
```

새 터미널을 열어 정상 동작을 확인한다.

```bash
oah --version
oah doctor
```

## 3. OAH 데스크톱 설치

OAH 데스크톱은 시스템 GTK3 / WebKitGTK 런타임(`libwebkit2gtk-4.1-0`, `libgtk-3-0`)을 사용하며 `oah-desktop` 옆에 같은 버전의 네이티브 `oah` CLI를 함께 싣는다. 실행하면 `~/.oah/settings.toml`에 사용자 설정을 저장하고 동봉된 CLI를 `~/.oah/bin/oah`에 동기화한다.

### 방법 A. Debian / Ubuntu 패키지(`.deb`)

`OAH_<version>_amd64.deb`의 체크섬을 확인한 뒤 `apt`로 설치하면 부족한 WebKitGTK 런타임 의존성이 자동으로 함께 설치된다.

```bash
sudo apt-get update
sudo apt-get install "./OAH_<version>_amd64.deb"
```

설치가 끝나면 `/usr/bin/oah-desktop`과 `/usr/bin/oah`, 데스크톱 메뉴 항목과 아이콘이 등록된다. 앱 런처에서 OAH를 열거나 터미널에서 `oah-desktop`을 실행한다.

나중에 제거하려면 아래 명령을 실행한다.

```bash
sudo apt-get remove oah
```

### 방법 B. 휴대용 AppImage(`.AppImage`)

`OAH_<version>_amd64.AppImage`의 체크섬을 확인한 뒤 실행 권한을 주고 실행한다.

```bash
chmod +x "./OAH_<version>_amd64.AppImage"
"./OAH_<version>_amd64.AppImage"
```

Ubuntu 24.04 이상이나 컨테이너 환경처럼 FUSE 2(`libfuse2` / `libfuse2t64`)가 설치되어 있지 않다면 `--appimage-extract-and-run` 옵션으로 FUSE 없이 바로 실행할 수 있다.

```bash
"./OAH_<version>_amd64.AppImage" --appimage-extract-and-run
```

실행한 뒤에는 [처음 실행하기](../../README.ko.md#데스크톱-앱-경로-팀-구성하기)를 따라 Git 프로젝트를 열고 규칙을 적용하며 에이전트를 연결한다. AppImage 환경에서 `oah` CLI를 터미널에서 바로 쓰려면 `~/.oah/bin`을 `PATH`에 추가하거나 단독 `.tar.gz` CLI를 `~/.local/bin`에 설치한다(`.deb` 패키지는 이미 `/usr/bin/oah`를 설치한다).

## 4. 소스에서 빌드하기

미리 빌드된 배포 파일 대신 Git 체크아웃에서 네이티브 CLI를 직접 빌드하려면 [rustup](https://rustup.rs)으로 Rust를 설치한 뒤 아래 명령을 실행한다.

```bash
git clone https://github.com/KenSuh/open-agent-harness.git
cd open-agent-harness
cargo build --release --locked -p oah-cli
install -m 0755 target/release/oah ~/.local/bin/oah
```

Debian/Ubuntu에서 OAH 데스크톱을 로컬 빌드하려면 Tauri v2 시스템 라이브러리(`libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, `libxdo-dev`, `libssl-dev`, `patchelf`, `file`)를 먼저 설치하고 [Desktop release updates](../desktop-release.md#linux-x86_64-bundles-and-standalone-cli)를 참고한다.
