import { ConsoleServerLogger, type IServerLogger } from '@/logging/ServerLogger';
import { ClientSession, GameAppServer, ServerConfig } from '@/network/SessionPrimitives';
import { PacketProcessor, Room, RoomManager, tryParseFrame } from '@/packets/PacketHandling';

export enum ErrorCode {
  None = 0,
  InitFailed = 1,
}

export class MainServer extends GameAppServer<ClientSession> {
  public static mainLogger: IServerLogger = new ConsoleServerLogger();

  private readonly config = new ServerConfig();
  public readonly roomMgr = new RoomManager();
  public mainPacketProcessor = new PacketProcessor();

  public createComponent(): ErrorCode {
    ClientSession.createIndexPool(this.config.maxConnectionNumber);

    Room.netSendFunc = this.sendData.bind(this);
    this.roomMgr.createRooms();

    this.mainPacketProcessor = new PacketProcessor();
    this.mainPacketProcessor.createAndStart(this.roomMgr.getRoomsList(), this);

    MainServer.mainLogger.info('createComponent - Success');
    return ErrorCode.None;
  }

  public onReceiveRawData(sessionId: string, buffer: Uint8Array, offset: number, length: number): void {
    const slice = buffer.subarray(offset, offset + length);
    const packet = tryParseFrame(sessionId, slice);
    if (!packet) {
      MainServer.mainLogger.error(`Invalid packet frame from ${sessionId}`);
      return;
    }

    this.mainPacketProcessor.distribute(packet);
  }

  public sendData(sessionId: string, sendData: Uint8Array): boolean {
    const session = this.getSessionById(sessionId);

    try {
      if (!session) {
        return false;
      }

      session.send(sendData, 0, sendData.byteLength);
    } catch (err) {
      MainServer.mainLogger.error(String(err));

      session?.sendEndWhenSendingTimeOut();
      session?.close();
    }

    return true;
  }
}
