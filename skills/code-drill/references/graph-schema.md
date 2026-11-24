# Code-Drill Graph JSON Schema (`schemaVersion: "1.0"`)

`viewer-template.html`과 `drill_cli.py render`는 특정 프로그래밍 언어에 종속되지 않는 표준 `DrillGraph` JSON 포맷을 입력으로 받는다.
내장된 **C# (Roslyn)**, **TypeScript (TS Compiler API)**, **Go (`go/ast` + `go/types`)**, **Rust (`syn` AST)** 분석기 외에 향후 **C++, Python** 등의 정적 분석기를 추가하거나 코딩 에이전트가 직접 그래프 데이터를 생성할 때 아래 스키마를 따른다.

---

## 최상위 구조

```json
{
  "schemaVersion": "1.0",
  "metadata": {
    "title": "패킷 수신 및 처리 흐름",
    "query": "네트워크로 데이터를 받아서 패킷으로 만든 것을 처리하는 함수부터 흐름을 보여줘",
    "language": "csharp",
    "projectRoot": "C:/repo/MyServer",
    "generatedAt": "2026-11-24T11:00:00+09:00",
    "summary": "수신 버퍼에서 패킷 프레임을 파싱한 뒤 패킷 프로세서 큐를 거쳐 각 핸들러 구현체로 분기 처리합니다.",
    "rootNodeIds": ["node_1"],
    "stats": {
      "definitionCount": 12,
      "nodeCount": 15,
      "analyzedFileCount": 8
    }
  },
  "definitions": {
    "<symbolId>": { /* SymbolDefinition */ }
  },
  "nodes": [
    { /* TreeNode */ }
  ]
}
```

---

## `SymbolDefinition` 명세

각 함수·생성자·프로퍼티 접근자·클래스 엔트리의 원본 코드와 내부 호출 지점(`callSites`)을 정의한다.

| 필드 | 타입 | 설명 |
| :--- | :--- | :--- |
| `symbolId` | `string` | 워크스페이스 내 고유 심볼 식별자 |
| `name` | `string` | 표시용 짧은 멤버 이름 (예: `SendData`, `ClientSession()`) |
| `containingType` | `string` | 네임스페이스/패키지를 포함한 상위 타입명 |
| `shortType` | `string` | 짧은 클래스/구조체명 (예: `MainServer`) |
| `containingTypeSymbolId` | `string \| null` | 소속 로컬 클래스/구조체 전체 정의의 `symbolId` (헤더 `[클래스 보기]` 버튼 연결용) |
| `signature` | `string` | 함수 또는 타입 전체 시그니처 문자열 |
| `kind` | `string` | `Method`, `Constructor`, `PropertyGet`, `PropertySet`, `LocalFunction`, `Lambda`, `Function`, `Class`, `Struct`, `Enum`, `Record`, `Interface`, `TypeAlias`, `Namespace` |
| `language` | `string` | `csharp`, `go`, `typescript`, `cpp`, `rust` 등 |
| `filePath` | `string` | `projectRoot` 기준 상대 경로 (`/`) |
| `startLine` | `number` | 파일 내 시작 라인 번호 (1-based) |
| `endLine` | `number` | 파일 내 종료 라인 번호 (1-based) |
| `code` | `string` | 공통 선행 들여쓰기가 정리된(dedented) 코드 스니펫 (`\n` 구분) |
| `summary` | `string` | 에이전트가 작성한 한글 요약 설명 |
| `category` | `string` | `core`, `handler`, `utility`, `logger` |
| `callSites` | `CallSiteInfo[]` | 코드 스니펫 내 클릭 및 화살선 연결 지점 목록 |

### `CallSiteInfo` 명세

| 필드 | 타입 | 설명 |
| :--- | :--- | :--- |
| `callSiteId` | `string` | 해당 `SymbolDefinition` 내 고유 호출/참조 ID (예: `cs_1`) |
| `linkKind` | `string` | `"call"` (함수/생성자 실행 흐름, 초기 자동 전개) \| `"member"` (프로퍼티·필드·상수 참조, 클릭 시 전개) \| `"type"` (로컬 클래스·인터페이스 구현체·구조체·열거형 참조, 클릭 시 전개) |
| `line` | `number` | 원본 파일 절대 라인 번호 (1-based) |
| `relativeLine` | `number` | `code` 첫 줄 기준 상대 라인 인덱스 (`line - startLine`, 0-based) |
| `column` | `number` | `code`의 해당 줄 내 하이라이트 시작 컬럼 (1-based) |
| `endColumn` | `number` | 하이라이트 종료 컬럼 (1-based, exclusive) |
| `calleeText` | `string` | 코드 내 하이라이트할 식별자 문자열 (예: `Send`, `GetSessionByID`) |
| `declaredSymbol` | `string` | 호출부에 선언된 인터페이스/기반 심볼명 (예: `ISessionTransport.TrySendRaw`) |
| `dispatchKind` | `string` | `direct` \| `interface` \| `virtual` \| `override` \| `abstract` \| `delegate` \| `indirect` \| `type` \| `member` |
| `targetSymbolIds` | `string[]` | 연결할 **실제 구현체**들의 `symbolId` 배열 (복수 구현체면 모두 포함) |
| `targetMemberLines` | `Record<string, number> \| null` | 대상 타입 정의 카드를 열었을 때 자동 스크롤 및 강조 표시할 멤버 선언 라인 번호 매핑 (`symbolId -> line`) |
| `edgeNote` | `string` | 화살표 위에 표시할 짧은 보조 라벨 (선택) |

---

## `TreeNode` 명세

동일한 함수가 여러 경로에서 호출될 때 선 꼬임을 막기 위해 호출 경로별로 별도의 `TreeNode` 인스턴스를 생성한다.

- **첫 번째 등장 심볼**: `isDuplicate: false`, `initiallyCollapsed: false` -> 초기 화면에서 펼쳐진 코드 창으로 표시됨.
- **반복 등장(중복) 및 재귀 심볼**: `isDuplicate: true`, `primaryNodeId: "<첫 등장 nodeId>"`, `initiallyCollapsed: true` -> 초기 화면에서는 접혀 있으며, 사용자가 코드 내 호출 심볼(`↻`)을 클릭하면 `definitions`를 참조해 하위 흐름까지 즉시 동적으로 펼쳐진다.

> 참고: `drill_cli.py annotate`를 사용하면 `definitions`와 루트 정보만 있어도 `nodes` 트리를 규칙에 맞게 자동으로 재계산해 준다.
