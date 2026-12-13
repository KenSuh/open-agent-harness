# 키는 어디에 두나

`oah` 자체에는 키가 필요 없다. Claude Code와 Codex는 각자 로그인하고, 키를 쓰는 선택 기능은 키가 없으면 꺼진
채로 있다. 이 문서는 키마다 어디에 두는지, 없으면 무엇이 꺼지는지, 그리고 절대 굽히지 않는 규칙 하나를 설명한다.

[English](../keys.md)

## 철칙

API 키, 토큰, 비밀번호, 쿠키, OAuth 시크릿, 계정 식별자는 프로젝트 파일, 커밋, 이슈, 로그, 스크린숏 어디에도
들어가지 않는다. `.oah/config.toml`, `.mcp.json`, `AGENTS.md`, 테스트 고정 데이터도 마찬가지다.

- 키는 실행할 때만 환경 변수나 OS 키체인에서 읽는다.
- 템플릿과 문서에는 `${TYPESAFE_API_KEY}` 같은 자리표시자 이름만 쓰고 값은 쓰지 않는다.
- `oah`는 키를 파일에 붙여 넣으라고 하지 않는다. 키를 쓰거나 출력하거나 지시문, 실행 기록, 오류 메시지에 넣지도
  않는다.

## 어떤 키가 있나

