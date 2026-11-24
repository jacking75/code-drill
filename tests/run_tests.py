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
    print("[1/4] Testing symbol search...")
    out_json = OUT_DIR / "search-packet.json"
    run_cli("search", "--root", str(SAMPLE_SERVER), "--query", "Packet", "--output", str(out_json))
    data = json.loads(out_json.read_text(encoding="utf-8"))
    names = {m["name"] for m in data["matches"]}
    assert_true("TryParseFrame" in names, f"Expected TryParseFrame in search results, got: {names}")
    assert_true("PacketProcessor" in names, f"Expected PacketProcessor in search results, got: {names}")
    print("  -> OK")


def test_send_data_flow() -> None:
    print("[2/4] Testing Scenario 1: MainServer.SendData end-to-end flow...")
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
    print("[3/4] Testing Scenario 2: Packet receive -> parse -> handler implementations -> delegate SendData...")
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
    print("[4/4] Testing HTML script-tag escaping safety...")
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


def main() -> int:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    test_search()
    test_send_data_flow()
    test_packet_receive_flow()
    test_embedded_script_safety()
    print("\nAll 4 verification suites passed successfully!")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
