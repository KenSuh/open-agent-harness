[English](../release-history.md) · **한국어**

# 릴리스 기록

[README 및 최신 버전 다운로드](../../README.ko.md) · [GitHub Releases에서 전체 버전 보기](https://github.com/KenSuh/open-agent-harness/releases)

## v1.9.11 슈퍼바이저 IPC FD 누수 수정, 외부 워커 리스 동기화, 스킬·플러그인 사용량 자동 집계 및 YAML 파서 개선

- 슈퍼바이저 데몬 `handle_subscribe`의 소켓 FD·세마포어 누수(`OAH_SUP_IPC_UNAUTHENTICATED: unexpected end of file`)를 수정하고 `tokio::io::split` 기반 피어 EOF 즉시 회수를 적용했습니다. 동시 연결 한도 초과 시 상호 인증을 유지한 채 `OAH_SUP_IPC_OVERLOADED`를 반환하며, `oah supervisor stop --force`·`ensure_started_async`·데스크톱 **슈퍼바이저**에서 PID 시작 시각·소유자 검증을 거쳐 먹통 데몬을 안전하게 강제 복구·재시작합니다.
- 외부 워커(`origin: external`)가 새 리스로 재바인딩(`HeartbeatParams.lease_id`)되어 만료 `Alert`를 해소하고 `.git/oah/leases.json`이 비워졌을 때 자동 완료되도록 동기화했습니다. 또한 `oah hooks install usage-track`(Claude Code `PostToolUse` 훅)과 Claude Code·Codex·Antigravity 유계 증분 세션 로그 스캐너(해시 `tool_use_id` 중복 제거)로 `skill-plugin-meta.json` 사용량을 자동 집계하며, `SKILL.md` YAML 프론트매터 파서가 들여쓰기 멀티라인 스칼라와 `description:` 내 비따옴표 콜론(`:`)을 허용하도록 개선했습니다. [v1.9.11 전체 릴리스 노트](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.11)

## v1.9.10 Grok 5 지원, Grok CLI 헤드리스 실행 수정, 벤치마크 연동 및 알림 접기

- **Grok 5 (`grok-5-beta` / `grok-5`)** 전면 지원: ANSI 이스케이프를 제거하는 공용 `Available models:` 파서와 xAI 공식 스펙(`low`/`medium`/`high`/`max`, 576k 컨텍스트, 128k 기본 출력, 도구·비전·구조화 출력, $2/$6 리스트 가격), Epoch AI 및 Artificial Analysis(`xai`) 벤치마크 수집, `2027-01-02` 내장 Epoch AI 스냅샷(`grok-4.5`/`4.6`/`4.7` 반영), 정상 모델 기준 Grok 세대 우선 선택, Grok CLI 헤드리스 `-p`(`--single`) 스폰 수정 및 공식 설치 문서 URL(`https://docs.grok.com/build/overview`) 갱신을 반영했습니다.
- 데스크톱 **슈퍼바이저** 워치독 알림에서 미확인 알림만 상단에 기본 표시하고 확인된 과거 알림은 기본 접힘 토글로 정리했습니다(한/영). [v1.9.10 전체 릴리스 노트](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.10)

## v1.9.9 만료된 머지 완료 리스 자동 정리 및 작업 중 원클릭 리스 해제

- 이미 만료(`stale == true`)된 연결 워크트리 리스라도 브랜치가 통합 브랜치(`main`/`master`/`trunk`/`develop`/`origin/HEAD`)에 머지 완료된 것이 엄격히 증명되면 자동 해제하도록 확장하고(미머지 만료 리스는 만료 경고 유지), 데스크톱 프로젝트 복원·전환 시 자동 동기화와 `WorkingView`의 `onSupervisorChanged` 실시간 갱신을 연동했습니다.
- **작업 중** 화면에서 `session-expired` 상태일 때 영향 지도 오류 문구·**영향 지도 열기** 버튼 대신 세션 만료 안내를 정확히 표시하고, 프로젝트·`lease_id` 고정 검증을 거치는 원클릭 **리스 해제**(`project_release_lease`) 버튼을 추가했습니다. [v1.9.9 전체 릴리스 노트](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.9)

## v1.9.8 머지 완료 워크트리 리스 자동 정리 및 워크트리 영향 지도 동기화

- 연결된 Git 워크트리 브랜치가 통합 브랜치(`main`/`master`/`trunk`/`develop`/`origin/HEAD`)에 이미 머지되었는데 `oah finish`/`oah release` 없이 종료되어 **작업 중**과 **슈퍼바이저**에 남아 있던 리스를 엄격한 Git 머지 증명(`is_lease_landed_on_main`: `rebase`/`ff-only`·머지 후 편집 배제)과 `lease_id` 고정 해제(`release_lease_by_id`)로 자동 정리하고, 데스크톱 실행 직후 동기화 및 슈퍼바이저 UI **강제 종료** 시 연결 리스 동시 해제를 추가했습니다.
- **영향 지도 → 새로 고침** 실행 시 메인 체크아웃뿐 아니라 활성 리스를 가진 연결된 Git 워크트리의 영향 지도도 함께 갱신(중복 제거·선택 펜스·취소 인식·15초 예산)하고, **작업 중 → 다시 확인** 클릭 시 세션별 영향 지도 최신성도 즉시 다시 조회하도록 개선했습니다. [v1.9.8 전체 릴리스 노트](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.8)

## v1.9.7 리스 세션 자동 슈퍼바이저 연동 및 워크트리 슈퍼바이징 강화

- `oah start` · `oah renew` · `oah release` 실행 시 활성 리스 세션을 내장 슈퍼바이저 데몬에 자동 등록·갱신·종료하고, 데스크톱·CLI(`oah supervisor status`)·MCP(`oah_worker_status`·`oah_lease_status`) 조회 시 이미 진행 중인 리스도 자동 동기화하도록 개선했습니다(만료 리스 경보 보존 및 수동 Kill 리스 비부활 포함).
- Git `common_dir` 기반 정본 `project_id`로 메인 저장소와 연결된 Git 워크트리(Orca 워크스페이스 포함)를 단일 프로젝트로 통합하고, `oah_evidence_check`(워크트리 기준 스코프·규칙 드리프트·`GATES.md` 검증), `oah hook pre-commit`(`ScopeViolation` 경보), `oah gates check`(`EvidencePassed`/`EvidenceFailed` 이벤트 및 워커 하트비트) 등 종단간 슈퍼바이징을 보강했습니다. [v1.9.7 전체 릴리스 노트](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.7)

## v1.9.6 홈 디렉터리 저장소의 `oah impact` 쿼리 경로 수정

- 홈 디렉터리(`$HOME`) 하위에 위치한 저장소에서 `oah impact <파일>` 또는 `oah impact --changed-since <ref>` 실행 시 `ProjectDto.root`의 UI 축약 경로(`~/...`)가 그대로 전달되어 `OAH_IMPACT_PATH` 또는 `OAH_IMPACT_GIT_FAILED` 오류가 발생하던 문제를 수정했습니다. `cmd/impact/native.rs`가 세션의 검증된 정규 `PathBuf` 프로젝트 루트를 반환하도록 변경해 상대/절대 파일 쿼리와 `--changed-since` 조회가 모든 플랫폼에서 정상 동작합니다.
- `$HOME` 하위 저장소에서 `oah impact build`, 상대·절대 경로 쿼리, `--changed-since`를 검증하는 크로스플랫폼 회귀 테스트(`impact_home_path`)를 추가했습니다. [v1.9.6 전체 릴리스 노트](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.6)

## v1.9.5 Impact Map 바이너리 자산 지원 및 `exclude_globs` 추가

- `.mp4`·`.png`·`.webp`·`.otf`·`.ttf` 등 바이너리 미디어·폰트·아카이브 자산이 포함된 저장소에서 발생하던 `OAH_IMPACT_INPUT_LIMIT` 오류를 해소했습니다. 워크트리 캡처·`build_data`·리비전/기본 브랜치 스냅샷·라이브 쿼리 전반에서 바이너리 내용 읽기를 생략하고, 변경/미추적 바이너리는 64 KiB 스트리밍 SHA-256 해시(`Folder::sha256_working_file`)로 추적하며 `files` 인덱싱·하드링크/심볼릭링크 검증(`Folder::check_working_file`) 및 `.svg`/`.gltf`/사용자 지정 `db_globs` 텍스트 스캔을 그대로 유지합니다.
- `.oah/config.toml` `[impact]` 섹션에 `exclude_globs` 옵션을 추가해 대용량 비코드 경로를 명시적으로 제외할 수 있게 하고(미설정 시 기존 `tool` 해시 100% 보존), `OAH_IMPACT_INPUT_LIMIT` 안내 문구와 Rust 1.101.0 `publication.rs` clippy 호환성을 보강했습니다. [v1.9.5 전체 릴리스 노트](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.5)

## v1.9.4 최신 모델 벤치마크, 8개 에이전트 실시간 라우팅, `low` 추론 및 스킬 자동 선택 강화

- 내장 Epoch AI 벤치마크를 `2026-12-25` 스냅샷(25개 모델: `gpt-6.3-astra`, `gpt-6.2-sol`, `gpt-6.2-astra`, `claude-opus-5-6`, `claude-sonnet-5-6`, `claude-fable-5-2` 포함)으로 갱신하고, 명시 허용/고정이 없는 구세대(`superseded`) 모델을 자동 라우팅에서 제외하며 v1.9.1 이전 `catalog.json` 캐시를 자동 갱신합니다.
- 로그인된 8개 에이전트(`antigravity`/`agy`, `gemini`, `opencode`, `copilot`, `cursor`, `grok`)의 읽기 전용 실시간 카탈로그 탐색을 추가해 Antigravity 모델의 정확한 추론 접미사(`-low`, `-medium`, `-high`, `-xhigh`)와 CLI `--help` 추론 옵션을 그대로 반영합니다.
- 한·영 단순 프롬프트와 `oah supervisor` 자동 추론 선택(`--effort` 미지정 시)에서 `low` 추론까지 자연스럽게 선택되도록 개선하고, `code-review`·`design`·`modern-web-guidance` 스킬 자동 선택 규칙과 프로젝트 로컬 스킬을 보존하는 Supervisor attach 모드 자동 주입을 연동했습니다. [v1.9.4 전체 릴리스 노트](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.4)

## v1.9.3 macOS Bridge 전체 디스크 접근 권한 안내 및 크로스플랫폼 Chrome 설정 개선

- macOS ad-hoc 서명 빌드에서 초기 Bridge 셋업부터 **전체 디스크 접근 권한**(`Privacy_AllFiles`)을 우선 안내하고, 원클릭 설정 열기 버튼(`bridge_open_macos_settings`)·`Cmd + Q` 종료 후 재실행 단계·**OAH 재시작** 버튼(`app_restart`)을 제공합니다.
- Developer ID 서명 빌드(**파일 및 폴더** 기본 경로)에서도 **다시 확인**이 1회 실패하면 즉시 **전체 디스크 접근 권한** 단계로 자동 전환됩니다.
- Linux에서 `XDG_CONFIG_HOME` 및 `/opt/google/chrome/google-chrome` 경로의 Chrome 탐지를 지원하고, Windows/Linux 환경의 `chrome_debugging_unavailable` 안내를 보강했습니다. [v1.9.3 전체 릴리스 노트](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.3)

## v1.9.2 락 안정화, Linux 스폰 재시도, README 개선

- Unix/macOS 전반(`lease_document`, `impact_map_store`, `wiki_build_lock`, `fsx/staging`)에 명시적 `flock(LOCK_UN)` `Drop` 해제와 duplicate-fd 회귀 테스트를 추가해 병렬 `fork/exec` 중 zero-wait 락 경합 플레이크를 근본 해소했습니다.
- `proc::capture`와 `proc::tree::run_with_stdio`에 Linux 일시적 `ETXTBSY`(`ExecutableFileBusy`) 오류에 대한 데드라인 내 제한된 스폰 재시도를 추가했습니다.
- GitHub Sponsors(`.github/FUNDING.yml` 및 README 링크)를 활성화하고, README 아키텍처 다이어그램을 라이트/다크 자동 전환 SVG로 반영했습니다. [v1.9.2 전체 릴리스 노트](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.2)

## v1.7.15 네이티브 CLI 확대와 데스크톱 도구

- 내장 Rust CLI에서 프로젝트 초기화, 설계 작업, 리스와 작업 완료, 스킬과 소스 관리를 지원하는 범위를 넓혔습니다.
- macOS와 Windows의 OAH 데스크톱에서 Wiki 인덱스, Impact Map, Jev 기기 설정을 네이티브 코드로 처리했습니다.
- **설정 → 일반**에서 동봉 `oah` CLI를 `PATH`에 설치하고, **프로젝트 설정**에서 프로젝트별 도구와 연결을 관리하며, **설정 → 일반**에서 데스크톱 업데이트를 확인할 수 있습니다(Windows에서는 `oah.exe` 실행 여부를 먼저 확인). [v1.7.15 전체 릴리스 노트](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.7.15)

## v1.7.14 번들 CLI 설치와 프로젝트 설정

- macOS와 Windows에서 **설정 → 일반**의 CLI 설치 기능을 사용하면 앱에 포함된 `oah` 명령을 새 터미널에서 쓸 수 있습니다.
- 프로젝트별 도구와 연결은 **프로젝트 설정**에서 관리하고, 데스크톱 업데이트는 **설정 → 일반**에서 확인할 수 있습니다.
- Windows에서는 업데이트를 적용하기 전에 번들 CLI(`oah.exe`)가 실행 중인지 확인합니다. [v1.7.14 전체 릴리스 노트](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.7.14)

## v1.7.13 데스크톱 초기 설정과 Bridge 진단

- **시작** 화면에서 Claude Code나 Codex에 기본 스킬을 설치할 수 있습니다. Orca 관련 스킬은 필요할 때 개별 설치합니다.
- 기존 문서를 위키에 통합할 때 로그인한 Claude Code 또는 지원되는 Codex를 선택할 수 있습니다.
- **Bridge on Gemini**에서 Chrome 연결을 설정하고 권한 및 작업자 상태를 확인할 수 있습니다. [v1.7.13 전체 릴리스 노트](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.7.13)

## v1.7.12 위키 그래프와 DB 연결 지도

- 프로젝트 상단에서 **위키 그래프**와 **DB 연결 지도**를 각각 새 창으로 엽니다. 노트와 SQL 관계를 검색하고 각 연결의 근거를 확인할 수 있습니다.
- **위키**와 **영향 지도**의 설명을 줄이고 그림 안내를 추가했습니다. **설정**은 일반, Jev, Gemini 연결 탭으로 나뉩니다.
- 마지막 프로젝트 복원 기능을 개선하고, 앱을 열고 닫을 때 화면이 부드럽게 전환됩니다. macOS에서 `Cmd+Q`를 누르면 OAH의 종료 확인 창이 열립니다. 작업 리스와 증거 게이트는 갱신하는 동안 마지막으로 확인한 결과를 표시합니다. [v1.7.12 전체 릴리스 노트](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.7.12)

## v1.7.11 데스크톱 작업 흐름

- **첫 설정**에서 폴더를 열고 에이전트의 로그인 상태와 적용할 규칙을 확인하세요. 준비 결과를 확인한 뒤 **다음 할 일**에서 필요한 작업을 바로 열 수 있습니다.
- **위키**는 통합한 문서, 새로 저장하거나 재사용한 노트와 선택에서 빠진 문서를 보여 줍니다. **작업 중**은 에이전트별 리스와 1차·2차 영향을 보여 주고, **검증**은 각 검사의 결과와 증거를 모아 보여 줍니다.
- **Jev 자동 사용**을 켜면 이 기기에서 프로젝트에 승인된 기능을 이어서 쓸 수 있습니다. **Antigravity**는 CLI에서 확인한 로그인 상태를 보여 주며, **OpenCode**는 저장된 연결과 확인이 필요한 경우를 표시합니다.
- 새 OAH 앱 아이콘과 시작·작별 화면을 적용했습니다. 종료 확인에서는 읽을 수 있는 진행 중 세션과 검증 상태를 요약합니다. [v1.7.11 전체 릴리스 노트](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.7.11)

<details>
<summary>시작·종료 확인·작별 화면 보기</summary>

[![새 이미지와 함께 에이전트 확인 및 최근 프로젝트 열기 진행 상태를 보여 주는 OAH 시작 화면.](../assets/desktop-v1.7.11/launch-ko.jpg)](../assets/desktop-v1.7.11/launch-ko.jpg)
[![창을 닫기 전에 예제 프로젝트의 작업 상태를 보여 주는 OAH 종료 확인.](../assets/desktop-v1.7.11/quit-ko.jpg)](../assets/desktop-v1.7.11/quit-ko.jpg)
[![새 OAH 앱 아이콘과 진행 중인 작업 표시 개수를 보여 주는 작별 화면.](../assets/desktop-v1.7.11/farewell-ko.jpg)](../assets/desktop-v1.7.11/farewell-ko.jpg)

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
- 기본 제공 Orca CLI·오케스트레이션·TypeSafe·skill-creator 스킬과 Matt Pocock·Ponytail·Humanize Korean 플러그인의 버전을 갱신했습니다. Context7 템플릿은 4.9.7을 사용합니다. [툴킷 카탈로그](toolkit.md)에서 각 버전을 확인할 수 있습니다.

## v1.7.7 프로젝트 위키와 영향 지도 바로가기

- 프로젝트 이름 옆의 **위키**를 누르면 목차 노트가 열립니다. 목차가 없으면 위키 검색 또는 준비 화면이 열립니다.
- **영향 지도**를 누르면 선택한 프로젝트의 탐색기가 열립니다. 파일, 테이블, 루틴을 찾아 연결 관계를 더 불러올 수 있습니다.
- 창이 좁으면 제목 줄이 여러 줄로 나뉘어 프로젝트 이름과 두 바로가기를 볼 수 있습니다.

## v1.7.4 데스크톱 업데이트

- **플러그인 관리**에서 Claude Code 플러그인을 업데이트하면 선택한 마켓플레이스를 새로 고치고 실제 설치 버전을 확인합니다.
- **스킬 관리**에서 OAH가 설치한 사용자 스킬의 새 버전을 검토하고 바로 적용할 수 있습니다.

## v1.7.3 기존 문서의 위키 통합과 Grilling

- **프로젝트 도구 → 기존 문서 통합**에서 폴더 범위를 정하거나 찾은 문서를 전체 선택할 수 있습니다. 로그인된 Claude Code로 통합을 시작하면 분석과 저장 진척도가 표시됩니다. OAH는 문서를 링크가 달린 위키 노트로 정리하고, 설정과 승인이 있는 경우 Jev를 사용합니다. [기존 문서 통합](concepts.md#프로젝트-위키)
- **팀워크플로우**에서 문답형 설계를 시작하거나 이어갈 때 Grilling을 적용해 한 번에 한 질문씩 진행합니다.

## v1.7.2 프로젝트 준비 및 작업 스킬

- 데스크톱에서 프로젝트를 열면 위키를 먼저 준비하고 영향 지도를 만듭니다. **프로젝트 도구**에서 진행 상태와 필요한 조치를 확인할 수 있습니다. 이미 준비된 위키와 영향 지도는 그대로 이어서 사용합니다.
- OAH가 시작하는 Claude와 Codex 작업은 최신 스킬·플러그인 상태를 읽습니다. UI 작업은 설치된 프런트엔드와 시각 QA 스킬을 고를 수 있습니다. Python 소스 CLI의 `oah capabilities show --engine claude` 또는 `--engine codex`로 플러그인 상태를 봅니다. [스킬 선택과 사용 기록](skills-and-capabilities.md)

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
- 연결 확인과 CLI에서 키 없음, 키 저장소 사용 불가, 기능 승인 필요를 구분해 안내한다. [Jev 설정 및 승인](keys.md#키만으로는-재정렬기가-켜지지-않는다)

## v1.6.1 수정 사항

- **Windows 콘솔 창.** 백그라운드에서 에이전트를 확인하거나 프로젝트 명령을 실행할 때 별도의 콘솔 창이 열리지 않습니다.
- **Windows의 구버전 Git.** Git 2.31 미만이 감지되면 현재 버전과 필요한 버전을 안내합니다. 경고창을 닫으면 OAH가 종료됩니다.

[v1.6.1 전체 릴리스 노트](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.6.1)

## v0.4.0의 새 기능

데스크톱 앱이 나온 v1.0.0에 앞서 [v0.4.0 릴리스](https://github.com/KenSuh/open-agent-harness/releases/tag/v0.4.0)에는
아래 기능이 추가됐다. [v0.4.0 업그레이드 안내](upgrade.md#7-030에서-040으로)

- **설계 기록.** `oah design`은 번호를 매긴 설계 리비전과 승인 기록을 프로젝트 위키에 남겼다.
  `oah packet new --design`은 작업을 승인된 리비전에 연결하고 작업 중에 그 연결을 검사하도록 했다. [설계](concepts.md#설계)
- **확인할 수 있는 출처.** `oah sources`로 설계에 쓰인 공개 출처의 버전과 라이선스를 검증해 스냅샷을 남기고,
  원본이 바뀌었는지 확인할 수 있게 됐다. [설계 출처](design-sources.md)
- **아홉 설계 단계와 검토한 스킬.** `oah design coverage`는 남은 검사와 다시 확인할 검사를 보여 줬다.
  `oah skills find --design`, 스킬을 특정 커밋에 고정하는 검토, 설계나 작업에 맞춰 스킬을 고르는 기능이 추가됐다.
- **네이티브 하위 에이전트와 도구 경로.** `oah call ... --launcher native`는 검사를 마친 작업 지시를 리드가
  네이티브 하위 에이전트에게 넘길 수 있게 했다. `oah capabilities`에는 도구 확인, 경로 설정과 중계 기록이 추가됐다.
  관리형 스킬 전달과 `oah skills find --task`에는 검증된 호스트 프로필이 필요했다. v0.4.0에 그런 프로필이
  포함되지 않아 아무것도 보내기 전에 `OAH_SKILLS_BUDGET_EXCEEDED(target-capacity-unknown)`로 멈췄다.
  [일반 작업과 관리 입장](skills-and-capabilities.md#일반-작업과-관리-입장)
- **리뷰, Jev 호출과 반영 검사.** v0.4.0은 Codex 버전 고정, Jev 오류가 반복된 뒤 쉬는 시간, CI에 맡긴 게이트에
  대한 정확한 HEAD 검사를 추가했다. 리뷰와 평가의 임시 파일은 사용자 전용 폴더로 옮겼다.
  [임시 작업 폴더](concepts.md#임시-작업-폴더)
