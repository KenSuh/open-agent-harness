### OAH 작업 절차

사용자가 Git 프로젝트에서 OAH로 작업을 요청하면 OAH 소스 CLI를 쓴다. 편집 전에 `oah start --help`로 확인한다. 사용할 수 없으면 소스 CLI가 필요하다고 알리고 [설치 안내](https://github.com/KenSuh/open-agent-harness#install)를 연결한다.

1. 이 작업의 기존 리스를 쓰거나 `oah start --task <task> --agent <you> --scope <path> --gates .oah/tasks/<task>/GATES.md`로 잡는다. 작업 폴더와 수정할 위키 경로도 범위에 넣는다. 리스가 겹치면 멈춘다.
2. 원장이 없으면 `oah gates new <task>`로 만들고 예시를 이번 작업의 검증 항목으로 바꾼다. `oah impact refresh`로 로컬 영향 지도를 맞춘다. 프로젝트 위키에 색인이 있으면 읽는다.
3. `oah gates check <task>`로 검증한다. 실행 승인이 필요하면 검사 명령을 보여 주고 사용자 승인 후에 `--approve`를 붙인다. 실패를 알리고 확인한 근거를 기록한다.
4. 결정과 출처를 위키에 남기고, 위키를 수정했다면 `oah wiki maintain --task <task>`를 실행한다. 입력이 바뀌면 지도를 새로 고친 뒤 `oah finish --task <task> --agent <you> --summary <result>`를 실행한다. 남은 작업이나 검증을 알린다.
