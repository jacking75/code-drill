# C# 간접 호출(Indirect Dispatch) 보강 가이드

C# Roslyn 정적 분석기(`CodeDrill.CSharpAnalyzer`)는 다음 항목을 **자동으로** 해결한다:
- 일반 정적/인스턴스 메서드, 확장 메서드, 생성자, 본문이 있는 프로퍼티 Getter/Setter, 로컬 함수 호출
- `interface` 멤버 호출 시 레포지토리 내 모든 구상 클래스(`class`/`struct`) 구현체 연결
- `abstract` / `virtual` / `override` 다형성 호출 시 수신자 타입 계층에 부합하는 실제 구현체 연결
- 필드/프로퍼티/생성자 인자/딕셔너리에 바인딩된 `Func<>` / `Action<>` 델리게이트 호출 연결

하지만 아래와 같은 **런타임·비동기 분리 패턴**이 코드에 존재하는 경우, 에이전트가 추출된 JSON을 검토한 뒤 보강하면 끊김 없는 완벽한 흐름도를 만들 수 있다.

---

## 자주 등장하는 보강 대상 패턴

### 1. 백그라운드 스레드 / `Channel<T>` / `BlockingCollection<T>` 소비 루프
- **현상**: 수신 함수가 `PacketQueue.Enqueue(packet)` 또는 `_channel.Writer.TryWrite(msg)`만 호출하고 반환하며, 실제 패킷 처리는 별도 워커 스레드 함수(`ProcessLoop`, `ThreadWorker`)에서 `_channel.Reader.ReadAsync()`로 꺼내 처리하는 구조.
- **보강 방법**:
  1. 워커 소비 함수(예: `PacketProcessor.ProcessLoop`)도 함께 추출되도록 `extract` 실행 시 `--entry`에 두 함수를 함께 넣어 먼저 `definitions`에 모두 포함시킨다:
     ```bash
     python "<SKILL_DIR>/scripts/drill_cli.py" extract \
       --root "<REPO>" \
       --entry "MainServer.OnReceiveRawData" \
       --entry "PacketProcessor.ProcessLoop" \
       --output tmp-combined.json
     ```
     그다음 `metadata.rootNodeIds`는 최상위 시작 노드(`node_1`)만 유지하고 아래 `extraLinks`로 연결하거나, `annotate`의 `extraLinks`를 사용한다.
  2. `annotations.json`의 `extraLinks`에 큐 적재 라인에서 워커 소비 함수로 이어지는 간접 링크를 추가한다:
     ```json
     {
       "extraLinks": [
         {
           "from": "PacketProcessor.Distribute",
           "to": ["PacketProcessor.ProcessLoop"],
           "line": 84,
           "calleeText": "Enqueue",
           "declaredSymbol": "PacketQueue → WorkerThread",
           "dispatchKind": "indirect",
           "edgeNote": "비동기 패킷 큐 소비"
         }
       ]
     }
     ```

### 2. 리플렉션 / 어트리뷰트 스캔 기반 패킷 핸들러 등록
- **현상**: `[PacketHandler(PacketId.Login)]` 어트리뷰트가 붙은 메서드들을 `Assembly.GetTypes()` 리플렉션으로 스캔해 딕셔너리에 등록하는 경우.
- **보강 방법**:
  - `drill_cli.py search`로 핸들러 클래스/메서드들을 확인한 뒤 `--entry`에 포함해 `definitions`를 확보하고, 디스패치 호출 라인에서 해당 핸들러 구현체들로 `extraLinks`(`dispatchKind: "indirect"`)를 연결한다.
