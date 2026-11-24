export interface IServerLogger {
  info(message: string): void;
  error(message: string): void;
}

export class ConsoleServerLogger implements IServerLogger {
  public info(message: string): void {
    this.writeFormatted('INFO', message);
  }

  public error(message: string): void {
    this.writeFormatted('ERROR', message);
  }

  private writeFormatted(level: string, message: string): void {
    console.log(`[${new Date().toISOString()}] [${level}] ${message}`);
  }
}

/**
 * Object-literal concrete implementation of IServerLogger (idiomatic functional TypeScript style).
 */
export const fileServerLogger: IServerLogger = {
  info(message: string): void {
    appendLogLine(`[INFO] ${message}`);
  },
  error: (message: string): void => {
    appendLogLine(`[ERROR] ${message}`);
  },
};

function appendLogLine(line: string): void {
  void line;
}

/**
 * Structural-typing concrete logger (no explicit `implements IServerLogger`, matched by TS type compatibility!).
 */
export class JsonAuditLogger {
  public info(message: string): void {
    this.emitStructured('info', message);
  }

  public error(message: string): void {
    this.emitStructured('error', message);
  }

  private emitStructured(level: string, msg: string): void {
    JSON.stringify({ level, msg });
  }
}
