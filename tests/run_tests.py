#!/usr/bin/env python3
"""End-to-end verification suite for code-drill."""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path


REPO_ROOT = Path(__file__).resolve().parent.parent
DRILL_CLI = REPO_ROOT / "skills" / "code-drill" / "scripts" / "drill_cli.py"
SAMPLE_SERVER = REPO_ROOT / "samples" / "SampleGameServer"
SAMPLE_TS_SERVER = REPO_ROOT / "samples" / "SampleTsServer"
SAMPLE_GO_SERVER = REPO_ROOT / "samples" / "SampleGoServer"
SAMPLE_RUST_SERVER = REPO_ROOT / "samples" / "SampleRustServer"
OUT_DIR = REPO_ROOT / "tests" / "output"


def run_cli(*args: str) -> subprocess.CompletedProcess[str]:
    cmd = [sys.executable, str(DRILL_CLI), *args]
    proc = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace")
    if proc.returncode != 0:
        raise AssertionError(
            f"CLI command failed: {' '.join(cmd)}\nSTDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        )
    return proc


def assert_true(cond: bool, msg: str) -> None:
    if not cond:
        raise AssertionError(msg)


def test_search() -> None:
    print("[1/13] Testing C# symbol search...")
    out_json = OUT_DIR / "search-packet.json"
    run_cli("search", "--root", str(SAMPLE_SERVER), "--query", "Packet", "--output", str(out_json))
    data = json.loads(out_json.read_text(encoding="utf-8"))
    names = {m["name"] for m in data["matches"]}
    assert_true("TryParseFrame" in names, f"Expected TryParseFrame in search results, got: {names}")
    assert_true("PacketProcessor" in names, f"Expected PacketProcessor in search results, got: {names}")
    print("  -> OK")


def test_send_data_flow() -> None:
    print("[2/13] Testing C# Scenario 1: MainServer.SendData end-to-end flow...")
    graph_json = OUT_DIR / "senddata-graph.json"
    ann_json = OUT_DIR / "senddata-annotations.json"
    html_out = OUT_DIR / "senddata-flow.html"

    run_cli(
        "extract",
        "--root", str(SAMPLE_SERVER),
        "--entry", "MainServer.SendData",
        "--title", "MainServer.SendData 전송 흐름",
        "--query", "MainServer 클래스의 SendData 함수에서 시작해서 끝까지 흐름을 보여줘",
        "--output", str(graph_json),
    )

    graph = json.loads(graph_json.read_text(encoding="utf-8"))
    defs = graph["definitions"]
    short_pairs = {f"{d['shortType']}.{d['name']}" for d in defs.values()}

    # Core SendData chain from ref-001.png
    expected = {
        "MainServer.SendData",
        "GameAppServer.GetSessionByID",
        "AppSessionBase.Send",
        "AppSessionBase.InternalSend",
        "AppSessionBase.InternalTrySend",
        "SendRetryPolicy.SendRetryPolicy()",
        "SendRetryPolicy.SpinBeforeRetry",
        "SendRetryPolicy.ThrowIfTimedOut",
        "AppSessionBase.SendEndWhenSendingTimeOut",
        "AppSessionBase.Close",
        # Multiple concrete implementations of ISessionTransport!
        "TcpSessionTransport.TrySendRaw",
        "TcpSessionTransport.FlushSocketBuffer",
        "WebSocketSessionTransport.TrySendRaw",
        "WebSocketSessionTransport.SendWebSocketFrame",
        # Multiple concrete implementations of IServerLogger!
        "ConsoleServerLogger.Error",
        "ConsoleServerLogger.WriteFormatted",
        "FileServerLogger.Error",
        "FileServerLogger.AppendLine",
    }
    missing = expected - short_pairs
    assert_true(not missing, f"Missing expected symbols in SendData flow: {missing}\nActual: {sorted(short_pairs)}")

    # Verify duplicate call collapsing (InternalTrySend is called twice inside InternalSend)
    dup_nodes = [n for n in graph["nodes"] if n["isDuplicate"]]
    assert_true(len(dup_nodes) >= 1, "Expected duplicate call nodes (e.g., second InternalTrySend) to be marked isDuplicate=true")
    assert_true(all(n["initiallyCollapsed"] for n in dup_nodes), "Duplicate nodes must have initiallyCollapsed=true")

    # Apply Korean summaries and render HTML
    annotations = {
        "summary": "세션 ID로 대상 세션을 찾은 뒤 바이트 데이터를 전송하며, 전송 재시도 타임아웃 예외 시 에러 로깅 후 세션을 종료합니다.",
        "summaries": {
            "MainServer.SendData": "세션 조회 후 Send를 호출하고 예외 발생 시 로거 기록 및 세션 종료 처리를 수행합니다.",
            "GameAppServer.GetSessionByID": "세션 딕셔너리에서 세션 ID로 활성 ClientSession을 조회합니다.",
            "AppSessionBase.Send": "바이트 배열 구간을 ArraySegment로 감싸 InternalSend에 전달합니다.",
            "AppSessionBase.InternalSend": "즉시 전송을 시도하고 실패 시 SendRetryPolicy에 따라 스핀 대기하며 재시도합니다.",
            "AppSessionBase.InternalTrySend": "세션 전송 계층(ISessionTransport) 구현체를 통해 실제 원시 버퍼 송신을 시도합니다.",
            "TcpSessionTransport.TrySendRaw": "TCP 소켓 버퍼로 데이터를 플러시하는 구현체입니다.",
            "WebSocketSessionTransport.TrySendRaw": "WebSocket 프레임으로 데이터를 송신하는 구현체입니다.",
        },
    }
    ann_json.write_text(json.dumps(annotations, ensure_ascii=False, indent=2), encoding="utf-8")

    run_cli(
        "render",
        "--input", str(graph_json),
        "--annotations", str(ann_json),
        "--output", str(html_out),
        "--no-open",
    )

    html_text = html_out.read_text(encoding="utf-8")
    assert_true("MainServer.SendData 전송 흐름" in html_text, "HTML should contain flow title")
    assert_true("TcpSessionTransport" in html_text and "WebSocketSessionTransport" in html_text, "HTML should contain both concrete implementations")
    print(f"  -> OK ({len(defs)} definitions, {len(graph['nodes'])} tree nodes, HTML={html_out.stat().st_size} bytes)")


def test_packet_receive_flow() -> None:
    print("[3/13] Testing C# Scenario 2: Packet receive -> parse -> handler implementations -> delegate SendData...")
    graph_json = OUT_DIR / "packet-receive-graph.json"
    html_out = OUT_DIR / "packet-receive-flow.html"

    run_cli(
        "extract",
        "--root", str(SAMPLE_SERVER),
        "--entry", "MainServer.OnReceiveRawData",
        "--title", "네트워크 패킷 수신 및 핸들러 처리 흐름",
        "--query", "게임 서버에서 네트워크로 데이터를 받아서 패킷으로 만든 것을 처리하는 함수에서 시작해서 흐름을 모두 보여줘",
        "--output", str(graph_json),
    )

    graph = json.loads(graph_json.read_text(encoding="utf-8"))
    defs = graph["definitions"]
    short_pairs = {f"{d['shortType']}.{d['name']}" for d in defs.values()}

    expected = {
        "MainServer.OnReceiveRawData",
        "PacketFrameParser.TryParseFrame",
        "PacketFrameParser.ExtractPayload",
        "PacketProcessor.Distribute",
        "PacketProcessor.ProcessNextPacket",
        "PacketProcessor.DispatchPacket",
        # Multiple IPacketHandler concrete implementations!
        "LoginPacketHandler.Process",
        "LoginPacketHandler.BuildLoginResponse",
        "RoomChatPacketHandler.Process",
        "Room.Broadcast",
        # Delegate resolution (NetSendFunc & _sendFunc -> MainServer.SendData)!
        "MainServer.SendData",
    }
    missing = expected - short_pairs
    assert_true(not missing, f"Missing expected symbols in Packet flow: {missing}\nActual: {sorted(short_pairs)}")

    run_cli(
        "render",
        "--input", str(graph_json),
        "--output", str(html_out),
        "--no-open",
    )
    assert_true(html_out.exists() and html_out.stat().st_size > 15000, "Rendered packet flow HTML is missing or too small")
    print(f"  -> OK ({len(defs)} definitions, {len(graph['nodes'])} tree nodes, delegate & multi-handler verified!)")


def test_embedded_script_safety() -> None:
    print("[4/13] Testing HTML script-tag escaping safety...")
    graph_json = OUT_DIR / "senddata-graph.json"
    graph = json.loads(graph_json.read_text(encoding="utf-8"))
    first_def = next(iter(graph["definitions"].values()))
    first_def["summary"] = "위험 문자열 테스트: </script><script>alert(1)</script>"
    unsafe_json = OUT_DIR / "escape-test.json"
    unsafe_html = OUT_DIR / "escape-test.html"
    unsafe_json.write_text(json.dumps(graph, ensure_ascii=False), encoding="utf-8")

    run_cli("render", "--input", str(unsafe_json), "--output", str(unsafe_html), "--no-open")
    rendered = unsafe_html.read_text(encoding="utf-8")
    # Extract the JSON script block and parse it back to verify valid JSON without premature </script>
    marker = '<script id="code-drill-data" type="application/json">'
    start = rendered.index(marker) + len(marker)
    end = rendered.index("</script>", start)
    embedded_payload = rendered[start:end]
    parsed_back = json.loads(embedded_payload)
    restored_summary = next(iter(parsed_back["definitions"].values()))["summary"]
    assert_true("</script>" in restored_summary, "Escaped JSON must round-trip '</script>' intact")
    print("  -> OK")


def test_ts_search() -> None:
    print("[5/13] Testing TypeScript symbol search (auto language detection)...")
    out_json = OUT_DIR / "ts-search-packet.json"
    run_cli("search", "--root", str(SAMPLE_TS_SERVER), "--query", "Packet", "--output", str(out_json))
    data = json.loads(out_json.read_text(encoding="utf-8"))
    names = {m["name"] for m in data["matches"]}
    assert_true("PacketProcessor" in names, f"Expected PacketProcessor in TS search results, got: {names}")
    assert_true("ServerPacket" in names, f"Expected ServerPacket TypeAlias in TS search results, got: {names}")

    out_fn_json = OUT_DIR / "ts-search-frame.json"
    run_cli("search", "--root", str(SAMPLE_TS_SERVER), "--query", "tryParseFrame", "--output", str(out_fn_json))
    fn_data = json.loads(out_fn_json.read_text(encoding="utf-8"))
    fn_names = {m["name"] for m in fn_data["matches"]}
    assert_true("tryParseFrame" in fn_names, f"Expected top-level function tryParseFrame in TS search, got: {fn_names}")
    print("  -> OK")


def test_ts_send_data_flow() -> None:
    print("[6/13] Testing TypeScript Scenario 1: MainServer.sendData (implements + structural + object literal)...")
    graph_json = OUT_DIR / "ts-senddata-graph.json"
    ann_json = OUT_DIR / "ts-senddata-annotations.json"
    html_out = OUT_DIR / "ts-senddata-flow.html"

    # Intentionally pass PascalCase `MainServer.SendData` to also verify case-insensitive entry matching in TS!
    run_cli(
        "extract",
        "--root", str(SAMPLE_TS_SERVER),
        "--entry", "MainServer.SendData",
        "--title", "TypeScript MainServer.sendData 전송 흐름",
        "--query", "TypeScript MainServer 클래스의 sendData 함수에서 시작해서 끝까지 흐름을 보여줘",
        "--output", str(graph_json),
    )

    graph = json.loads(graph_json.read_text(encoding="utf-8"))
    assert_true(graph["metadata"]["language"] == "typescript", "Expected metadata.language == 'typescript'")
    defs = graph["definitions"]
    qual_names = {f"{d['shortType']}.{d['name']}".strip(".") for d in defs.values()}

    expected = {
        "MainServer.sendData",
        "GameAppServer.getSessionById",
        "AppSessionBase.send",
        "AppSessionBase.internalSend",
        "AppSessionBase.internalTrySend",
        "SendRetryPolicy.SendRetryPolicy()",
        "SendRetryPolicy.spinBeforeRetry",
        "SendRetryPolicy.throwIfTimedOut",
        "AppSessionBase.sendEndWhenSendingTimeOut",
        "AppSessionBase.close",
        # Multiple concrete class implementations of ISessionTransport!
        "TcpSessionTransport.trySendRaw",
        "TcpSessionTransport.flushSocketBuffer",
        "WebSocketSessionTransport.trySendRaw",
        "WebSocketSessionTransport.sendWebSocketFrame",
        # 3 idiomatic TS implementations of IServerLogger:
        # 1) Explicit `implements` class (ConsoleServerLogger)
        # 2) Object-literal implementation (fileServerLogger)
        # 3) Structural-typing / duck-typed class (JsonAuditLogger)
        "ConsoleServerLogger.error",
        "ConsoleServerLogger.writeFormatted",
        "fileServerLogger.error",
        "appendLogLine",
        "JsonAuditLogger.error",
        "JsonAuditLogger.emitStructured",
        # On-demand local class definitions (`ServerConfig`, `ClientSession`, `MainServer`, etc.)
        "ServerConfig",
        "MainServer",
    }
    missing = expected - qual_names
    assert_true(not missing, f"Missing expected symbols in TS sendData flow: {missing}\nActual: {sorted(qual_names)}")

    dup_nodes = [n for n in graph["nodes"] if n["isDuplicate"]]
    assert_true(len(dup_nodes) >= 1, "Expected duplicate call nodes (second internalTrySend) to be marked isDuplicate=true")
    assert_true(all(n["initiallyCollapsed"] for n in dup_nodes), "Duplicate nodes must have initiallyCollapsed=true")

    # Verify exact 1-based column/endColumn alignment across all extracted TypeScript definitions
    for d in defs.values():
        code_lines = d["code"].split("\n")
        for cs in d["callSites"]:
            sliced = code_lines[cs["relativeLine"]][cs["column"] - 1 : cs["endColumn"] - 1]
            assert_true(
                sliced == cs["calleeText"],
                f"Column mismatch in {d['name']} L{cs['line']}: expected '{cs['calleeText']}', got '{sliced}'",
            )

    # Also verify `file.ts:line` entry resolution
    line_entry_json = OUT_DIR / "ts-line-entry.json"
    run_cli(
        "extract",
        "--root", str(SAMPLE_TS_SERVER),
        "--entry", "MainServer.ts:45",
        "--output", str(line_entry_json),
    )
    line_graph = json.loads(line_entry_json.read_text(encoding="utf-8"))
    root_nid = line_graph["metadata"]["rootNodeIds"][0]
    root_sym_id = next(n["symbolId"] for n in line_graph["nodes"] if n["nodeId"] == root_nid)
    assert_true(line_graph["definitions"][root_sym_id]["name"] == "sendData", "Expected MainServer.ts:45 to resolve to sendData")

    annotations = {
        "summary": "세션 맵에서 대상 세션을 조회하여 버퍼를 송신하며, 전송 타임아웃 예외 발생 시 모든 로거 구현체 기록 및 세션 종료를 수행합니다.",
        "summaries": {
            "MainServer.sendData": "세션 ID로 활성 세션을 찾아 데이터를 전송하고 예외 시 로깅 후 세션을 닫습니다.",
            "GameAppServer.getSessionById": "추상 AppServerBase를 구현하여 세션 Map에서 세션을 반환합니다.",
            "AppSessionBase.internalSend": "초기 전송 실패 시 SendRetryPolicy에 따라 재시도 루프를 수행합니다.",
            "AppSessionBase.internalTrySend": "ISessionTransport 인터페이스의 구상 전송 계층(TCP/WebSocket)을 호출합니다.",
            "TcpSessionTransport.trySendRaw": "TCP 소켓 버퍼를 플러시하는 전송 구현체입니다.",
            "WebSocketSessionTransport.trySendRaw": "WebSocket 프레임으로 데이터를 송신하는 전송 구현체입니다.",
        },
    }
    ann_json.write_text(json.dumps(annotations, ensure_ascii=False, indent=2), encoding="utf-8")

    run_cli(
        "render",
        "--input", str(graph_json),
        "--annotations", str(ann_json),
        "--output", str(html_out),
        "--no-open",
    )

    html_text = html_out.read_text(encoding="utf-8")
    assert_true("TypeScript MainServer.sendData 전송 흐름" in html_text, "Rendered TS HTML should contain title")
    assert_true("fileServerLogger" in html_text and "JsonAuditLogger" in html_text, "TS HTML should contain object-literal and structural implementations")
    print(f"  -> OK ({len(defs)} definitions, {len(graph['nodes'])} tree nodes, HTML={html_out.stat().st_size} bytes)")


def test_ts_packet_receive_flow() -> None:
    print("[7/13] Testing TypeScript Scenario 2: onReceiveRawData (module fn + arrow prop + handlers + callbacks)...")
    graph_json = OUT_DIR / "ts-packet-receive-graph.json"
    html_out = OUT_DIR / "ts-packet-receive-flow.html"

    run_cli(
        "extract",
        "--root", str(SAMPLE_TS_SERVER),
        "--lang", "typescript",
        "--entry", "MainServer.onReceiveRawData",
        "--title", "TypeScript 패킷 수신 및 핸들러 처리 흐름",
        "--query", "TypeScript 서버에서 패킷을 받아 파싱하고 핸들러로 처리하는 전체 흐름을 보여줘",
        "--output", str(graph_json),
    )

    graph = json.loads(graph_json.read_text(encoding="utf-8"))
    defs = graph["definitions"]
    qual_names = {f"{d['shortType']}.{d['name']}".strip(".") for d in defs.values()}

    expected = {
        "MainServer.onReceiveRawData",
        # Module-level function + const arrow function!
        "tryParseFrame",
        "extractPayload",
        # Class method + arrow property method (`processNextPacket = () => ...`) + optional chaining (`?.process`)!
        "PacketProcessor.distribute",
        "PacketProcessor.processNextPacket",
        "PacketProcessor.dispatchPacket",
        # Multiple IPacketHandler implementations!
        "LoginPacketHandler.process",
        "LoginPacketHandler.buildLoginResponse",
        "RoomChatPacketHandler.process",
        # Inline `.forEach((room) => room.broadcast(...))` transparent traversal!
        "Room.broadcast",
        # Callback / `.bind(this)` & forwarding arrow `(id, data) => server.sendData(id, data)` resolution!
        "MainServer.sendData",
    }
    missing = expected - qual_names
    assert_true(not missing, f"Missing expected symbols in TS packet flow: {missing}\nActual: {sorted(qual_names)}")

    run_cli(
        "render",
        "--input", str(graph_json),
        "--output", str(html_out),
        "--no-open",
    )
    assert_true(html_out.exists() and html_out.stat().st_size > 15000, "Rendered TS packet flow HTML is missing or too small")
    print(f"  -> OK ({len(defs)} definitions, {len(graph['nodes'])} tree nodes, TS callbacks & HOF verified!)")


def test_go_search() -> None:
    print("[8/13] Testing Go symbol search (auto language detection)...")
    out_json = OUT_DIR / "go-search-packet.json"
    run_cli("search", "--root", str(SAMPLE_GO_SERVER), "--query", "Packet", "--output", str(out_json))
    data = json.loads(out_json.read_text(encoding="utf-8"))
    names = {m["name"] for m in data["matches"]}
    assert_true("PacketProcessor" in names, f"Expected PacketProcessor in Go search results, got: {names}")
    assert_true("ServerPacket" in names, f"Expected ServerPacket struct in Go search results, got: {names}")

    out_fn_json = OUT_DIR / "go-search-frame.json"
    run_cli("search", "--root", str(SAMPLE_GO_SERVER), "--query", "TryParseFrame", "--output", str(out_fn_json))
    fn_data = json.loads(out_fn_json.read_text(encoding="utf-8"))
    fn_names = {m["name"] for m in fn_data["matches"]}
    assert_true("TryParseFrame" in fn_names, f"Expected TryParseFrame function in Go search, got: {fn_names}")
    print("  -> OK")


def test_go_send_data_flow() -> None:
    print("[9/13] Testing Go Scenario 1: MainServer.SendData (implicit interfaces + struct embedding)...")
    graph_json = OUT_DIR / "go-senddata-graph.json"
    ann_json = OUT_DIR / "go-senddata-annotations.json"
    html_out = OUT_DIR / "go-senddata-flow.html"

    run_cli(
        "extract",
        "--root", str(SAMPLE_GO_SERVER),
        "--entry", "MainServer.SendData",
        "--title", "Go MainServer.SendData 전송 흐름",
        "--query", "Go MainServer의 SendData 메서드에서 시작해서 끝까지 흐름을 보여줘",
        "--output", str(graph_json),
    )

    graph = json.loads(graph_json.read_text(encoding="utf-8"))
    assert_true(graph["metadata"]["language"] == "go", "Expected metadata.language == 'go'")
    defs = graph["definitions"]
    qual_names = {f"{d['shortType']}.{d['name']}".strip(".") for d in defs.values()}

    expected = {
        "MainServer.SendData",
        # Promoted method via generic embedded struct `*network.GameAppServer[*network.ClientSession]`!
        "GameAppServer.GetSessionByID",
        # Promoted methods via embedded `*AppSessionBase` on `ClientSession`!
        "AppSessionBase.Send",
        "AppSessionBase.internalSend",
        "AppSessionBase.internalTrySend",
        "NewSendRetryPolicy",
        "SendRetryPolicy.SpinBeforeRetry",
        "SendRetryPolicy.CheckTimedOut",
        "AppSessionBase.SendEndWhenSendingTimeOut",
        "AppSessionBase.Close",
        # Implicit SessionTransport implementations (pointer receivers)!
        "TcpSessionTransport.TrySendRaw",
        "TcpSessionTransport.flushSocketBuffer",
        "WebSocketSessionTransport.TrySendRaw",
        "WebSocketSessionTransport.sendWebSocketFrame",
        # Implicit ServerLogger implementations!
        "ConsoleServerLogger.Error",
        "ConsoleServerLogger.writeFormatted",
        "FileServerLogger.Error",
        "FileServerLogger.appendLine",
        # On-demand local structs (`MainServer`, `ServerConfig`, `ClientSession`, etc.)
        "MainServer",
        "ServerConfig",
        "ClientSession",
    }
    missing = expected - qual_names
    assert_true(not missing, f"Missing expected symbols in Go SendData flow: {missing}\nActual: {sorted(qual_names)}")

    dup_nodes = [n for n in graph["nodes"] if n["isDuplicate"]]
    assert_true(len(dup_nodes) >= 1, "Expected duplicate call nodes (second internalTrySend) to be marked isDuplicate=true")

    # Verify exact 1-based UTF-16 column/endColumn alignment across all Go definitions (including Korean comments & tabs!)
    for d in defs.values():
        code_lines = d["code"].split("\n")
        for cs in d["callSites"]:
            sliced = code_lines[cs["relativeLine"]][cs["column"] - 1 : cs["endColumn"] - 1]
            assert_true(
                sliced == cs["calleeText"],
                f"Go column mismatch in {d['name']} L{cs['line']}: expected '{cs['calleeText']}', got '{sliced}'",
            )

    # Verify `file.go:line` entry resolution
    line_entry_json = OUT_DIR / "go-line-entry.json"
    run_cli(
        "extract",
        "--root", str(SAMPLE_GO_SERVER),
        "--entry", "main_server.go:58",
        "--output", str(line_entry_json),
    )
    line_graph = json.loads(line_entry_json.read_text(encoding="utf-8"))
    root_nid = line_graph["metadata"]["rootNodeIds"][0]
    root_sym_id = next(n["symbolId"] for n in line_graph["nodes"] if n["nodeId"] == root_nid)
    assert_true(line_graph["definitions"][root_sym_id]["name"] == "SendData", "Expected main_server.go:58 to resolve to SendData")

    annotations = {
        "summary": "제네릭 세션 맵에서 세션을 조회해 송신하고, 재시도 타임아웃 에러 반환 시 모든 로거 구현체 기록 및 세션 종료를 수행합니다.",
        "summaries": {
            "MainServer.SendData": "세션 ID로 세션을 조회하여 데이터를 전송하고 에러 반환 시 로깅 후 세션을 닫습니다.",
            "GameAppServer.GetSessionByID": "임베딩된 제네릭 GameAppServer의 세션 맵에서 ClientSession을 조회합니다.",
            "AppSessionBase.internalSend": "초기 전송 실패 시 SendRetryPolicy에 따라 Gosched 양보 후 재시도합니다.",
            "AppSessionBase.internalTrySend": "암시적 인터페이스 SessionTransport의 모든 구상 구현체(TCP/WebSocket)로 분기합니다.",
            "TcpSessionTransport.TrySendRaw": "TCP 소켓 버퍼를 플러시하는 전송 구조체 구현입니다.",
            "WebSocketSessionTransport.TrySendRaw": "WebSocket 프레임을 송신하는 전송 구조체 구현입니다.",
        },
    }
    ann_json.write_text(json.dumps(annotations, ensure_ascii=False, indent=2), encoding="utf-8")

    run_cli(
        "render",
        "--input", str(graph_json),
        "--annotations", str(ann_json),
        "--output", str(html_out),
        "--no-open",
    )

    html_text = html_out.read_text(encoding="utf-8")
    assert_true("Go MainServer.SendData 전송 흐름" in html_text, "Rendered Go HTML should contain title")
    assert_true("구조체 보기" in html_text, "Viewer template should support '구조체 보기' button for Go struct methods")
    print(f"  -> OK ({len(defs)} definitions, {len(graph['nodes'])} tree nodes, HTML={html_out.stat().st_size} bytes)")


def test_go_packet_receive_flow() -> None:
    print("[10/13] Testing Go Scenario 2: OnReceiveRawData (channel send->worker + implicit handlers + method-value delegate)...")
    graph_json = OUT_DIR / "go-packet-receive-graph.json"
    html_out = OUT_DIR / "go-packet-receive-flow.html"

    run_cli(
        "extract",
        "--root", str(SAMPLE_GO_SERVER),
        "--lang", "go",
        "--entry", "MainServer.OnReceiveRawData",
        "--title", "Go 패킷 수신 · 채널 워커 · 핸들러 처리 흐름",
        "--query", "Go 서버에서 패킷을 받아 파싱하고 채널 워커를 거쳐 핸들러로 처리하는 전체 흐름을 보여줘",
        "--output", str(graph_json),
    )

    graph = json.loads(graph_json.read_text(encoding="utf-8"))
    defs = graph["definitions"]
    qual_names = {f"{d['shortType']}.{d['name']}".strip(".") for d in defs.values()}

    expected = {
        "MainServer.OnReceiveRawData",
        "TryParseFrame",
        "extractPayload",
        "PacketProcessor.Distribute",
        # Automatic channel hop (`p.packetCh <- packet` -> `for packet := range p.packetCh` in processWorkerLoop)!
        "PacketProcessor.processWorkerLoop",
        "PacketProcessor.dispatchPacket",
        # Multiple implicit PacketHandler struct implementations!
        "LoginPacketHandler.Process",
        "LoginPacketHandler.buildLoginResponse",
        "RoomChatPacketHandler.Process",
        "Room.Broadcast",
        # Method-value & struct-literal callback resolution (`s.SendData` -> `sendFunc` & `RoomNetSendFunc`)!
        "MainServer.SendData",
    }
    missing = expected - qual_names
    assert_true(not missing, f"Missing expected symbols in Go packet flow: {missing}\nActual: {sorted(qual_names)}")

    run_cli(
        "render",
        "--input", str(graph_json),
        "--output", str(html_out),
        "--no-open",
    )
    assert_true(html_out.exists() and html_out.stat().st_size > 15000, "Rendered Go packet flow HTML is missing or too small")
    print(f"  -> OK ({len(defs)} definitions, {len(graph['nodes'])} tree nodes, Go channel hop & callbacks verified!)")


def test_rust_search() -> None:
    print("[11/13] Testing Rust symbol search (auto language detection + snake/camel fuzzy match)...")
    out_json = OUT_DIR / "rust-search-packet.json"
    run_cli("search", "--root", str(SAMPLE_RUST_SERVER), "--query", "Packet", "--output", str(out_json))
    data = json.loads(out_json.read_text(encoding="utf-8"))
    names = {m["name"] for m in data["matches"]}
    assert_true("PacketProcessor" in names, f"Expected PacketProcessor in Rust search results, got: {names}")
    assert_true("ServerPacket" in names, f"Expected ServerPacket in Rust search results, got: {names}")

    # Query in PascalCase `TryParseFrame` should also match Rust `try_parse_frame`!
    out_fn_json = OUT_DIR / "rust-search-frame.json"
    run_cli("search", "--root", str(SAMPLE_RUST_SERVER), "--query", "TryParseFrame", "--output", str(out_fn_json))
    fn_data = json.loads(out_fn_json.read_text(encoding="utf-8"))
    fn_names = {m["name"] for m in fn_data["matches"]}
    assert_true("try_parse_frame" in fn_names, f"Expected try_parse_frame in Rust search, got: {fn_names}")
    print("  -> OK")


def test_rust_send_data_flow() -> None:
    print("[12/13] Testing Rust Scenario 1: MainServer::send_data (dyn Trait + Deref delegation)...")
    graph_json = OUT_DIR / "rust-senddata-graph.json"
    ann_json = OUT_DIR / "rust-senddata-annotations.json"
    html_out = OUT_DIR / "rust-senddata-flow.html"

    # Intentionally pass `MainServer.SendData` (PascalCase) to verify fuzzy entry resolution to `MainServer::send_data`!
    run_cli(
        "extract",
        "--root", str(SAMPLE_RUST_SERVER),
        "--entry", "MainServer.SendData",
        "--title", "Rust MainServer::send_data 전송 흐름",
        "--query", "Rust MainServer의 send_data 메서드에서 시작해서 끝까지 흐름을 보여줘",
        "--output", str(graph_json),
    )

    graph = json.loads(graph_json.read_text(encoding="utf-8"))
    assert_true(graph["metadata"]["language"] == "rust", "Expected metadata.language == 'rust'")
    defs = graph["definitions"]
    qual_names = {f"{d['shortType']}.{d['name']}".strip(".") for d in defs.values()}

    expected = {
        "MainServer.send_data",
        "GameAppServer.get_session_by_id",
        # Delegated methods via `impl Deref<Target = AppSessionBase> for ClientSession`!
        "AppSessionBase.send",
        "AppSessionBase.internal_send",
        "AppSessionBase.internal_try_send",
        "SendRetryPolicy.new",
        "SendRetryPolicy.spin_before_retry",
        "SendRetryPolicy.check_timed_out",
        "AppSessionBase.send_end_when_sending_timeout",
        "AppSessionBase.close",
        # Concrete implementations of `Box<dyn SessionTransport>`!
        "TcpSessionTransport.try_send_raw",
        "TcpSessionTransport.flush_socket_buffer",
        "WebSocketSessionTransport.try_send_raw",
        "WebSocketSessionTransport.send_websocket_frame",
        # Concrete implementations of `Box<dyn ServerLogger>`!
        "ConsoleServerLogger.error",
        "ConsoleServerLogger.write_formatted",
        "FileServerLogger.error",
        "FileServerLogger.append_line",
        # On-demand local structs
        "MainServer",
        "ServerConfig",
        "ClientSession",
    }
    missing = expected - qual_names
    assert_true(not missing, f"Missing expected symbols in Rust send_data flow: {missing}\nActual: {sorted(qual_names)}")

    dup_nodes = [n for n in graph["nodes"] if n["isDuplicate"]]
    assert_true(len(dup_nodes) >= 1, "Expected duplicate call nodes (second internal_try_send) to be marked isDuplicate=true")

    # Verify exact 1-based UTF-16 column/endColumn alignment across all Rust definitions
    for d in defs.values():
        code_lines = d["code"].split("\n")
        for cs in d["callSites"]:
            sliced = code_lines[cs["relativeLine"]][cs["column"] - 1 : cs["endColumn"] - 1]
            assert_true(
                sliced == cs["calleeText"],
                f"Rust column mismatch in {d['name']} L{cs['line']}: expected '{cs['calleeText']}', got '{sliced}'",
            )

    # Verify `file.rs:line` entry resolution
    line_entry_json = OUT_DIR / "rust-line-entry.json"
    run_cli(
        "extract",
        "--root", str(SAMPLE_RUST_SERVER),
        "--entry", "lib.rs:77",
        "--output", str(line_entry_json),
    )
    line_graph = json.loads(line_entry_json.read_text(encoding="utf-8"))
    root_nid = line_graph["metadata"]["rootNodeIds"][0]
    root_sym_id = next(n["symbolId"] for n in line_graph["nodes"] if n["nodeId"] == root_nid)
    assert_true(line_graph["definitions"][root_sym_id]["name"] == "send_data", "Expected lib.rs:77 to resolve to send_data")

    annotations = {
        "summary": "세션 맵에서 가변 세션 참조를 조회하여 데이터를 송신하며, 타임아웃 Err 반환 시 모든 ServerLogger 트레이트 구현체 기록 및 세션 종료를 수행합니다.",
        "summaries": {
            "MainServer.send_data": "세션 ID로 ClientSession을 조회하고 전송 실패(Err) 시 로깅 후 세션을 닫습니다.",
            "GameAppServer.get_session_by_id": "제네릭 세션 HashMap에서 세션 가변 참조를 반환합니다.",
            "AppSessionBase.internal_send": "초기 전송 실패 시 SendRetryPolicy에 따라 spin_loop 대기하며 재시도합니다.",
            "AppSessionBase.internal_try_send": "Box<dyn SessionTransport> 트레이트 객체의 구상 구현체들(TCP/WebSocket)을 호출합니다.",
            "TcpSessionTransport.try_send_raw": "TCP 소켓 버퍼를 플러시하는 SessionTransport 구현체입니다.",
            "WebSocketSessionTransport.try_send_raw": "WebSocket 프레임을 송신하는 SessionTransport 구현체입니다.",
        },
    }
    ann_json.write_text(json.dumps(annotations, ensure_ascii=False, indent=2), encoding="utf-8")

    run_cli(
        "render",
        "--input", str(graph_json),
        "--annotations", str(ann_json),
        "--output", str(html_out),
        "--no-open",
    )

    html_text = html_out.read_text(encoding="utf-8")
    assert_true("Rust MainServer::send_data 전송 흐름" in html_text, "Rendered Rust HTML should contain title")
    print(f"  -> OK ({len(defs)} definitions, {len(graph['nodes'])} tree nodes, HTML={html_out.stat().st_size} bytes)")


def test_rust_packet_receive_flow() -> None:
    print("[13/13] Testing Rust Scenario 2: on_receive_raw_data (mpsc channel -> worker + dyn PacketHandler + closures)...")
    graph_json = OUT_DIR / "rust-packet-receive-graph.json"
    html_out = OUT_DIR / "rust-packet-receive-flow.html"

    run_cli(
        "extract",
        "--root", str(SAMPLE_RUST_SERVER),
        "--lang", "rust",
        "--entry", "MainServer::on_receive_raw_data",
        "--title", "Rust 패킷 수신 · mpsc 채널 워커 · 핸들러 처리 흐름",
        "--query", "Rust 서버에서 패킷을 받아 파싱하고 mpsc 채널 워커와 트레이트 핸들러로 처리하는 흐름을 보여줘",
        "--output", str(graph_json),
    )

    graph = json.loads(graph_json.read_text(encoding="utf-8"))
    defs = graph["definitions"]
    qual_names = {f"{d['shortType']}.{d['name']}".strip(".") for d in defs.values()}

    expected = {
        "MainServer.on_receive_raw_data",
        "try_parse_frame",
        "extract_payload",
        "PacketProcessor.distribute",
        # Automatic mpsc::Sender<ServerPacket>::send -> Receiver<ServerPacket>::recv worker hop!
        "PacketProcessor.process_worker_loop",
        "PacketProcessor.dispatch_packet",
        # Multiple `impl PacketHandler for ...` concrete structs!
        "LoginPacketHandler.process",
        "LoginPacketHandler.build_login_response",
        "RoomChatPacketHandler.process",
        "Room.broadcast",
        # Closure & OnceLock callback resolution (`send_func` / `ROOM_NET_SEND_FUNC` -> `send_static_bridge` -> `send_data`)!
        "MainServer.send_static_bridge",
        "MainServer.send_data",
    }
    missing = expected - qual_names
    assert_true(not missing, f"Missing expected symbols in Rust packet flow: {missing}\nActual: {sorted(qual_names)}")

    run_cli(
        "render",
        "--input", str(graph_json),
        "--output", str(html_out),
        "--no-open",
    )
    assert_true(html_out.exists() and html_out.stat().st_size > 15000, "Rendered Rust packet flow HTML is missing or too small")
    print(f"  -> OK ({len(defs)} definitions, {len(graph['nodes'])} tree nodes, Rust mpsc channel & closures verified!)")


def main() -> int:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    test_search()
    test_send_data_flow()
    test_packet_receive_flow()
    test_embedded_script_safety()
    test_ts_search()
    test_ts_send_data_flow()
    test_ts_packet_receive_flow()
    test_go_search()
    test_go_send_data_flow()
    test_go_packet_receive_flow()
    test_rust_search()
    test_rust_send_data_flow()
    test_rust_packet_receive_flow()
    print("\nAll 13 verification suites (C# + TypeScript + Go + Rust) passed successfully!")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
