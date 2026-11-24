---
name: code-drill
description: >-
  Traces and visualizes end-to-end code execution and call flows starting from a specified
  function, class, or natural-language feature entry point into a self-contained interactive
  HTML canvas (.code-drill/*.html). Resolves interfaces, virtual/abstract methods, and delegates
  to concrete implementations (including multiple implementations), includes all in-repository
  calls, and renders resizable/draggable code windows connected by orthogonal arrows.
  Use when the user asks to trace, drill down, or show the full code flow from a function,
  class, or packet/request pipeline (e.g., "SendData 함수에서 시작해서 끝까지 흐름을 보여줘",
  "패킷을 받아 처리하는 함수부터 흐름을 모두 보여줘").
---

# Code Drill Skill

사용자가 특정 함수·클래스 또는 특정 기능 진입점(예: 네트워크 수신·패킷 처리 진입점)에서 시작해 끝까지 이어지는 코드 흐름을 보여달라고 요청할 때 이 스킬을 사용한다.

> **경로 기준**: 아래 명령에서 `<SKILL_DIR>`은 현재 읽고 있는 이 `SKILL.md` 파일이 위치한 폴더 경로다.

---

## 핵심 원칙

1. **인터페이스가 아닌 실제 구현체 표시**: 인터페이스(`interface`), 추상(`abstract`), 가상(`virtual`/`override`) 멤버 및 타입 참조는 반드시 실제 구현체 코드로 연결한다. 복수의 구현체가 선택될 수 있으면 **모든 구현체**를 빠짐없이 포함한다.
2. **함수 흐름 + 로컬 레포지토리의 모든 클래스·멤버 포함**: 외부 런타임/표준 프레임워크 API는 제외하되, 로컬 레포지토리에 구현 소스가 존재하는 함수·생성자·프로퍼티·필드·로컬 클래스·구조체·열거형은 모두 추출하여 사용자가 뷰어에서 어떤 로컬 코드든 끝까지 클릭해 열어볼 수 있게 한다. (초기 화면에서는 실행 호출 흐름만 자동 전개되며, 반복 호출 함수와 클래스·멤버 정의는 클릭 시 즉시 펼쳐진다.)
3. **단일 HTML 저장 및 자동 실행**: 결과물은 분석 대상 프로젝트의 `.code-drill/` 폴더 아래에 외부 의존성 없는 단일 `.html` 파일로 생성하고 기본 브라우저로 즉시 연다.

---

## 실행 절차 (Step-by-Step Workflow)

### Step 1. 시작 진입점(Entry Point) 식별

1. **클래스·함수가 명시된 요청** (예: *"MainServer 클래스의 SendData 함수에서 시작해서 끝까지 흐름을 보여줘"*):
   - 필요시 심볼 검색으로 정확한 이름과 위치를 확인한다:
     ```bash
     python "<SKILL_DIR>/scripts/drill_cli.py" search --root "<TARGET_REPO>" --query "SendData"
     ```
2. **동작·역할로 설명된 요청** (예: *"게임 서버에서 네트워크로 데이터를 받아서 패킷으로 만든 것을 처리하는 함수에서 시작해서 흐름을 모두 보여줘"*):
   - 먼저 `drill_cli.py search` (`Receive`, `Packet`, `Parse`, `Dispatch`, `Handler` 등) 및 파일 읽기를 통해 **실제 흐름이 시작되는 최상위 진입 함수**(예: 소켓/세션 수신 콜백 함수)를 찾아낸다.

### Step 2. 정적 호출 및 구현체 그래프 추출

- **C# 프로젝트 (`.sln`, `.csproj`, `.cs` 포함 레포지토리)**:
  Roslyn 기반 분석기를 통해 프로젝트 내 모든 직접 호출, 인터페이스 복수 구현체, `virtual`/`override` 구현체, 델리게이트 바인딩, 그리고 로컬 클래스·프로퍼티·필드 정의를 모두 추출한다.
  > **팁**: 여러 독립 샘플/튜토리얼 프로젝트가 한 저장소에 섞여 있는 경우 `--root`에 대상 진입점이 속한 `.csproj` 또는 `.cs` 파일 경로를 지정하면 해당 프로젝트와 `<ProjectReference>` 의존 체인만 정밀하게 분석된다.
  ```bash
  python "<SKILL_DIR>/scripts/drill_cli.py" extract \
    --root "<TARGET_CSPROJ_OR_REPO>" \
    --entry "<ClassName.MethodName>" \
    --title "<한글 흐름 제목>" \
    --query "<사용자의 원본 요청 문장>" \
    --output "<TARGET_REPO>/.code-drill/tmp-graph.json"
  ```
  *(시작점이 여러 개이거나 별도 워커 스레드 진입점도 함께 포함해야 할 경우 `--entry` 옵션을 여러 번 전달할 수 있다.)*

- **기타 언어 프로젝트 (Golang, TypeScript, C++, Rust 등)**:
  전용 정적 분석기가 아직 없는 언어는 에이전트가 코드베이스를 추적하여 [graph-schema.md](./references/graph-schema.md) 규격의 JSON 파일을 생성한 뒤 Step 4의 `render` 명령으로 동일하게 시각화한다.

### Step 3. 간접 흐름 점검 및 한글 요약 작성 (`annotations.json`)

1. 추출된 `tmp-graph.json`의 `definitions` 목록을 확인한다.
2. 큐/채널 기반 비동기 워커 스레드 소비 루프나 리플렉션/어트리뷰트 기반 패킷 핸들러 디스패치처럼 정적 호출만으로 이어지지 않은 구간이 있다면 [csharp-indirect-patterns.md](./references/csharp-indirect-patterns.md)를 참고하여 추가 심볼을 추출·병합하고 `extraLinks`로 연결한다.
3. 전체 흐름 요약(`summary`), 각 함수 카드의 한글 설명(`summaries`), 주요 분기 화살표 라벨(`edgeNotes`)을 담은 오버레이 JSON 파일(`<TARGET_REPO>/.code-drill/tmp-annotations.json`)을 작성한다:
   ```json
   {
     "title": "MainServer.SendData 데이터 전송 흐름",
     "summary": "세션 ID로 활성 세션을 조회한 뒤 전송 버퍼를 송신하고, 타임아웃 예외 시 세션을 안전하게 종료합니다.",
     "summaries": {
       "MainServer.SendData": "세션 조회 후 데이터를 전송하며 예외 발생 시 로그 기록 및 세션 종료를 수행합니다.",
       "GameAppServer.GetSessionByID": "세션 딕셔너리에서 세션 ID에 해당하는 세션 인스턴스를 검색합니다.",
       "AppSessionBase.Send": "바이트 배열 구간을 ArraySegment로 감싸 내부 전송 로직으로 전달합니다."
     },
     "edgeNotes": {
       "AppSessionBase.InternalTrySend@121": "전송 계층 구현체 분기"
     },
     "extraLinks": []
   }
   ```

### Step 4. 인터랙티브 HTML 뷰어 생성 및 실행

```bash
python "<SKILL_DIR>/scripts/drill_cli.py" render \
  --input "<TARGET_REPO>/.code-drill/tmp-graph.json" \
  --annotations "<TARGET_REPO>/.code-drill/tmp-annotations.json" \
  --output "<TARGET_REPO>/.code-drill/<의미있는-파일명>.html"
```

- 렌더링이 끝나면 임시 JSON 파일(`tmp-graph.json`, `tmp-annotations.json`)은 정리(삭제)해도 된다.
- 생성된 `.html` 파일 경로와 전체 코드 흐름의 핵심 단계를 한국어로 간결하게 요약해 사용자에게 안내한다.

---

## 검증 체크리스트

결과를 안내하기 전에 다음 사항을 확인한다:
- 생성된 `.html` 파일이 `<TARGET_REPO>/.code-drill/` 내에 정상 생성되었는가?
- 인터페이스/추상 호출 구간에 실제 구현체(복수일 경우 모두)가 `definitions` 및 `callSites.targetSymbolIds`에 포함되었는가?
- 각 주요 코드 창에 이해를 돕는 짧은 한글 `summary`가 입력되었는가?
