# 업그레이드

`oah`는 그 아래의 모델과 스킬이 바뀌는 만큼 함께 바뀐다. 이 문서는 부분마다 업데이트하는 방법을 설명한다.
`oah` 자체, `oah init`이 프로젝트에 쓴 파일, 스킬 키트 캐시, 프로젝트에 고정된 스킬, MCP 템플릿, 모델 순서다.
이어서 0.3.0에서 0.4.0으로 바뀌는 점을 적고, 마지막으로 `docs/UPSTREAM_SYNC.md`가 무엇을 기록하는지 설명한다.

[English](../upgrade.md)

먼저 열려 있는 리스를 끝내거나 내려놓는다(`oah status`가 목록을 보여 준다). 리스가 하나라도 열려 있으면 스킬
업데이트는 기다린다.

## 1. oah 자체 업데이트

**클론에서 설치했다면**(저장소가 비공개인 동안의 설치 방법이다) 새로 받아서 설치 프로그램을 다시 실행한다.
설치된 `oah`가 체크아웃의 버전으로 바뀐다.

```sh
cd open-agent-harness
git pull
bash install/install.sh --skip-tools
```

Windows에서는 이렇게 한다.

```powershell
cd open-agent-harness
git pull
powershell -ExecutionPolicy Bypass -File .\install\install.ps1 -SkipTools
```

`--skip-tools`(`-SkipTools`)는 도구 확인을 건너뛰고 `oah`만 다시 설치한다. 도구도 확인하려면 빼고 실행한다.

**릴리스로 설치했다면** 저장소의 릴리스 페이지에서 새 태그의 소스 압축 파일과 `SHA256SUMS`를 받는다.
압축을 풀기 전에 압축 파일의 전체 SHA-256을 `SHA256SUMS`의 해당 파일 항목과 대조한다. 항목이 없거나 지문이
다르면 멈춘다. 일치한 뒤에만 압축을 풀고 추출된 소스 폴더에서 포함된 설치 프로그램을 실행한다. macOS에서는
`bash install/install.sh --skip-tools`, Windows에서는
`powershell -ExecutionPolicy Bypass -File .\install\install.ps1 -SkipTools`를 쓴다. 지문 확인 명령은
[macOS에 설치하기](install-macos.md)와 [Windows에 설치하기](install-windows.md)에 있다.

그다음 새 터미널을 열고 확인한다.

```sh
oah --version
oah doctor
```

## 2. oah init이 쓴 파일 새로 고치기

`oah`를 업데이트한 뒤 프로젝트마다 실행한다.

| 명령 | 하는 일 |
|---|---|
| `oah rules check` | `AGENTS.md`의 관리 블록이 새 버전의 문구와 다른지 알려 준다. 읽기만 한다. |
| `oah rules sync` | 관리 블록을 새 문구로 바꾼다. 블록 밖의 내용은 그대로 둔다. |
| `oah init` | 계획을 출력한 다음 빠진 것만 쓴다. `--force` 없이는 사용자 파일을 바꾸지 않고, 위키의 색인과 로그는 어떤 경우에도 바꾸지 않는다. |
| `oah models --refresh` | 엔진의 모델 목록을 지금 다시 읽는다. |

이 명령들이 만든 변경은 작은 작업 하나로 따로 커밋한다.

## 3. 스킬: 키트 캐시, 프로젝트 고정본, 전역 폴더

스킬은 세 종류의 자리에 있고 자리마다 업데이트 방식이 다르다. 전체 규칙은 [툴킷](toolkit.md) 문서에 있다.

