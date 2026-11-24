# Rust 간접 호출(Indirect Dispatch) 보강 가이드

Rust 정적 분석기(`analyzers/rust`, `syn` AST + 트레이트/채널/클로저 리졸버 기반)는 다음 항목을 **자동으로** 해결한다:
- 모듈 함수(`fn`), `impl Type` 고유 메서드 및 연관 함수(`Type::new`), `enum` 메서드 호출
- **트레이트(`trait`) 복수 구현체 자동 분기**: `&dyn Trait`, `Box<dyn Trait>`, `Arc<Mutex<dyn Trait>>`, `impl Trait`, 제네릭 바운드(`T: Trait`, `where T: Trait`) 호출 시 워크스페이스 내 모든 `impl Trait for ConcreteStruct` 구현체를 찾아 연결
- **`Deref<Target = Base>` 위임 및 스마트 포인터·락 체이닝 투과**: `.lock().unwrap()`, `.read().await`, `?`, `.as_ref()`, `Option`/`Result` 패턴 매칭(`if let Some(x) = ...`, `let Some(x) = ... else`)을 투과해 실제 내부 타입 추론
- **클로저·함수 포인터 바인딩**: `Box<dyn Fn(...)>`, `OnceLock::set`, 구조체 필드 및 생성자 인자 콜백 추적
- **`mpsc` 채널(`Sender<Msg>::send` → `Receiver<Msg>::recv`) 자동 연결**: 로컬 메시지 구조체/열거형을 주고받는 채널 송신 지점에서 해당 메시지를 소비하는 워커 루프 함수를 `dispatchKind: "indirect"`(`mpsc 채널 소비`)로 자동 연결
- 매크로(`println!`, `tracing::error!`, `tokio::select!`) 및 인라인 `tokio::spawn` / `std::thread::spawn` 블록 내부 호출 추출

하지만 아래와 같은 **액터 프레임워크 또는 절차적 매크로(Proc-Macro) 코드 생성 구간**이 있는 경우, 에이전트가 추출된 JSON을 검토한 뒤 보강하면 끊김 없는 흐름도를 완성할 수 있다.

---

## 자주 등장하는 보강 대상 패턴

### 1. Actix / Kameo 액터 메시지 박스 (`Addr::do_send(Msg)`) 또는 Tower `Service::call`
- **현상**: `actor_addr.do_send(LoginCommand { ... })`를 호출하면 프레임워크 트레이트(`impl Handler<LoginCommand> for SessionActor`)의 `handle` 메서드가 비동기로 실행되는 구조.
- **보강 방법**:
  1. `extract` 실행 시 발신 진입점과 액터 핸들러 메서드(`SessionActor::handle`)를 `--entry`로 함께 전달하여 `definitions`에 포함시킨다.
  2. `annotations.json`의 `extraLinks`에 `do_send` 라인에서 해당 `Handler::handle` 구현체로 이어지는 간접 링크를 추가한다:
     ```json
     {
       "extraLinks": [
         {
           "from": "Gateway.on_login_packet",
           "to": ["SessionActor.handle"],
           "line": 64,
           "calleeText": "do_send",
           "declaredSymbol": "Addr<SessionActor> → Handler<LoginCommand>",
           "dispatchKind": "indirect",
           "edgeNote": "액터 메시지 전달"
         }
       ]
     }
     ```

### 2. 선언형/절차적 매크로가 생성한 라우터 및 RPC 디스패치 (`tonic`, `axum`, 커스텀 `macro_rules!`)
- **현상**: 프로토콜 버퍼(`tonic::include_proto!`)나 매크로 테이블이 런타임 디스패치 코드를 생성하는 경우.
- **보강 방법**:
  - `drill_cli.py search --root "<REPO>" --query "handle"`로 실제 서비스 구현체 메서드를 확인한 뒤 `--entry`와 `extraLinks`로 연결한다.
