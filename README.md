# code-drill

코딩 에이전트(Antigravity, Claude Code, Codex CLI 등)에게 자연어로 코드 흐름 분석을 요청하면, 시작 함수(또는 클래스·기능 진입점)부터 끝까지 이어지는 **실제 구현체 코드 창들과 꺾인 화살선 다이어그램**을 단일 인터랙티브 `.html` 파일로 생성해 브라우저에 띄워주는 에이전트 스킬입니다.

---

## 주요 특징

- **인터페이스가 아닌 실제 구현체 연결**
  - `interface`, `abstract`, `virtual`/`override` 메서드·프로퍼티·타입 참조 시 실제 동작하는 **구상 구현체(Concrete Implementation)** 코드를 찾아 연결합니다.
  - 선택 가능한 구현체가 여러 개면 **모든 복수 구현체**를 빠짐없이 분기하여 보여줍니다.
- **함수 흐름 + 로컬 클래스·멤버 전체 드릴다운**
  - 초기 화면에는 실행 호출 흐름을 깔끔하게 펼쳐 보여주며, 코드 내부의 **모든 로컬 클래스·구조체·열거형·프로퍼티·필드·상수·`var` 추론 타입**에도 클릭 링크(청록색 점선 밑줄)가 활성화됩니다.
  - 멤버(예: `Config.SendTimeOut`, `_connected`) 클릭 시 해당 멤버가 구현된 클래스를 열고 **선언 라인으로 자동 스크롤 및 하이라이트**합니다.
  - 각 함수 창 헤더의 **`클래스 보기 ▸`** 버튼으로 소속 클래스 전체 코드를 언제든 옆에 펼쳐볼 수 있습니다.
- **델리게이트 및 패킷 핸들러 추적**
  - 필드·프로퍼티·생성자 인자·딕셔너리에 바인딩된 `Func<>` / `Action<>` 델리게이트 및 핸들러 디스패치 흐름을 자동 추적합니다.
- **상황에 맞춘 2D 하이브리드 배치 (`아래 + 옆`) & 꺾인 화살선**
  - 깊이 파고드는 핵심 호출 체인과 복수 구현체 분기는 **아래 방향(`↓`)** 으로, 조회·유틸리티·로거·참조 클래스는 **오른쪽 옆(`→`)** 으로 겹침 없이 자동 배치합니다 (`아래+옆` / `세로(↓)` / `가로(→)` 전환 가능).
  - 코드 본문을 가리지 않도록 전용 드롭 레인과 통로를 계산하는 **직각 우회 화살선(Orthogonal Routing)** 을 기본 적용합니다.
  - 반복 등장하는 동일 함수(`↻`)는 선 꼬임을 막기 위해 기본 접힘 처리되며, 클릭 시 즉시 펼치거나 원본 창으로 이동할 수 있습니다.
- **독립 실행형 단일 HTML 저장 및 공유**
  - 외부 CDN이나 서버 없이 오프라인에서도 동작하며, `💾 HTML 저장` 버튼으로 현재 창 위치·크기·펼침 상태를 그대로 보존한 단일 `.html` 파일로 내보낼 수 있습니다.
- **다국어 확장 설계**
  - 1차로 **C# (Roslyn 기반 정밀 분석기)** 을 기본 내장하며, 언어 중립적인 `DrillGraph` JSON 스키마([graph-schema.md](skills/code-drill/references/graph-schema.md))를 통해 향후 **Golang, TypeScript, C++, Rust** 분석기를 손쉽게 추가할 수 있습니다.

---

## 요구 사항