| 자리 | 업데이트하는 것 | 언제 |
|---|---|---|
| **키트 캐시.** 작업 트리 밖, `oah` 상태 폴더 안에 있다 | `oah skills update` 또는 자동 확인 | `[skills] auto_update = true`이면 `[skills] update_interval_days`(기본 1일)마다 많아야 한 번 자동으로 확인한다. 리스가 열려 있으면 하지 않는다. `oah skills schedule install`은 같은 확인을 매일 돌리는 OS 항목을 더한다. |
| **프로젝트에 추적되는 사본.** `.claude/skills/`와 `.agents/skills/`에 있다 | `oah skills update --project`만 | 사용자가 실행할 때. 이 명령은 그 폴더에 자기 리스를 잡으므로 작업 하나로 따로 실행하고 결과를 커밋한다. |
| **사용자 전역 스킬 폴더** | `oah skills update --global`만 | 사용자가 실행할 때. 먼저 묻는다. 정해진 일정으로 전역 파일을 바꾸는 일은 없다. |

`oah skills update --check`는 받을 수 있는 업데이트를 알려 주기만 하고 아무것도 쓰지 않는다. 업데이트는 반영하기
전에 모두 검사한다. 이전 라이선스와 일치하고, 스킬마다 제대로 읽히며, 개인정보 스캔을 통과해야 한다.
실패하거나 수상한 업데이트는 마지막으로 정상이던 커밋으로 되돌리고 알린다. 스킬 하나를 지금 상태로 묶어 두려면
`.oah/config.toml`의 `[skills]` 아래 `pins = ["<name>"]`에 이름을 적는다.

같은 스킬의 사본이 여럿 있으면 프로젝트 사본, 키트 캐시, 사용자와 플러그인 사본 순서로 고른다.

## 4. 게이트 검사기 unlazy

unlazy는 `oah`의 게이트 계약을 검증한 커밋 하나에 고정돼 있고 스킬 업데이트는 이것을 옮기지 않는다. 고정
커밋은 `oah`의 새 버전만 바꿀 수 있다. 고정된 사본은 `oah init --with-unlazy`로 설치한다. `--force`는 맞지 않는
프로젝트 사본을 교체하지 못하며 `.oah/config.toml`을 기본값으로 되돌릴 수 있으므로 더하지 않는다. 사본이 맞지
않는 동안 게이트 명령은 `OAH_UNLAZY_UNPINNED`로 거절한다. 복구는 다음 순서로 한다.

1. `OAH_UNLAZY_DIR`이 설정돼 있으면 새 고정 커밋과 일치하는 사본을 가리키게 하거나 해제한다. macOS에서는
   `unset OAH_UNLAZY_DIR`, PowerShell에서는 `Remove-Item Env:OAH_UNLAZY_DIR -ErrorAction SilentlyContinue`를
   쓴다. 이 변수가 설정돼 있으면 그 위치만 검사하므로 다른 사본을 설치해도 우회되지 않는다.
2. `.agents/skills/unlazy`와 `.claude/skills/unlazy`를 확인한다. 맞지 않는 프로젝트 사본마다 프로젝트 밖의
   백업 위치로 옮기거나 더는 필요 없음을 확인한 뒤 직접 지운다. 첫 경로의 예는 macOS에서
   `mv .agents/skills/unlazy ../unlazy-backup`, PowerShell에서
   `Move-Item .agents\skills\unlazy ..\unlazy-backup`이다. 아직 존재하지 않는 백업 경로를 고른다.
   맞지 않는 프로젝트 디렉터리가 있으면 `--force`를 줘도 init은 `OAH_INIT_UNLAZY_EXISTS`를 보고한다.
3. `oah init --with-unlazy`를 다시 실행하고 계획을 확인한 뒤 고정 사본 설치를 승인한다. 기존 설정은 유지하고
   커밋하기 전에 결과를 살펴본다.

## 5. MCP 템플릿

[`mcp/`](../../mcp/README.md)의 템플릿은 띄우는 서버마다 npm 버전을 고정해 두었다. 프로젝트 안에서 새 버전을
확인한다.

```sh
oah skills update --check
oah skills update
oah doctor
```

