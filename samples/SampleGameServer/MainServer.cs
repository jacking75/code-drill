using SampleGameServer.Logging;
using SampleGameServer.Network;
using SampleGameServer.Packets;

namespace SampleGameServer;

public enum ERROR_CODE
{
    NONE = 0,
    INIT_FAILED = 1
}

public class MainServer : GameAppServer<ClientSession>
{
    public static IServerLogger MainLogger { get; set; } = new ConsoleServerLogger();

    private readonly ServerConfig _config = new();
    public RoomManager RoomMgr { get; } = new();
    public PacketProcessor MainPacketProcessor { get; private set; } = new();

    public ERROR_CODE CreateComponent()
    {
        ClientSession.CreateIndexPool(_config.MaxConnectionNumber);

        Room.NetSendFunc = this.SendData;
        RoomMgr.CreateRooms();

        MainPacketProcessor = new PacketProcessor();
        MainPacketProcessor.CreateAndStart(RoomMgr.GetRoomsList(), this);

        MainLogger.Info("CreateComponent - Success");
        return ERROR_CODE.NONE;
    }

    public void OnReceiveRawData(string sessionID, byte[] buffer, int offset, int length)
    {
        var slice = new ReadOnlySpan<byte>(buffer, offset, length);
        var packet = PacketFrameParser.TryParseFrame(sessionID, slice);
        if (packet == null)
        {
            MainLogger.Error($"Invalid packet frame from {sessionID}");
            return;
        }

        MainPacketProcessor.Distribute(packet.Value);
    }

    public bool SendData(string sessionID, byte[] sendData)
    {
        var session = GetSessionByID(sessionID);

        try
        {
            if (session == null)
            {
                return false;
            }

            session.Send(sendData, 0, sendData.Length);
        }
        catch (Exception ex)
        {
            // TimeoutException 예외가 발생할 수 있다
            MainServer.MainLogger.Error($"{ex.ToString()}, {ex.StackTrace}");

            session.SendEndWhenSendingTimeOut();
            session.Close();
        }

        return true;
    }
}
