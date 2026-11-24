import type { MainServer } from '@/MainServer';

export enum PacketId {
  ReqLogin = 1001,
  ReqRoomChat = 1002,
}

export type ServerPacket = {
  readonly sessionId: string;
  readonly id: PacketId;
  readonly body: Uint8Array;
};

export type NetSendDelegate = (sessionId: string, payload: Uint8Array) => boolean;

const extractPayload = (rawBuffer: Uint8Array, start: number, end: number): Uint8Array => {
  return rawBuffer.slice(start, end);
};

export function tryParseFrame(sessionId: string, rawBuffer: Uint8Array): ServerPacket | null {
  if (rawBuffer.byteLength < 4) {
    return null;
  }

  const view = new DataView(rawBuffer.buffer, rawBuffer.byteOffset, rawBuffer.byteLength);
  const totalSize = view.getUint16(0, true);
  if (rawBuffer.byteLength < totalSize || totalSize < 4) {
    return null;
  }

  const packetId = view.getUint16(2, true) as PacketId;
  const body = extractPayload(rawBuffer, 4, totalSize);
  return { sessionId, id: packetId, body };
}

export class Room {
  public static netSendFunc?: NetSendDelegate;

  constructor(public readonly roomNumber: number) {}

  public broadcast(senderSessionId: string, payload: Uint8Array): void {
    if (Room.netSendFunc) {
      Room.netSendFunc(senderSessionId, payload);
    }
  }
}

export class RoomManager {
  private readonly rooms: Room[] = [];

  public createRooms(): void {
    this.rooms.push(new Room(1));
  }

  public getRoomsList(): Room[] {
    return this.rooms;
  }
}

export interface IPacketHandler {
  readonly targetPacketId: PacketId;
  process(packet: ServerPacket): void;
}

export class LoginPacketHandler implements IPacketHandler {
  constructor(private readonly sendFunc: NetSendDelegate) {}

  public get targetPacketId(): PacketId {
    return PacketId.ReqLogin;
  }

  public process(packet: ServerPacket): void {
    const userId = new TextDecoder().decode(packet.body);
    const response = this.buildLoginResponse(userId);
    this.sendFunc(packet.sessionId, response);
  }

  private buildLoginResponse(userId: string): Uint8Array {
    return new TextEncoder().encode(`OK:${userId}`);
  }
}

export class RoomChatPacketHandler implements IPacketHandler {
  constructor(private readonly rooms: Room[]) {}

  public get targetPacketId(): PacketId {
    return PacketId.ReqRoomChat;
  }

  public process(packet: ServerPacket): void {
    this.rooms.forEach((room) => {
      room.broadcast(packet.sessionId, packet.body);
    });
  }
}

export class PacketProcessor {
  private readonly handlerMap = new Map<PacketId, IPacketHandler>();
  private readonly packetQueue: ServerPacket[] = [];

  public createAndStart(rooms: Room[], server: MainServer): void {
    this.registerHandler(new LoginPacketHandler((id, data) => server.sendData(id, data)));
    this.registerHandler(new RoomChatPacketHandler(rooms));
  }

  private registerHandler(handler: IPacketHandler): void {
    this.handlerMap.set(handler.targetPacketId, handler);
  }

  public distribute(packet: ServerPacket): void {
    this.packetQueue.push(packet);
    this.processNextPacket();
  }

  private processNextPacket = (): void => {
    const packet = this.packetQueue.shift();
    if (!packet) {
      return;
    }
    this.dispatchPacket(packet);
  };

  private dispatchPacket(packet: ServerPacket): void {
    this.handlerMap.get(packet.id)?.process(packet);
  }
}
