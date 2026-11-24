namespace SampleGameServer.Logging;

public interface IServerLogger
{
    void Info(string message);
    void Error(string message);
}

public class ConsoleServerLogger : IServerLogger
{
    public void Info(string message)
    {
        WriteFormatted("INFO", message);
    }

    public void Error(string message)
    {
        WriteFormatted("ERROR", message);
    }

    private void WriteFormatted(string level, string message)
    {
        Console.WriteLine($"[{DateTime.UtcNow:O}] [{level}] {message}");
    }
}

public class FileServerLogger : IServerLogger
{
    private readonly string _logFilePath = "server.log";

    public void Info(string message)
    {
        AppendLine($"[INFO] {message}");
    }

    public void Error(string message)
    {
        AppendLine($"[ERROR] {message}");
    }

    private void AppendLine(string text)
    {
        File.AppendAllText(_logFilePath, text + Environment.NewLine);
    }
}
