# Go(Golang) 간접 호출(Indirect Dispatch) 보강 가이드

Go 정적 분석기(`analyzers/golang`, 표준 `go/ast` + `go/types` 기반)는 다음 항목을 **자동으로** 해결한다:
- 패키지 함수, 포인터/값 리시버 메서드, 제네릭 함수/구조체(`GameAppServer[T]`), 익명 클로저 호출
- `go.work` / `go.mod` 멀티 패키지 위상 정렬 타입 체킹
- **암시적 인터페이스(`interface`) 구현체 연결**: `implements` 선언 없이도 `types.Implements(T, iface)` 및 `types.Implements(*T, iface)`를 만족하는 워크스페이스 내 모든 구상 구조체(`struct`) 메서드를 찾아 분기 연결
- **구조체 임베딩(Struct Embedding) 프로모션 메서드 연결**: `*AppSessionBase`, `*GameAppServer[T]` 등 익명 임베딩 필드를 통해 승격된 메서드 및 구조체 정의 연결
- **일급 함수 / 메서드 값(`s.SendData`) / 구조체 리터럴 필드(`&Handler{sendFunc: fn}`) / 맵 comma-ok 조회(`h, ok := m[id]`) 콜백 추적**
- **`go fn()` 고루틴 호출 및 동일 채널(`chan T`) 송수신 자동 연결**: 구조체 필드 또는 패키지 변수 채널에 `p.packetCh <- pkt`로 송신하면, 해당 채널을 `<-p.packetCh` 또는 `for pkt := range p.packetCh`로 소비하는 워커 함수를 자동 탐색하여 `dispatchKind: "indirect"`(`채널 비동기 소비`)로 연결!
- 인라인 `go func() { ... }()`, `defer func() { ... }()`, `errgroup.Go(func() error { ... })` 블록 내부의 하위 호출 투과 연결

하지만 아래와 같은 **외부 브로커 또는 동적 리플렉션(`reflect`) 패턴**이 코드에 존재하는 경우, 에이전트가 추출된 JSON을 검토한 뒤 보강하면 끊김 없는 흐름도를 완성할 수 있다.

---

## 자주 등장하는 보강 대상 패턴

### 1. 로컬 파라미터로만 전달되는 익명 채널(`make(chan T)`) 또는 외부 메시지 브로커(Kafka / NATS / Redis)
- **현상**: 구조체 필드/패키지 변수가 아닌 함수 로컬 `ch := make(chan Msg)`가 여러 계층을 거쳐 별도 소비자로 전달되거나, NATS/Kafka 토픽(`nc.Publish("room.chat", data)`)으로 발행되는 구조.
- **보강 방법**:
  1. `extract` 실행 시 발행 진입점과 구독 핸들러 진입점을 `--entry`로 함께 전달하여 `definitions`에 포함시킨다:
     ```bash
     python "<SKILL_DIR>/scripts/drill_cli.py" extract \
       --root "<REPO>" \
       --entry "MainServer.OnReceiveRawData" \
       --entry "ChatSubscriber.HandleMessage" \
       --output "<REPO>/.code-drill/tmp-graph.json"
     ```
  2. `annotations.json`의 `extraLinks`에 발행 라인에서 구독 핸들러 함수로 이어지는 간접 링크를 추가한다:
     ```json
     {
       "extraLinks": [
         {
           "from": "EventPublisher.PublishChat",
           "to": ["ChatSubscriber.HandleMessage"],
           "line": 52,
           "calleeText": "Publish",
           "declaredSymbol": "NATS room.chat → ChatSubscriber",
           "dispatchKind": "indirect",
           "edgeNote": "메시지 브로커 구독"
         }
       ]
     }
     ```

### 2. `reflect.ValueOf` 기반 동적 RPC / 핸들러 디스패치
- **현상**: 메서드 이름 규칙(`Handle*`)을 `reflect.TypeOf(svc).Method(i)`로 스캔하여 등록한 뒤 `method.Func.Call(...)`로 호출하는 경우.
- **보강 방법**:
  - `drill_cli.py search --root "<REPO>" --query "Handle"`로 대상 메서드들을 확인한 뒤 `--entry`에 함께 추가하여 `definitions`를 확보하고, 리플렉션 디스패치 라인에서 `extraLinks`로 연결한다.