- **Python 3.9+** (표준 라이브러리만 사용, 별도 패키지 설치 불필요)
- **.NET SDK 8.0+** (C# Roslyn 정적 분석기 빌드·실행용, .NET 9 / 10 / 11 런타임 자동 호환)

---

## 설치 방법

### Windows (PowerShell)

```powershell
# Antigravity, Claude Code, Codex CLI 전역 스킬 폴더에 한 번에 연결 (권장)
.\install.ps1

# 특정 에이전트에만 설치할 경우
.\install.ps1 -Target antigravity
.\install.ps1 -Target claude
.\install.ps1 -Target codex

# 특정 프로젝트 로컬(.agents/skills)에만 설치할 경우
.\install.ps1 -Target workspace -WorkspacePath "C:\path\to\your-project"
```

### macOS / Linux

```bash
chmod +x install.sh
./install.sh
```

---

## 사용 방법

### 1. 코딩 에이전트에게 자연어로 요청 (권장)

분석하려는 프로젝트에서 코딩 에이전트에게 다음과 같이 요청합니다:

- `"MainServer 클래스의 SendData 함수에서 시작해서 끝까지 흐름을 보여줘"`
- `"게임 서버에서 네트워크로 데이터를 받아서 패킷으로 만든 것을 처리하는 함수에서 시작해서 흐름을 모두 보여줘"`

결과 파일은 대상 프로젝트의 `.code-drill/` 폴더에 생성되며 기본 웹 브라우저로 즉시 열립니다.

### 2. 뷰어 조작 가이드

| 조작 | 동작 설명 |
| :--- | :--- |
| **코드 내 파란색/보라색/주황색 칩 클릭** | 하위 호출 함수(또는 복수 구현체) 코드 창 펼치기 / 접기 |
| **코드 내 청록색 점선 심볼 클릭** | 로컬 클래스·인터페이스 구현체·프로퍼티·필드 정의 창 열기 (멤버 라인 자동 스크롤) |
| **`Shift + 클릭` (또는 화살선 클릭)** | 연결된 대상 코드 창으로 화면 부드럽게 포커스 이동 |
| **카드 헤더 `클래스 보기 ▸` 클릭** | 현재 함수가 속한 클래스 전체 코드 창 열기 |
| **카드 헤더 드래그** | 코드 창 위치 자유 이동 (연결된 꺾인 화살선 실시간 갱신) |
| **카드 우측·하단·모서리 드래그** | 코드 창 가로·세로 크기 조절 (우측 하단 모서리 **더블클릭** 시 자동 크기 복원) |
| **빈 캔버스 드래그 / 스크롤** | 캔버스 패닝 및 스크롤 이동 |
| **`Ctrl + 마우스 휠`** | 마우스 커서 기준 캔버스 확대 / 축소 (`화면 맞춤` 버튼 지원) |
| **상단 검색창 입력** | 열린 코드 창뿐 아니라 아직 펼치지 않은 로컬 클래스·메서드까지 검색 후 즉시 열기 |
| **`배치: 아래+옆` / `선: 꺾인선`** | 레이아웃 방향(`아래+옆`, `세로`, `가로`) 및 선 모양(`꺾인선`, `곡선`, `직선`) 전환 |
| **`💾 HTML 저장`** | 현재 편집한 창 위치·크기·펼침 상태를 포함한 단일 `.html` 파일 다운로드 |

### 3. CLI 직접 실행 (`drill_cli.py`)

```bash
# 1) 심볼 검색
python skills/code-drill/scripts/drill_cli.py search --root "<대상_프로젝트_또는_csproj>" --query "SendData"

# 2) 호출 및 로컬 심볼 그래프 JSON 추출
python skills/code-drill/scripts/drill_cli.py extract \
  --root "<대상_프로젝트_또는_csproj>" \
  --entry "MainServer.SendData" \
  --title "MainServer.SendData 호출 흐름" \
  --output ".code-drill/tmp-graph.json"

# 3) 단일 인터랙티브 HTML 뷰어 생성 및 브라우저 실행
python skills/code-drill/scripts/drill_cli.py render \
  --input ".code-drill/tmp-graph.json" \
  --output ".code-drill/senddata-flow.html"
```

---

## 샘플 및 테스트

`samples/` 디렉토리에서 샘플 C# 프로젝트와 생성된 인터랙티브 HTML 결과물을 바로 열어볼 수 있습니다:

- `samples/SampleGameServer/`: 검증용 C# 게임 서버 샘플 프로젝트
- `samples/senddata-flow.html`: `MainServer.SendData` 송신·재시도·복수 전송 구현체 흐름 샘플
- `samples/packet-receive-flow.html`: 패킷 수신 → 파싱 → 복수 핸들러 구현체 → 델리게이트 응답 흐름 샘플
- `samples/GameServer_MoDedicated-SendData-flow.html`: 실전 `SuperSocketLite2` 기반 게임 서버의 `SendData` 전체 흐름 샘플

통합 자동화 검증 실행:

```bash
python tests/run_tests.py
```

---

## 디렉토리 구조

```text
code-drill/
├── .agents/skills.json                        # 워크스페이스 스킬 자동 인식 설정
├── install.ps1 / install.sh                   # 에이전트별 전역/로컬 스킬 설치 스크립트
├── skills/
│   └── code-drill/                            # 표준 SKILL.md 스킬 패키지
│       ├── SKILL.md                           # 코딩 에이전트 워크플로우 지침
│       ├── references/
│       │   ├── graph-schema.md                # 다국어 공용 그래프 JSON 스키마 명세
│       │   └── csharp-indirect-patterns.md    # C# 비동기 큐/리플렉션 간접 흐름 보강 가이드
│       ├── resources/
│       │   └── viewer-template.html           # 독립 실행형 인터랙티브 캔버스 뷰어 템플릿
│       └── scripts/
│           ├── drill_cli.py                   # 검색·추출·주석병합·HTML 렌더링 통합 CLI
│           └── analyzers/csharp/              # Roslyn 기반 C# 정밀 호출·구현체·로컬타입 분석기
├── samples/                                   # 샘플 C# 서버 및 결과 HTML 데모 모음
└── tests/
    └── run_tests.py                           # 통합 자동화 검증 스크립트
```
