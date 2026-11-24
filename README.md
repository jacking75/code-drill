# code-drill

> **"인터페이스 껍데기가 아닌 실제 구현체 코드들을 끝까지 따라가 한눈에 보여줍니다."**
>
> 코딩 에이전트(Antigravity, Claude Code, Codex CLI)에게 자연어로 코드 흐름을 물어보면, 시작 함수부터 하위 호출·복수 구현체·콜백·비동기 워커까지 **실제 코드 창들과 직각 화살선 다이어그램**을 단일 인터랙티브 `.html` 파일로 생성해 브라우저에 즉시 띄워주는 에이전트 스킬입니다.

<p align="left">
  <img src="https://img.shields.io/badge/C%23-Roslyn_Analyzer-512BD4?style=flat-square&logo=dotnet&logoColor=white" alt="C# Roslyn" />
  <img src="https://img.shields.io/badge/TypeScript-Compiler_API-3178C6?style=flat-square&logo=typescript&logoColor=white" alt="TypeScript Compiler API" />
  <img src="https://img.shields.io/badge/Go-go%2Fast_%2B_go%2Ftypes-00ADD8?style=flat-square&logo=go&logoColor=white" alt="Go Native Analyzer" />
  <img src="https://img.shields.io/badge/Rust-syn_AST_Analyzer-CE422B?style=flat-square&logo=rust&logoColor=white" alt="Rust Native Analyzer" />
  <img src="https://img.shields.io/badge/Viewer-Zero--Dependency_Single_HTML-059669?style=flat-square" alt="Single HTML Viewer" />
</p>

<p align="center">
  <img src="docs/assets/infographic-overview.svg" width="100%" alt="code-drill 한눈에 보는 동작 원리 인포그래픽" />
</p>

---

## 왜 `code-drill`인가요?

복잡한 서버나 비즈니스 로직을 분석할 때 흔히 겪는 불편함을 해결하기 위해 설계되었습니다.

| 구분 | 기존 IDE 탐색 (`F12` 정의 이동) | 일반 콜그래프 도구 | **`code-drill`** |
| :--- | :--- | :--- | :--- |
| **인터페이스 호출 시** | 빈 `interface` 선언부에서 흐름이 끊김 | 추상 메서드 이름만 표시됨 | **실제 동작하는 모든 구상 구현체 코드**를 찾아 나란히 분기 |
| **코드 가시성** | 탭이 수십 개 열려 앞뒤 맥락을 잃음 | 함수 이름만 적힌 박스만 보임 | **실제 코드 스니펫 창**과 호출 라인에서 뻗어나가는 직각 화살선 |
| **간접·비동기 흐름** | 수동으로 참조 검색 반복 | 정적 호출 외 구간 단절 | **델리게이트 · 콜백 · `EventEmitter` · Go `chan` 워커** 자동 연결 |
| **로컬 타입·설정 확인** | 별도 파일로 이동해야 확인 가능 | 지원하지 않음 | 코드 내 클래스·구조체·필드 클릭 시 **선언 줄 하이라이트 창** 즉시 전개 |
| **결과물 공유** | 화면을 직접 캡처해 화살표를 그려야 함 | 전용 뷰어/서버 필요 | 창 배치·펼침 상태 그대로 **단일 `.html` 파일 저장 및 오프라인 공유** |

---

## 실전 활용예 인포그래픽

<p align="center">
  <img src="docs/assets/infographic-usecases.svg" width="100%" alt="code-drill 실전 활용예 및 화면 구성 인포그래픽" />
</p>

### 바로 써볼 수 있는 자연어 요청 예시

분석하려는 프로젝트 워크스페이스에서 코딩 에이전트에게 평소 말하듯 요청하면 됩니다.

- **특정 함수·메서드에서 시작할 때**
  - `"MainServer 클래스의 SendData 함수에서 시작해서 끝까지 흐름을 보여줘"`
  - `"OrderService.createOrder 함수부터 결제 승인 및 알림 발송까지 코드 흐름을 보여줘"`
- **정확한 함수 이름을 모르고 역할로 물어볼 때**
  - `"게임 서버에서 네트워크로 데이터를 받아 패킷으로 파싱하고 처리하는 함수부터 흐름을 모두 보여줘"`
  - `"웹소켓 연결이 끊겼을 때 세션 정리와 방 퇴장 처리가 어떻게 일어나는지 끝까지 추적해줘"`

---

## 언어별 정밀 분석 지원 범위

`drill_cli.py`는 프로젝트의 매니페스트(`.sln`/`.csproj`, `tsconfig.json`, `go.mod`/`go.work`, `Cargo.toml`)와 소스 확장자를 인식해 **자동으로 알맞은 컴파일러 분석기를 실행**합니다.

