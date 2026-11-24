export class ServerConfig {
  public readonly maxConnectionNumber: number = 1000;
  public readonly sendTimeOut: number = 5000;
}

export class SendRetryPolicy {
  private readonly deadlineMs: number;

  constructor(timeoutMs: number) {
    this.deadlineMs = Date.now() + timeoutMs;
  }

  public spinBeforeRetry(isConnected: boolean): boolean {
    if (!isConnected) {
      return false;
    }
    return true;
  }

  public throwIfTimedOut(): void {
    if (Date.now() > this.deadlineMs) {
      throw new Error('Send retry timed out.');
    }
  }
}

export interface ISessionTransport {
  trySendRaw(payload: Uint8Array): boolean;
  disconnectTransport(): void;
}

export class TcpSessionTransport implements ISessionTransport {
  public trySendRaw(payload: Uint8Array): boolean {
    if (payload.byteLength === 0) {
      return true;
    }
    return this.flushSocketBuffer(payload);
  }

  private flushSocketBuffer(payload: Uint8Array): boolean {
    return payload.byteLength >= 0;
  }

  public disconnectTransport(): void {
    // Close underlying TCP socket
  }
}

export class WebSocketSessionTransport implements ISessionTransport {
  public trySendRaw(payload: Uint8Array): boolean {
    return this.sendWebSocketFrame(payload);
  }

  private sendWebSocketFrame(payload: Uint8Array): boolean {
    return payload.byteLength >= 0;
  }

  public disconnectTransport(): void {
    // Send WebSocket close frame
  }
}

export abstract class AppSessionBase {
  protected connected = true;
  protected readonly transport: ISessionTransport;
  public readonly sessionId: string;
  public readonly config: ServerConfig = new ServerConfig();

  protected constructor(sessionId: string, transport: ISessionTransport) {
    this.sessionId = sessionId;
    this.transport = transport;
  }

  public send(data: Uint8Array, offset: number, length: number): void {
    const view = data.subarray(offset, offset + length);
    this.internalSend(view);
  }

  private internalSend(segment: Uint8Array): void {
    if (!this.connected) {
      return;
    }

    if (this.internalTrySend(segment)) {
      return;
    }

    const retry = new SendRetryPolicy(this.config.sendTimeOut);

    while (retry.spinBeforeRetry(this.connected)) {
      if (this.internalTrySend(segment)) {
        return;
      }

      retry.throwIfTimedOut();
    }
  }

  protected internalTrySend(segment: Uint8Array): boolean {
    return this.transport.trySendRaw(segment);
  }

  public sendEndWhenSendingTimeOut(): void {
    this.connected = false;
  }

  public close(): void {
    this.connected = false;
    this.transport.disconnectTransport();
  }
}

export class ClientSession extends AppSessionBase {
  constructor(sessionId: string, transport: ISessionTransport) {
    super(sessionId, transport);
  }

  public static createIndexPool(maxConnections: number): void {
    if (maxConnections <= 0) {
      throw new RangeError('maxConnections must be positive');
    }
  }
}

export abstract class AppServerBase<TAppSession extends AppSessionBase> {
  protected readonly sessionMap = new Map<string, TAppSession>();

  public abstract getSessionById(sessionId: string): TAppSession | undefined;
}

export class GameAppServer<TAppSession extends AppSessionBase> extends AppServerBase<TAppSession> {
  public override getSessionById(sessionId: string): TAppSession | undefined {
    if (!sessionId) {
      return undefined;
    }
    return this.sessionMap.get(sessionId);
  }
}
