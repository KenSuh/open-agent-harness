# 명령 한눈에 보기

[README](../../README.ko.md) · [동작 방식](how-it-works.md) · [English](../commands.md)

필요한 명령을 찾는 페이지다. [따라 하기 예제](../../examples/hello-oah/README.ko.md)에서 실행 순서를 보여 준다.
패킷은 작업 문서, 리스는 작업할 파일의 임시 담당 표시, 게이트는 증거를 남기는 검사다.
영향 지도는 변경의 영향을 알려 주고, 위키는 결정을 남긴다. tier는 난이도 등급이며 스킬은 AI가 읽는 작업 지침이다.

| 명령 | 하는 일 |
|---|---|
| `oah init` | 안내형 설정. 도구, 로그인, 프로젝트 파일, 첫 영향 지도를 준비하고 감지된 에이전트 설정에 `oah mcp serve`를 등록한다(`--no-mcp`로 MCP 등록 생략). |
| `oah doctor` | `oah`가 쓰는 도구를 확인하고 빠진 도구마다 설치 명령을 알려 준다. |
| `oah packet new` / `check` / `design` | 작업 패킷(`.oah/tasks/<task>/PACKET.md`)을 만들거나 검사한다. `design`은 작업이 따르는 설계를 적는 Design 섹션을 쓴다. |
| `oah intent show` / `check` | 작업의 의도와 다이제스트, 결속 상태를 보여 준다. |
| `oah preflight` | 시작하기 전에 기본 브랜치, 작업 트리, 리스를 확인한다. |
| `oah start`, `renew`, `status`, `finish`, `release`, `log` | 리스. 경로를 잡고, 연장하고, 목록을 보고, 검사하며 닫고, 내려놓고, 메모를 남긴다. |
| `oah recommend` | 네 가지 난이도 축으로 tier를 고른다. |
| `oah models` | tier마다 쓰는 모델을 보여 주고 `--refresh`로 다시 읽는다. |
| `oah call`, `oah wait` | 단계 하나에 Claude Code나 Codex를 띄우고 실행을 기록한다. 백그라운드 실행을 기다린다. `oah call --launcher native`는 내 AI의 서브에이전트에게 줄 브리프를 제안만 하고, `oah call settle`은 그 결과를 기록한다([스킬과 능력](skills-and-capabilities.md#네이티브-서브에이전트) 참고). |
| `oah gates` | 작업의 게이트 원장을 쓰고, 검토하고, 검사한다. |
| `oah check` | 게이트 CHECK 줄에 쓰는 운영체제 공통 검사. |
| `oah wiki` | 프로젝트 위키의 링크와 출처, 정리 상태를 관리한다. |
| `oah design` | 제품마다 설계를 관리한다. revision과 수락한 revision을 기록하고 위키에 설계 페이지를 둔다. `oah design task`는 작업이 따르는 설계와 그 상태를 보여 주고, `oah design carry`는 바뀐 설계가 작업을 바꾸지 않는다는 판단을 기록한다. |
| `oah sources` | 설계가 기대는 공개 라이브러리와 문서를 따라가며 버전마다 검증 스냅샷을 남기고, 설계의 재료 결정을 그 스냅샷에 비추어 검사한다. [설계 출처](design-sources.md)를 본다. |
| `oah impact` | 파일이나 데이터베이스 객체가 바뀔 때 다시 확인할 것을 알려 준다. |
| `oah eval` | 정답을 숨긴 실제 사례를 재현하고 변형별 결과를 한계와 함께 보여 준다. |
| `oah graph` | graphify가 있으면 그 지식 그래프를 쓴다. |
| `oah review` | Codex 리뷰 라운드를 하나 돌리고 영수증을 남긴다. `review summary`는 pull request에 붙일 블록을 출력한다. |
| `oah fix` | 최근 리뷰의 지적을 Codex가 고치게 하고, 커밋한 수정을 기록에 묶는다. |
| `oah land` | 리뷰한 head 그대로 반영해도 되는지 확인하거나, 사용자가 확인한 뒤 반영한다. |
| `oah rules` | `AGENTS.md`의 공유 규칙 블록을 최신으로 유지한다. |
| `oah skills` | 함께 싣거나 연결된 스킬을 보여 주고, 설치하고, 업데이트한다. 전문 스킬을 찾아 검토하고, 설계가 링크한 스킬을 다시 확인하고, 작업 자신의 필요에 맞춰 고르고, 발주가 담을 스킬 본문을 계획한다. |
| `oah capabilities` | 자식 엔진에 설정된 도구를 보여 주고, 작업의 능력 필요를 계획하고, 리드의 중계 결과를 기록한다. [스킬과 능력](skills-and-capabilities.md)을 참고한다. |
| `oah hooks` | 선택형 Claude Code 훅과 git 훅을 설치하거나 지운다. |
| `oah ci` | 내 프로젝트의 GitHub Actions 검사를 설정한다. |

모든 명령은 `--help`를 받는다. 종료 코드는 `0` 완료, `1` 거절, `2` 사용법 오류 또는 `oah preflight`의 `ABORT` 판정,
`69` 환경 문제다. `75`는 `oah wait`의 제한 시간이 끝나도 실행이 진행 중임을 뜻한다. `75`이면
`oah wait <run-id>`를 다시 실행한다. 거절할 때는 언제나 `OAH_*` 코드로 시작하고 다음에 실행할 것을 알려 준다.

선택형 TypeSafe Jev는 허용된 후보 안에서 모델과 추론 강도를 고를 수 있다.
v0.3.0에서는 난이도도 판정할 수 있다.
[Jev](how-it-works.md#선택형-판정기-jev)에서 이 판정들이 어떻게 동작하는지 설명한다.
[작업 흐름](how-it-works.md#작업-흐름)에서 단계별 보장을, [문제 해결](troubleshooting.md)에서 거절 이유를 설명한다.

## TypeScript 직접 호출 위치 찾기

Git 작업 폴더에서 네이티브 `oah` CLI에 함수가 정의된 파일과 함수 이름을 넘긴다. 입력 경로는 현재
디렉터리를 기준으로 한다. 함수 선언이나 함수 표현식 또는 화살표 함수를 담은 `const`를 찾을 수 있다.

```sh
oah impact src/format.ts --call-sites format --ref HEAD
```

로컬의 지정한 커밋을 조회하며, `--ref`를 생략하면 `HEAD`를 쓴다. 결과에는 커밋 SHA, 저장소 상대 경로,
1부터 세는 줄과 UTF-16 열이 나온다. TypeScript의 import, 별칭, 재내보내기를 따라 연결을 확인한다.
기본으로 최대 40곳을 표시한다. 구조화된 결과는 `--json`, 확인된 전체 위치는 `--top 0`을 사용한다.

조회하는 저장소 밖에 Node.js와 TypeScript 5.9가 필요하다. OAH는 `PATH`에 있는 표준 `tsc` 설치를 찾는다.
다른 신뢰할 수 있는 설치를 쓰려면 `--typescript /absolute/path/to/lib/typescript.js`를 지정한다.
조회는 커밋된 코드와 설정을 읽으며 원격에서 파일을 받거나 프로젝트 코드를 실행하지 않는다.

Git에 추적된 TypeScript의 직접 호출을 센다. 추적된 JavaScript는 import를 해석하는 데 쓴다.
설치된 의존성, 커밋되지 않은 파일, 실행 중 값으로 전달된 함수의 호출은 범위 밖이다.
`incomplete`가 나오면 결과는 확인된 위치의 하한이다. 진단에서 누락된 파일, 해석되지 않은 import,
컴파일러 오류, 입력 제한을 확인한다. 정의를 찾지 못했거나 후보가 여러 개면 별도의 상태로 표시한다.
