using System.Text;

namespace SampleGameServer.Packets;

public enum PacketId : ushort
{
    ReqLogin = 1001,
    ReqRoomChat = 1002
}

public readonly record struct ServerPacket(string SessionId, PacketId Id, byte[] Body);

public static class PacketFrameParser
{
    public static ServerPacket? TryParseFrame(string sessionId, ReadOnlySpan<byte> rawBuffer)
    {
        if (rawBuffer.Length < 4)
            return null;

        ushort totalSize = BitConverter.ToUInt16(rawBuffer[..2]);
        if (rawBuffer.Length < totalSize || totalSize < 4)
            return null;

        var packetId = (PacketId)BitConverter.ToUInt16(rawBuffer.Slice(2, 2));
        byte[] body = ExtractPayload(rawBuffer.Slice(4, totalSize - 4));
        return new ServerPacket(sessionId, packetId, body);
    }

    private static byte[] ExtractPayload(ReadOnlySpan<byte> slice)
    {
        return slice.ToArray();
    }
}

public class Room
{
    public static Func<string, byte[], bool>? NetSendFunc;
    public int RoomNumber { get; }

    public Room(int roomNumber)
    {
        RoomNumber = roomNumber;
    }

    public void Broadcast(string senderSessionId, byte[] payload)
    {
        if (NetSendFunc != null)
        {
            NetSendFunc(senderSessionId, payload);
        }
    }
}

public class RoomManager
{
    private readonly List<Room> _rooms = new();

    public void CreateRooms()
    {
        _rooms.Add(new Room(1));
    }

    public List<Room> GetRoomsList()
    {
        return _rooms;
    }
}

public interface IPacketHandler
{
    PacketId TargetPacketId { get; }
    void Process(ServerPacket packet);
}

public class LoginPacketHandler : IPacketHandler
{
    private readonly Func<string, byte[], bool> _sendFunc;

    public PacketId TargetPacketId => PacketId.ReqLogin;

    public LoginPacketHandler(Func<string, byte[], bool> sendFunc)
    {
        _sendFunc = sendFunc;
    }

    public void Process(ServerPacket packet)
    {
        string userId = Encoding.UTF8.GetString(packet.Body);
        byte[] response = BuildLoginResponse(userId);
        _sendFunc(packet.SessionId, response);
    }

    private byte[] BuildLoginResponse(string userId)
    {
        return Encoding.UTF8.GetBytes($"OK:{userId}");
    }
}

public class RoomChatPacketHandler : IPacketHandler
{
    private readonly List<Room> _rooms;

    public PacketId TargetPacketId => PacketId.ReqRoomChat;

    public RoomChatPacketHandler(List<Room> rooms)
    {
        _rooms = rooms;
    }

    public void Process(ServerPacket packet)
    {
        if (_rooms.Count == 0)
            return;

        _rooms[0].Broadcast(packet.SessionId, packet.Body);
    }
}

public class PacketProcessor
{
    private readonly Dictionary<PacketId, IPacketHandler> _handlerMap = new();
    private readonly Queue<ServerPacket> _packetQueue = new();

    public void CreateAndStart(List<Room> rooms, MainServer server)
    {
        RegisterHandler(new LoginPacketHandler(server.SendData));
        RegisterHandler(new RoomChatPacketHandler(rooms));
    }

    private void RegisterHandler(IPacketHandler handler)
    {
        _handlerMap[handler.TargetPacketId] = handler;
    }

    public void Distribute(ServerPacket packet)
    {
        _packetQueue.Enqueue(packet);
        ProcessNextPacket();
    }

    private void ProcessNextPacket()
    {
        if (!_packetQueue.TryDequeue(out var packet))
            return;

        DispatchPacket(packet);
    }

    private void DispatchPacket(ServerPacket packet)
    {
        if (_handlerMap.TryGetValue(packet.Id, out var handler))
        {
            handler.Process(packet);
        }
    }
}