| 키 | 쓰는 곳 | 없으면 |
|---|---|---|
| 없음 | `oah` 자체. 리스, 패킷, 게이트, 영향 지도, 위키, 리뷰, 반영 | 모두 동작한다 |
| Claude Code 로그인 | Claude Code. `oah`는 `claude auth status`로 확인만 하고 읽지 않는다. | `oah call claude`를 실행할 수 없다 |
| Codex 로그인 | Codex CLI. `oah`는 `codex login status`로 확인만 하고 읽지 않는다. | `oah review`와 `oah fix`를 실행할 수 없다 |
| `TYPESAFE_API_KEY` | 선택 기능인 TypeSafe Jev 재정렬기 | 정해진 규칙으로 판단하고 Jev를 사용하지 못한 이유를 표시한다. |
| `ARTIFICIAL_ANALYSIS_API_KEY` | 모델을 고를 때 쓰는 선택 기능인 Artificial Analysis 점수. [아래](#artificial-analysis-점수) 참고 | Epoch AI의 공개 점수로 고르고, Artificial Analysis에는 아무것도 보내지 않는다 |
| `CONTEXT7_API_KEY`, `OPENAI_API_KEY` | 툴킷의 `mcp/` 템플릿으로 띄우는 MCP 서버. 서버를 띄울 때 Claude Code나 Codex가 읽는다 | 그 서버가 뜨지 않거나 선택 키 없이 돈다. [툴킷](toolkit.md) 참고 |

## Claude Code와 Codex는 각자 로그인한다

터미널에서 각 도구의 로그인 명령을 직접 실행한다. 로그인이 빠졌으면 `oah init`과 `oah doctor`가 알려 준다.

- **Claude Code.** `claude auth login`
- **ChatGPT 요금제로 쓰는 Codex.** `codex login`
- **API 키로 쓰는 Codex.** Codex는 키를 표준 입력으로 받으므로 키가 명령줄에 드러나지 않는다.

  ```sh
  printenv OPENAI_API_KEY | codex login --with-api-key
  ```

  Windows PowerShell에서는 `$env:OPENAI_API_KEY | codex login --with-api-key`라고 쓴다.

두 도구 모두 자격 증명을 프로젝트 밖의 자기 설정 폴더에 둔다. `oah`는 상태 명령(`claude auth status`,
`codex login status`)을 실행해 로그인했는지만 읽는다.

## oah가 키를 찾는 곳

`oah.secrets`는 이름이 `<NAME>`인 키를 다음 순서로 찾는다. Jev에는 아래의 전송 대상과 승인 조건도 적용한다.

1. **환경 변수 `<NAME>`.** 설정돼 있고 비어 있지 않을 때 쓴다.
2. **OS 키체인.** 서비스 `oah`, 계정 `<NAME>`으로 찾는다.
   - macOS는 내장 `security` 도구로 로그인 키체인을 읽는다.
   - Windows는 자격 증명 관리자에서 대상이 `oah:<NAME>`인 일반 자격 증명을 읽는다.
3. **없음.** 요청에 필요한 승인 조건을 충족했다면 `unused(no key)`라고 알린다.

### 환경 변수에 두기

macOS(zsh)에서는 프로젝트 밖의 `~/.zshrc`에 적는다.

```sh
export TYPESAFE_API_KEY="<your key>"
```

Windows에서는 사용자 변수로 설정한 뒤 새 터미널을 연다.

```powershell
setx TYPESAFE_API_KEY "<your key>"
```

### OS 키체인에 두기

키체인을 쓰면 셸 설정 파일에도 키가 남지 않는다. 두 명령 모두 값을 따로 물어보므로 셸 기록에도 남지 않는다.

macOS:

```sh
security add-generic-password -s oah -a TYPESAFE_API_KEY -w
```

Windows(명령 프롬프트나 PowerShell):

```powershell
cmdkey /generic:oah:TYPESAFE_API_KEY /user:oah /pass
```

## 키만으로는 재정렬기가 켜지지 않는다

안내형 `oah init`은 TypeSafe에 보내는 내용과 요금이 발생할 수 있다는 점을 설명하고 프로젝트 설정을
`.oah/config.toml`에 저장한다.

```toml
[rerank]
enabled = true
provider = "typesafe"
```

데스크톱에서 **설정 → Jev → Jev API 키**를 열고 키를 붙여넣는다. 앱에서 기기의 키 저장소에 저장됐는지 확인한다.
**연결 확인**으로 공식 TypeSafe 주소에 테스트 요청을 한 번 보낼 수 있다. 키를 교체하거나 삭제하면
이 기기의 모든 프로젝트에 적용된다.

**프로젝트 설정 → Jev → Jev 설정 편집**에서 **이 프로젝트에서 Jev 사용**을 켠다. **Jev 승인 검토**를 열어 쓸 기능을 고른다.
**선택한 기능 검토**에서 기능별로 보내는 정보, 한도, 전송 대상을 확인한 뒤 **이 기기에서 승인**을 누른다.
영향 지도 순서를 바꾸려면 **Jev로 영향 지도 결과 순서 바꾸기**(`[impact].rerank = true`)도 켠다.

저장한 키 하나로 공식 TypeSafe 주소에서 승인한 영향 지도 순서, 스킬 순서, 난이도 조언, 모델 선택 기능을 쓸 수 있다.
기존 영향 지도 승인은 계속 유효하다. 다른 기능도 쓰려면 그 기능을 따로 검토하고 승인한다.
**이 기기에서 끄기**를 누르면 해당 프로젝트의 CLI Jev 요청도 중단된다.

CLI는 허용된 경우에 환경 변수 `TYPESAFE_API_KEY`를 우선 사용한다.
그 밖의 CLI 판단에는 환경 변수와 해당 기능의 설정을 사용한다.
프로젝트에 새 기능을 승인했다면 OAH CLI v1.6.2 이상을 사용한다. 이전 버전에서는 그 프로젝트의 기기 승인 기록을 읽을 수 없다.

패킷 계획, 지시문, 실행 기록과 영향 결과에 실행 상태가 표시된다.

| 결과 | 뜻 |
|---|---|
| `rerank=used` | 재정렬기가 돌아 후보 순서를 다시 매겼다. 후보를 더하거나 빼지는 않는다. |
| `rerank=unused(not-enabled)` | `[rerank] enabled`가 `true`가 아니다. 기본값이다. |
| `rerank=unused(no key)` | 이 요청에 사용할 키가 없다. **설정 → Jev → Jev API 키**에서 확인한다. |
| `rerank=unused(no-consent)` | 이 기기에서 해당 프로젝트의 기능을 검토하고 승인한다. |
| `rerank=unused(consent-stale)` | 승인 조건이 바뀌었다. 다시 검토하고 승인한다. |
| `rerank=unused(consent-revoked)` | 이 기기에서 해당 프로젝트의 Jev를 껐다. |
| `rerank=unused(key-locked)` 또는 `rerank=unused(key-denied)` | 키 저장소를 잠금 해제하거나 OAH의 접근을 허용한다. |
| `rerank=unused(key-store-unavailable)` | 기기의 키 저장소를 쓸 수 없다. 설정에서 상태를 확인한다. |
| `rerank=unused(disabled-by-brief)` | 명령에 `--no-rerank`를 줬거나 패킷에서 껐다. |

CLI 연동에서 별도의 HTTPS 주소를 쓰려면 정확한 주소를 승인하고
`[rerank.typesafe].key_name`으로 전용 환경 변수 키를 지정한다.

## Artificial Analysis 점수

모델 선택은 Epoch AI의 공개 점수를 쓰므로 키가 필요 없다. 자신의 Artificial Analysis 키가 있으면 `oah`는 그 점수를 대신
쓴다. 키는 `ARTIFICIAL_ANALYSIS_API_KEY`라는 이름으로 위처럼 환경 변수나 OS 키체인에 둔다.

macOS:

```sh
security add-generic-password -s oah -a ARTIFICIAL_ANALYSIS_API_KEY -w
```

Windows(명령 프롬프트나 PowerShell):

```powershell
cmdkey /generic:oah:ARTIFICIAL_ANALYSIS_API_KEY /user:oah /pass
```

재정렬기와 달리 이 기능은 키만 있으면 켜진다. `[models] fetch_scores`의 기본값이 `true`이기 때문이다. `false`로 두면 Epoch AI를
포함한 모든 점수 요청이 멈춘다.

- `oah`는 모델 카탈로그를 다시 만들면서 Artificial Analysis에 물어보기 바로 전에만 키를 찾고, 요청의 `x-api-key` 헤더에만
  싣는다. 키를 저장하거나 출력하거나 기록하지 않는다.
- 자료는 내 컴퓨터의 `oah` 상태 폴더에 `models/benchmarks-aa.json`으로만 남고 저장소에는 들어가지 않는다. `oah`는 맞춘
  모델마다 지수 값 하나만 남기고 응답의 나머지는 버린다.
- Artificial Analysis는 출처 표시를 요구하므로 `oah`는 이 점수를 보여 주는 곳마다
  `Artificial Analysis, https://artificialanalysis.ai/`를 함께 보여 준다.
- 키를 지우면 다음 갱신 때 `oah`가 그 자료를 더 쓰지 않고 사본도 지운다.

## 키가 git에 들어가지 않게 막는 장치

- `oah init`은 `.env`, `.env.*`, `*.pem`, `*.key`, `.oah/secrets*`, `.claude/settings.local.json`을
  `.gitignore`에 넣는다.
- 선택형 `pre-push` 훅(`oah hooks install pre-push`)은 push할 커밋만 gitleaks로 검사하고 무언가 나오면
  `OAH_PUSH_SECRETS`로 거절한다.
- `oah land --check`는 반영할 커밋을 검사하고 gitleaks가 없으면 거절한다(`OAH_LAND_SCAN_REQUIRED`).
- CI 시작 워크플로(`oah ci init`)는 push와 pull request마다 gitleaks 작업을 돌린다. [CI 스타터](ci-starter.md)를
  참고한다.

## 키가 새어 나갔다면

1. **먼저 키를 바꾼다.** 발급한 곳에서 새 키로 교체한다. 커밋이나 push, 로그에 한 번 들어간 키는 1분 뒤에
   지워도 이미 노출된 것이다.
2. 그다음 파일과 커밋에서 지우고 정리한 이력을 push한다.
3. 새 키는 위에서 설명한 대로 환경 변수나 키체인에 둔다.