| 분석 항목 | C# (`Roslyn`) | TypeScript (`TS Compiler API`) | Go (`go/ast` + `go/types`) | Rust (`syn` AST) |
| :--- | :--- | :--- | :--- | :--- |
| **기본 실행 단위** | 메서드, 생성자, Getter/Setter, 로컬 함수, 람다 | 모듈/화살표 함수, 클래스 메서드, Getter/Setter, JSX | 패키지 함수, 값/포인터 리시버 메서드, 제네릭, 클로저 | 모듈 `fn`, `impl` 고유 메서드, 연관 함수(`::new`), 클로저 |
| **다형성 & 실제 구현체** | `interface` 복수 구현체, `abstract`/`virtual`/`override` | `implements`, **구조적 타이핑**, **객체 리터럴 구현체**, 유니온(`A \| B`) | **암시적 인터페이스 만족 구조체(값/포인터)**, **임베딩 승격 메서드** | **`trait` 복수 구현체(`&dyn`, `Box<dyn>`, `Arc<Mutex<dyn>>`, `impl Trait`)**, `Deref` 위임 |
| **콜백 & 비동기 연결** | `Func<>`/`Action<>` 필드·파라미터·딕셔너리 바인딩 | 파라미터 프로퍼티, `.bind`, `Map`, `EventEmitter`, `.forEach` 투과 | 메서드 값(`s.SendData`), 구조체 리터럴 함수 필드, **`chan` 워커 자동 연결** | `Box<dyn Fn>`, `OnceLock`, **`mpsc` 채널(`send` → `recv` 워커) 자동 연결**, `spawn` 투과 |
| **로컬 심볼 드릴다운** | 클래스, 구조체, 열거형, 레코드, 프로퍼티, 필드, `var` | 클래스, 인터페이스, `type` 별칭, `enum`, 프로퍼티, `const`/`let` | `struct`, `interface`, 명명 타입, 필드, `const (...)` `iota`, `:=` | `struct`, `enum` 배리언트, `trait`, `type` 별칭, 구조체 필드, `let` 추론 타입 |
| **프로젝트 해석** | `.sln`, `.csproj` 전이적 `<ProjectReference>` | `tsconfig.json` `references`, `paths` 별칭(`@/*`), ESM `.js`→`.ts` | `go.work`, 멀티 모듈 `go.mod`, 위상 정렬 + 외부 스텁 | `Cargo.toml` 워크스페이스/크레이트 모듈 트리, `use` 별칭, 스마트 포인터/락 언랩 |

> 전용 분석기가 아직 내장되지 않은 언어(C++, Python, Java 등)도 에이전트가 코드를 추적해 공용 [DrillGraph JSON 스키마](skills/code-drill/references/graph-schema.md)로 작성하면 동일한 인터랙티브 뷰어로 렌더링됩니다.

---

## 빠른 시작 (Quick Start)

### 1. 사전 요구 사항

- **Python 3.9+** (표준 라이브러리만 사용, 추가 `pip` 설치 불필요)
- 분석하려는 대상 프로젝트 언어에 맞는 런타임만 설치되어 있으면 됩니다:
  - **C# 분석 시**: .NET SDK 8.0+ (.NET 9 / 10 / 11 자동 호환)
  - **TypeScript 분석 시**: Node.js 18+ 및 `npm`
  - **Go 분석 시**: Go 1.22+ (외부 모듈 다운로드 없이 표준 라이브러리만으로 네이티브 빌드)
  - **Rust 분석 시**: Rust 1.75+ 및 `cargo` (`rustup` 기본 툴체인만 있으면 자동 빌드, `rust-analyzer` 별도 설치 불필요)

### 2. 스킬 설치

#### Windows (PowerShell)

```powershell
# Antigravity, Claude Code, Codex CLI 전역 스킬 폴더에 한 번에 연결 (권장)
.\install.ps1

# 특정 에이전트 또는 특정 워크스페이스에만 설치할 경우
.\install.ps1 -Target antigravity
.\install.ps1 -Target claude
.\install.ps1 -Target codex
.\install.ps1 -Target workspace -WorkspacePath "C:\path\to\your-project"
```

#### macOS / Linux

```bash
chmod +x install.sh
./install.sh
```

### 3. 실행 및 결과 확인

대상 프로젝트에서 코딩 에이전트에게 흐름 분석을 요청하면 `<대상_프로젝트>/.code-drill/<흐름명>.html` 파일이 생성되며 **기본 웹 브라우저에 자동으로 열립니다.**

---

## 인터랙티브 뷰어 조작 가이드

| 조작 | 동작 설명 |
| :--- | :--- |
| **파란색 / 보라색 / 주황색 코드 칩 클릭** | 하위 호출 함수, 인터페이스 복수 구현체(`×N`), 콜백·채널 워커 창 펼치기 / 접기 |
| **청록색 점선 심볼 클릭** | 로컬 클래스·구조체·열거형·프로퍼티·필드 정의 창 열기 (**선언 라인 자동 스크롤 & 강조**) |
| **`Shift + 클릭` (또는 화살선 클릭)** | 연결된 대상 코드 창으로 화면 부드럽게 포커스 이동 |
| **카드 헤더 `클래스 보기 ▸` / `구조체 보기 ▸`** | 현재 함수·메서드가 속한 전체 클래스/구조체 코드 창을 옆에 열기 |
| **카드 헤더 드래그 / 모서리 드래그** | 코드 창 위치 자유 이동 및 가로·세로 크기 조절 (우측 하단 모서리 **더블클릭** 시 자동 크기 복원) |
| **빈 캔버스 드래그 / `Ctrl + 휠`** | 캔버스 패닝 이동 및 마우스 커서 기준 확대·축소 (`화면 맞춤` 버튼 지원) |
| **상단 검색창 입력** | 열린 코드 창뿐 아니라 아직 펼치지 않은 로컬 클래스·구조체·메서드까지 검색 후 즉시 열기 |
| **`배치: 아래+옆` / `선: 꺾인선` / `🌙`** | 레이아웃 방향(`아래+옆`, `세로`, `가로`), 선 형태(`꺾인선`, `곡선`, `직선`), 라이트/다크 테마 전환 |
| **`💾 HTML 저장`** | 현재 편집한 창 위치·크기·펼침·테마 상태를 보존한 **독립 실행형 단일 `.html` 파일** 다운로드 |