두 update 명령은 카탈로그에 고정된 MCP 버전을 npm 레지스트리에 조회한다. `OAH_MCP_UPDATE_AVAILABLE`은 새
버전이 있다는 뜻이며 설치됐다는 뜻은 아니다. `--check`는 알리기만 하고 아무것도 쓰지 않는다. `oah skills update`는
스킬 캐시도 업데이트하며 상태 폴더의 `toolkit/updates.jsonl`에 알림을 기록한다. `oah doctor`는 MCP 항목마다
마지막으로 기록된 알림을 오프라인으로 보여 준다. npm에 조회하거나 내 설정이 업데이트됐음을 증명하지 않는다.
`current`는 더 새 버전을 찾지 못했다는 뜻이다. `unused(offline)`이나 `unused(registry error)`는 확인할 수 없었다는
뜻이므로 나중에 다시 시도한다. 어느 명령도 MCP 고정 버전이나 사용자 MCP 설정을 고치지 않는다.

업그레이드하기로 결정하면 내 설정에 합쳐 넣은 사본의 `@<version>` 부분을 고친 뒤 Claude Code나 Codex를 다시
시작한다. 키트 관리자는 `mcp/` 템플릿과 카탈로그의 고정 버전을 별도로 고친다. 서버마다 출처와 라이선스는
[툴킷](toolkit.md) 문서에 있다.

## 6. 모델

v0.2.0에서 v0.3.0으로 올리면 자동 모델 선택이 벤치마크 점수 기준으로 바뀌고 Jev가 난이도를 판정할 수 있다.
이번 릴리스에는 아래에서 설명하는 모델 선택 집계와 내보내기, 선택형 도구 업데이트도 추가된다.
모델은 설정을 고치지 않아도 업데이트를 따라간다.

