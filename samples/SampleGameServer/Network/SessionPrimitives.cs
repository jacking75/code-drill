namespace SampleGameServer.Network;

public sealed class ServerConfig
{
    public int MaxConnectionNumber { get; init; } = 1000;
    public int SendTimeOut { get; init; } = 5000;
}

public struct SendRetryPolicy
{
    private readonly long _deadlineTicks;

    public SendRetryPolicy(int timeoutMs)
    {
        _deadlineTicks = Environment.TickCount64 + timeoutMs;
    }

    public bool SpinBeforeRetry(bool isConnected)
    {
        if (!isConnected)
            return false;

        Thread.SpinWait(64);
        return true;
    }

    public void ThrowIfTimedOut()
    {
        if (Environment.TickCount64 > _deadlineTicks)
            throw new TimeoutException("Send retry timed out.");
    }
}

public interface ISessionTransport
{
    bool TrySendRaw(ArraySegment<byte> payload);
    void DisconnectTransport();
}

public class TcpSessionTransport : ISessionTransport
{
    public bool TrySendRaw(ArraySegment<byte> payload)
    {
        if (payload.Count == 0)
            return true;

        return FlushSocketBuffer(payload);
    }

    private bool FlushSocketBuffer(ArraySegment<byte> payload)
    {
        return payload.Array != null;
    }

    public void DisconnectTransport()
    {
        // Close underlying TCP socket
    }
}

public class WebSocketSessionTransport : ISessionTransport
{
    public bool TrySendRaw(ArraySegment<byte> payload)
    {
        return SendWebSocketFrame(payload);
    }

    private bool SendWebSocketFrame(ArraySegment<byte> payload)
    {
        return payload.Count >= 0;
    }

    public void DisconnectTransport()
    {
        // Send WebSocket close frame
    }
}

public abstract class AppSessionBase
{
    protected bool _connected = true;
    protected readonly ISessionTransport _transport;
    public string SessionID { get; init; } = string.Empty;
    public ServerConfig Config { get; init; } = new();

    protected AppSessionBase(ISessionTransport transport)
    {
        _transport = transport;
    }

    public virtual void Send(byte[] data, int offset, int length)
    {
        InternalSend(new ArraySegment<byte>(data, offset, length));
    }

    private void InternalSend(ArraySegment<byte> segment)
    {
        if (!_connected)
            return;

        if (InternalTrySend(segment))
            return;

        var retry = new SendRetryPolicy(Config.SendTimeOut);

        while (retry.SpinBeforeRetry(_connected))
        {
            if (InternalTrySend(segment))
                return;

            retry.ThrowIfTimedOut();
        }
    }

    protected bool InternalTrySend(ArraySegment<byte> segment)
    {
        return _transport.TrySendRaw(segment);
    }

    public void SendEndWhenSendingTimeOut()
    {
        _connected = false;
    }

    public virtual void Close()
    {
        _connected = false;
        _transport.DisconnectTransport();
    }
}

public class ClientSession : AppSessionBase
{
    public ClientSession(ISessionTransport transport) : base(transport)
    {
    }

    public static void CreateIndexPool(int maxConnections)
    {
        if (maxConnections <= 0)
            throw new ArgumentOutOfRangeException(nameof(maxConnections));
    }
}

public abstract class AppServerBase<TAppSession> where TAppSession : AppSessionBase
{
    protected readonly Dictionary<string, TAppSession> _sessionDict = new();

    public abstract TAppSession? GetSessionByID(string sessionID);
}

public class GameAppServer<TAppSession> : AppServerBase<TAppSession> where TAppSession : AppSessionBase
{
    public override TAppSession? GetSessionByID(string sessionID)
    {
        if (string.IsNullOrEmpty(sessionID))
            return null;

        TAppSession? targetSession;
        _sessionDict.TryGetValue(sessionID, out targetSession);
        return targetSession;
    }
}