---

## 샘플 데모 및 CLI 직접 실행

`samples/` 폴더에 준비된 C#, TypeScript, Go, Rust 샘플 서버와 생성된 `.html` 결과물을 브라우저에서 바로 열어 체험할 수 있습니다.

- **샘플 프로젝트**: [samples/SampleGameServer](samples/SampleGameServer) (C#) · [samples/SampleTsServer](samples/SampleTsServer) (TypeScript) · [samples/SampleGoServer](samples/SampleGoServer) (Go) · [samples/SampleRustServer](samples/SampleRustServer) (Rust)
- **샘플 결과 HTML**:
  - [samples/senddata-flow.html](samples/senddata-flow.html) — C# `MainServer.SendData` 송신·재시도·복수 전송 구현체 흐름
  - [samples/packet-receive-flow.html](samples/packet-receive-flow.html) — C# 패킷 수신 → 파싱 → 복수 핸들러 → 델리게이트 응답 흐름
  - [samples/ts-senddata-flow.html](samples/ts-senddata-flow.html) — TypeScript `MainServer.sendData` 구조적 타이핑·객체 리터럴 구현체 흐름
  - [samples/go-senddata-flow.html](samples/go-senddata-flow.html) — Go `MainServer.SendData` 암시적 인터페이스·구조체 임베딩 흐름
  - [samples/rust-senddata-flow.html](samples/rust-senddata-flow.html) — Rust `MainServer::send_data` 트레이트 다중 구현체·`Deref` 위임 흐름
  - [samples/GameServer_MoDedicated-SendData-flow.html](samples/GameServer_MoDedicated-SendData-flow.html) — 실전 `SuperSocketLite2` 기반 게임 서버 `SendData` 흐름

<details>
<summary><b>CLI 직접 실행 명령어 (<code>drill_cli.py</code>) 및 자동화 테스트 보기</b></summary>

```bash
# 1) 심볼 검색 (--lang auto 기본값: C# / TypeScript / Go / Rust 자동 감지)
python skills/code-drill/scripts/drill_cli.py search --root "<대상_프로젝트_경로>" --query "SendData"

# 2) 호출 및 로컬 심볼 그래프 JSON 추출
python skills/code-drill/scripts/drill_cli.py extract \
  --root "<대상_프로젝트_경로>" \
  --entry "MainServer.SendData" \
  --title "MainServer.SendData 호출 흐름" \
  --output ".code-drill/tmp-graph.json"

# 3) 단일 인터랙티브 HTML 뷰어 생성 및 브라우저 실행
python skills/code-drill/scripts/drill_cli.py render \
  --input ".code-drill/tmp-graph.json" \
  --output ".code-drill/senddata-flow.html"

# C# + TypeScript + Go + Rust 전체 13개 시나리오 통합 검증 실행
python tests/run_tests.py
```

</details>

---

## 디렉토리 구조

```text
code-drill/
├── .agents/skills.json                            # 워크스페이스 스킬 자동 인식 설정
├── install.ps1 / install.sh                       # 에이전트별 전역/로컬 스킬 설치 스크립트
├── docs/assets/                                   # README 동작 원리 및 실전 활용예 인포그래픽 (SVG)
├── skills/
│   └── code-drill/                                # 표준 SKILL.md 스킬 패키지
│       ├── SKILL.md                               # 코딩 에이전트 워크플로우 지침
│       ├── references/                            # 그래프 스키마 및 언어별 간접 흐름 보강 가이드
│       ├── resources/viewer-template.html         # 독립 실행형 인터랙티브 캔버스 뷰어 템플릿
│       └── scripts/
│           ├── drill_cli.py                       # 검색·추출·주석병합·HTML 렌더링 통합 CLI
│           └── analyzers/
│               ├── csharp/                        # Roslyn 기반 C# 정밀 분석기
│               ├── typescript/                    # TS Compiler API 기반 TypeScript 정밀 분석기
│               ├── golang/                        # go/ast + go/types 기반 Go 네이티브 정밀 분석기
│               └── rust/                          # syn AST 기반 Rust 네이티브 정밀 분석기
├── samples/                                       # 샘플 C# / TS / Go / Rust 서버 및 데모 HTML 모음
└── tests/run_tests.py                             # C# + TS + Go + Rust 통합 자동화 검증 스위트
```
