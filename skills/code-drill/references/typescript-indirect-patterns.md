# TypeScript 간접 호출(Indirect Dispatch) 보강 가이드

TypeScript 정적 분석기(`analyzers/typescript/cli.mjs`, TypeScript Compiler API 기반)는 다음 항목을 **자동으로** 해결한다:
- 일반 함수(`function`), 화살표 함수(`const fn = () => {}`), 클래스 메서드, 화살표 프로퍼티 메서드(`prop = () => {}`), 생성자(`constructor`), `get`/`set` 접근자, JSX 컴포넌트(`<Comp />`) 호출
- `tsconfig.json` 프로젝트 레퍼런스(`references`), `paths` 경로 별칭(`@/*`), ESM `.js` → `.ts` 모듈 임포트 및 Re-export 별칭 해석
- `interface` 및 객체 `type` 멤버 호출 시:
  1. 명시적 `implements` 구상 클래스 구현체
  2. `implements` 선언 없이 시그니처가 호환되는 **구조적 타이핑(Duck Typing) 클래스** 구현체
  3. 인터페이스 타입이 부여된 **객체 리터럴(`const logger: ILogger = { ... }`)** 구현체
- 유니온 타입(`type Transport = TcpTransport | WsTransport`) 수신자 호출 시 각 구성 타입의 실제 구현체 모두 분기
- `abstract` 클래스 및 `extends` / `override` 상속 계층 다형성 호출 연결
- 생성자 파라미터 프로퍼티(`private readonly sendFn`), 프로퍼티·변수 할당, `.bind(this)`, 포워딩 화살표 래퍼, `Map.set`/`get`, 동일 객체 `EventEmitter`(`.on('ev', fn)` ↔ `.emit('ev')`) 콜백 연결
- `.forEach`, `.map`, `Promise.all` 등 인라인 콜백 블록 내부의 하위 함수 호출 투과 연결

하지만 아래와 같은 **프로세스/스레드 경계 또는 동적 프레임워크 스캔 패턴**이 코드에 존재하는 경우, 에이전트가 추출된 JSON을 검토한 뒤 보강하면 끊김 없는 흐름도를 완성할 수 있다.

---

## 자주 등장하는 보강 대상 패턴

### 1. 메시지 큐 / Worker Threads / BullMQ / Redis Pub-Sub 소비 루프
- **현상**: 요청 처리 함수가 `queue.add('processPacket', payload)` 또는 `worker.postMessage(msg)`만 호출하고, 실제 소비는 별도 워커 프로세서(`PacketWorker.processJob`)에서 수행되는 구조.
- **보강 방법**:
  1. `extract` 실행 시 생산자 진입점과 워커 소비 진입점을 `--entry`로 함께 전달하여 `definitions`에 모두 포함시킨다:
     ```bash
     python "<SKILL_DIR>/scripts/drill_cli.py" extract \
       --root "<REPO>" \
       --entry "MainServer.onReceiveRawData" \
       --entry "PacketWorker.processJob" \
       --output "<REPO>/.code-drill/tmp-graph.json"
     ```
  2. `annotations.json`의 `extraLinks`에 큐 적재 라인에서 워커 소비 함수로 이어지는 간접 링크를 추가한다:
     ```json
     {
       "extraLinks": [
         {
           "from": "PacketQueueService.enqueue",
           "to": ["PacketWorker.processJob"],
           "line": 42,
           "calleeText": "add",
           "declaredSymbol": "BullMQ → PacketWorker",
           "dispatchKind": "indirect",
           "edgeNote": "비동기 작업 큐 소비"
         }
       ]
     }
     ```

### 2. 데코레이터 메타데이터(`reflect-metadata`) / 동적 라우터·커맨드 버스 디스패치
- **현상**: NestJS `@EventsHandler(UserCreatedEvent)`, `@MessagePattern('login')` 또는 커스텀 `@PacketHandler(PacketId.Login)` 데코레이터로 등록된 핸들러들을 런타임 `commandBus.execute(cmd)` / `eventBus.publish(ev)`로 호출하는 구조.
- **보강 방법**:
  - `drill_cli.py search --root "<REPO>" --query "Handler"`로 대상 핸들러 클래스/메서드를 확인한 뒤 `--entry`에 함께 추가하여 `definitions`를 확보하고, `commandBus.execute` / `eventBus.publish` 호출 라인에서 해당 핸들러 메서드로 `extraLinks`(`dispatchKind: "indirect"`)를 연결한다.