- 벤치마크 점수, 작업 난이도, `[models] profile`이 Claude와 Codex의 자동 모델을 고른다. 규칙은
  [모델을 고르는 방법](concepts.md#모델을-고르는-방법)에 있다.
- 알려진 모델군의 새 세대는 점수가 생기면 다음 카탈로그 재구성부터 쓰고, 대체되거나 사라진 모델은 같은 재구성부터
  고르지 않는다. 재구성은 CLI 버전이 바뀌거나 `[models] ttl_hours`가 지나거나 `oah models --refresh`를 실행할 때 한다.
  `OAH_MODEL_CHANGED`가 무엇이 바뀌었는지 한 번 알린다.
- 이제 `oah`는 카탈로그를 다시 만들 때 epoch.ai에서 Epoch AI의 공개 벤치마크 파일을 받으므로, 새 점수가 `oah`
  업데이트 없이도 들어온다. 요청은 프로젝트에 대해 아무것도 보내지 않는다. `.oah/config.toml`에
  `[models] fetch_scores = false`를 두면 멈추고, 그때는 `oah`와 함께 배포된 사본이 고른다. 자신의
  `ARTIFICIAL_ANALYSIS_API_KEY`([키](keys.md#artificial-analysis-점수))가 있으면 Artificial Analysis의 점수를 대신 쓴다.
- 이제 Claude의 `haiku`가 골라질 수 있다. 과금될 수 없는 무료 확인으로 `claude --help`가 빼먹은 Claude 별칭을 확인한다.
- `oah`는 실행할 때마다 먼저 모델 카탈로그가 최신인지 확인한다. 사용자가 tier에 고정한 모델이 늘 이긴다.
- 모델이나 추론 강도가 바뀔 때마다 이전 값과 새 값, 시각, 이유를 기록한다.

`oah`는 내 설정을 고치지 않고, 설정은 그대로 동작한다.

- 고정한 모델, `tier_pools`, 내가 적은 `quality_order`, `allowed_models`, `effort_caps`는 뜻이 그대로이며, 전 엔진의 자동
  추론 강도 상한은 `high`로 고정된다(`xhigh`, `max`, `ultra`는 자동 선택되지 않으며 `high` 이하 지원 강도가 없는 모델은
  fail-closed로 거절된다). 과거 영수증, 승인 이력, 카탈로그 메타데이터는 그대로 호환된다.
- **정책 변경 뒤 Jev 정책 다이제스트 재결속.** TypeSafe Jev(`[rerank] enabled = true`)를 쓰는 프로젝트에서 라우팅·강도
  정책 갱신으로 승인된 Jev 범위의 정책 다이제스트가 바뀌어 `consent_stale`로 표시되면(`oah doctor` 또는 프로젝트 도구 상태),
  프로젝트 설정에서 갱신된 Jev 정책 범위를 다시 승인(재결속)해야 새 다이제스트 기준으로 Jev 난이도·모델 판정이 재개된다.
- 옛 기본값 `quality_order = ["opus", "sonnet", "haiku"]`는 설정하지 않은 것으로 치므로 점수가 고른다.
  `oah models`에서 `OAH_MODEL_ORDER_IGNORED`로 알려 준다. 그 줄을 지우거나 다른 모델을 적어 직접 순서를 정한다.
- Codex의 기본값 표시와 내 Codex 설정의 모델은 더 이상 모델을 고르지 않는다. 모델 하나를 계속 쓰려면
  `.oah/config.toml`에 `[engines.<engine>.tiers] <tier> = { model = "<model>" }`로 고정한다.

업데이트한 뒤 실행이 멈출 수 있는 경우는 다음과 같다.

- 최저 기준 아래의 리뷰는 `OAH_MODEL_BELOW_FLOOR`로 거절한다. `--tier low`가 그런 예다. 메시지가 말한 tier를 쓴다.
- 모델 목록이 없거나 `claude --help`를 읽지 못하면 자동 선택이 `OAH_MODEL_CATALOG_UNAVAILABLE`로 멈추고, 쓸 수 있는 점수가
  없으면 `OAH_MODEL_NO_SCORES`로 멈춘다. 모델을 고정하면 둘 다 넘어간다.
- `allowed_models`를 좁혀도 최저 기준은 낮아지지 않는다. 허용된 모델 가운데 기준에 닿는 모델이 없으면 리뷰는
  `OAH_MODEL_BELOW_FLOOR`로, 다른 호출은 `OAH_MODEL_UNRESOLVED`로 멈춘다.

`oah models`는 프로필, 출처와 날짜가 붙은 점수, 지금 tier마다 쓰는 모델과 추론 강도, 빠진 모델과 이유를 보여 준다.
이제 `oah doctor`는 실행할 수 없는 고정 모델을 호출과 같은 오류로 보여 준다. 코드는 [문제 해결](troubleshooting.md#모델)에 있다.

### 이제 Jev가 난이도를 판정한다

TypeSafe Jev를 켰다면(`[rerank] enabled = true`) 이번 업데이트로 Jev가 받는 내용과 그 답이 하는 일이 바뀐다.

- 작업이 얼마나 어려운지 판정하려고 Jev는 이제 작업 이름만이 아니라 작업의 Intent 글(Problem, Desired outcome,
  Success conditions, Constraints, Non-goals)과 Scope 경로를 합쳐 최대 16,000자까지 받는다. 코드, diff, 파일 내용은
  보내지 않고, 개인정보 규칙에 걸린 글이 있으면 아무것도 보내지 않는다. 프로젝트에서 처음 그런 요청을 보낼 때
  `OAH_RERANK_SCOPE_WIDENED`를 한 번 알리고 다시 묻지 않는다. 멈추려면 `.oah/config.toml`의 `[rerank]`에
  `enabled = false`를 둔다.
- 이제 호출의 tier가 규칙 tier와 다를 수 있다. Jev의 확신이 `[rerank] difficulty_min_confidence`(따로 정하지 않으면
  0.6) 이상이면 Jev의 tier로 실행하되 최저 기준 아래로는 내려가지 않고, 실행 기록에 `tier_source=jev`와 규칙
  tier(`rule_tier`)가 남는다. `--tier`나 직접 고친 계획 tier는 그대로 이긴다. Jev가 꺼져 있거나 실패하거나 확신이 낮으면
  전처럼 규칙 tier로 실행한다.
- 키트 규칙은 이제 리드 세션이 설계나 패킷을 쓰기 전에 `oah recommend --kind design --task <task> --request-file <file>`을
  실행하게 하고, 그 단계를 건너뛰면 `oah packet new`가 `OAH_DESIGN_UNJUDGED`로 경고한다. 새 규칙을 `AGENTS.md`에
  들이려면 `oah rules sync`를 실행한다.
- 세션 시작 훅을 설치했다면 `oah init`이 쓴 하위 에이전트 파일이 지금의 모델 선택을 따라가므로, git에
  `.claude/agents/oah-<tier>.md` 변경이 보일 수 있다. 직접 고친 파일은 그대로 두고 `oah doctor`가 알려 준다.

### 모델 선택 세어 보기

`oah models report`는 이 저장소의 실행 기록에서 실행마다 tier와 모델이 어떻게 골라졌는지 세고,
`oah models report --json`은 같은 수를 JSON 객체 하나로 출력한다. 그냥 `oah models`는 그대로다. 새 실행은 필드 두 개를 더
기록한다. `model_judge_confidence`는 판정이 제안한 쌍에 대한 확신도이고(답에 없으면 null), `tier_floor_raised`는 실행한
tier가 최저 기준으로 올라갔으면 true다. 이 업데이트 전에 쓴 실행 기록도 그대로 읽히며 기록되지 않은 것으로 센다. 이 수는
선택이 어떻게 이루어졌는지를 보여 줄 뿐 Jev가 도움이 됐는지는 보여 주지 않는다.

`oah models export`는 실행 폴더마다 tier와 모델 판정 자료와 결과만 담은 JSON 한 줄을 출력해서, 결정적 선택과 Jev의 선택을
실행마다 비교할 수 있게 한다. 프롬프트, 경로, 명령, 작업 이름은 넣지 않고, 오래된 실행이 기록하지 않은 필드는 null로 두고
`not_recorded`에 적는다. 실행 기록을 읽기만 하고 아무것도 바꾸지 않는다. 줄을 남기려면 표준 출력을 파일로 돌린다. 보고서처럼
Jev가 도움이 됐는지는 보여 주지 않는다.

### Claude Code, Codex와 Claude Code 플러그인

이제 `oah`가 도구 자체도 최신으로 맞출 수 있어서, 업데이트를 기억하지 않아도 새 모델이 들어온다. 이 기능은 v0.3.0에
포함돼 있다.

- 기존 프로젝트는 그대로다. `[updates]`에 `after_finish`가 없는 `.oah/config.toml`은 꺼진 것으로 보고, `oah init`은
  그 파일을 다시 쓰지 않으며, `oah doctor`가 이 설정을 한 번 알린다. 켜려면 다음을 더한다.

  ```toml
  [updates]
  after_finish = true
  ```

  새로 실행하는 `oah init`은 한 번 묻고(Yes 권장) 답을 거기에 적는다. `false`로 두면 계속 꺼지고 안내도 사라진다.
- 패스는 Claude Code, Codex와 Claude Code 플러그인 및 그 마켓플레이스를 갱신한다. oah 스킬은 이 패스와 별도로
  기존 일일 점검을 유지한다(`oah skills update`). 요약과 status가 이 사실을 한 줄로 알린다.
- 켜 두면 리스와 진행 중인 run을 남기지 않는 `oah finish`가 백그라운드로 패스를 시작하며, `interval_hours`(기본
  24)마다 많아야 한 번이다. 지금 돌리려면 `oah update`를 실행한다. `oah update status`는 아무것도 실행하지 않고
  마지막 패스를 보여 준다.
- MCP 서버는 바꾸지 않는다. 마켓플레이스가 선언한 명령에 확인이 필요한 Claude Code 플러그인은 직접 처리하도록
  알려 준다. Codex 플러그인은 자동 갱신하지 않는다. `codex plugin marketplace upgrade`로 직접 갱신한 뒤 `/hooks`에서
  훅을 다시 승인한다. 설치된 플러그인이 있거나 설정을 읽을 수 없으면 요약과 status가 이 안내를 되풀이하며, 전체
  결과에는 영향을 주지 않는다. 훅 상태나 승인을 기록하지 않는다. 이미 실행 중인 세션은 다시 시작할 때까지 원래 버전과
  플러그인을 쓴다.
- Claude 마켓플레이스 갱신을 포함한 고정 구성요소마다 검증된 결과나 `unsupported` 결과가 있어야만 `complete`다.
  근거가 없으면 `needs-attention`이며 `oah update status`가 다음 명령을 보여 준다.
  명령 미지원은 도움말을 제대로 읽어야 확인할 수 있다. 도움말을 읽지 못하면 unverified, 시간 초과면 failed다.
- 간격과 확인된 버전은 유효한 `state.json`만으로 결정한다. 상태 파일이 없거나 잘못되면 패스를 실행할 때가 된 것으로
  보고, 존재하는 파일이 잘못됐으면 `OAH_UPDATE_STATE_UNAVAILABLE`로 알린다. `runs.jsonl`은 표시용 이력이며 판단을
  바꾸지 않는다.

자세한 내용은 [작업이 끝난 뒤 도구 업데이트](concepts.md#작업이-끝난-뒤-도구-업데이트)에 있고, 코드는
[문제 해결](troubleshooting.md#도구-업데이트)에 있다.

## 7. 0.3.0에서 0.4.0으로

v0.3.0에서 v0.4.0으로 올리면 `oah`에 설계, 설계 출처, 검토한 스킬을 잇는 설계 단계, 네이티브 하위 에이전트 제안과
능력 경로가 생기고, 짧게 쓰는 폴더가 사용자 전용 임시 작업 폴더로 옮겨 간다. 프로젝트는 고치지 않아도 그대로
동작한다. 새 기능은 쓰기 전까지 아무 일도 하지 않으며, 예외는 아래에 적었다.

- **새 명령.** `oah design`(`oah packet new --design`, `oah packet design` 포함), `oah sources`,
  `oah skills find`, `review`, `candidates`, `read`, `select`, `plan`, `oah capabilities show`, `plan`, `relay`,
  그리고 `oah call --launcher native`와 `oah call settle`이다. [명령 안내](commands.md)에 정리돼 있다.
- **설계를 쓰면 생기는 프로젝트 파일.** `.oah/designs/<project>/`에 설계 기록이 남으며, 그 기록을 바꾼 작업과 함께
  커밋한다. 설계 페이지는 위키의 `designs/` 폴더에 생기고, `index.md`에는 자기 표시 사이에 설계 링크 블록 하나가,
  `log.md`에는 변경마다 기록 하나가 더해진다.
- **작업 트리 밖의 새 상태.** 출처, 스킬 검색과 검토, 작업 선택, 중계 결과는 `oah`의 상태 폴더(저장소의 git 폴더
  안, 또는 `OAH_STATE_DIR` 아래)에 둔다. 거기 있는 것은 커밋하지 않으며, 출처 근거는 지우지 않으므로 그 폴더는
  계속 커진다.
- **임시 작업 폴더가 시스템 임시 폴더 밖으로 옮겨 간다.** 리뷰 스냅샷, 예약 작업 파일, 스킬 설치와 업데이트,
  평가 작업 공간, `git`과 `gitleaks` 실행용 빈 홈 폴더는 이제 Windows에서는 `%LOCALAPPDATA%\oah\scratch`,
  macOS에서는 `~/Library/Caches/oah/scratch`, 그 밖에서는 `${XDG_CACHE_HOME:-~/.cache}/oah/scratch` 아래에
  소유자 전용으로 만든다. 이 변경은 바로 적용된다. 그 폴더가 사용자만의 것임을 증명하지 못하면 명령은
  `OAH_SCRATCH_UNSAFE`로 멈추고 폴더, 이유, 고치는 방법을 알려 준다. 시스템 임시 폴더로 돌아가지 않는다.
  중단된 실행이 남긴 폴더는 직접 지울 때까지 남고, `oah doctor`가 목록을 보여 준다. 규칙은
  [임시 작업 폴더](concepts.md#임시-작업-폴더)에 있다.
- **장애가 이어지면 Jev를 쉰다.** Jev를 켰다면 시간 초과, 네트워크 오류, 429나 529 응답이 다섯 번 잇달아 날 때
  10분 동안 Jev를 건너뛰고(`unused(circuit-open)`) 그동안 규칙이 정한다. `[rerank] circuit_failures`와
  `circuit_open_seconds`로 바꿀 수 있고, `[rerank] max_requests_per_day`(기본은 꺼짐)로 요청 수에 상한을 둔다.
- **v0.3.0의 패킷과 리스는 그대로 동작한다.** 자유롭게 쓴 `## Design` 절은 사용자의 글로 남는다. 작업을 설계에
  묶는 것은 `oah packet design`이 쓰는 구조화 필드뿐이라서, v0.3.0에서 시작한 리스도 계속 검사하고 이어 가고 끝낼
  수 있다.
- **모두 선택인 새 설정.** `[review] codex_version`, `[rerank.judgement]`, `[sources]`, `[skills.discovery]`,
  `[capabilities]`, `[call] launcher`다. 새로 실행한 `oah init`은 `[skills.discovery]`, `[capabilities]`, `[call]`의
  주석 처리된 예시를 쓰고, 이미 있는 `.oah/config.toml`은 다시 쓰지 않는다. `oah skills find`는
  `[skills.discovery] enabled = false`가 아니면 skills.sh에 검색을 보낸다.
- **하위 에이전트 파일.** `oah init`이 `.claude/agents/oah-<tier>.md`에 쓰는 파일에 네이티브 하위 에이전트
  브리프에 관한 줄이 하나 늘어난다. session-start 훅이 설치돼 있으면 고치지 않은 파일은 갱신된다. 그렇지 않으면
  `oah doctor`가 그 파일과 고치는 방법을 알려 주며, 사용자가 고친 파일은 건드리지 않는다.
- **스킬 본문은 검증된 호스트에서만 워커에게 간다.** 이번 릴리스에는 검증된 호스트가 없다. 그래서 연결된 스킬
  본문이나 중계한 도구 결과를 실을 실행과 `oah skills find --task`는 아무것도 보내기 전에
  `OAH_SKILLS_BUDGET_EXCEEDED(target-capacity-unknown)`로 멈춘다.
  [일반 작업의 입장 규칙](skills-and-capabilities.md#일반-작업과-관리-입장)을 참고한다.
  나머지는 [이번 릴리스의 한계](skills-and-capabilities.md#이번-릴리스의-한계)에 있다.

## 8. docs/UPSTREAM_SYNC.md가 기록하는 것

`oah`는 소유자의 하네스가 나아지는 것을 따라간다. [`docs/UPSTREAM_SYNC.md`](../UPSTREAM_SYNC.md)는 그 하네스에서
마지막으로 검토한 커밋과, 검토한 변경마다 한 줄씩 커밋, 요약, 판정을 기록한다.

- **반영(port).** 일반적인 `oah` 기능으로 새로 작성한다. 그 일을 맡은 계획 항목과 pull request를 함께 적는다.
- **건너뜀(skip).** 개인적이거나 소유자에게만 맞는 변경이다.
- **보류(defer).** 나중에 정한다.

그 하네스에서 복사해 오는 것은 없고 실행할 때 의존하지도 않는다. 사용자는 위 1단계의 일반 `oah` 릴리스로
개선 사항을 받는다.
