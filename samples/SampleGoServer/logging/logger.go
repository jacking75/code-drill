package logging

import (
	"fmt"
	"os"
	"time"
)

type ServerLogger interface {
	Info(message string)
	Error(message string)
}

type ConsoleServerLogger struct{}

func (l *ConsoleServerLogger) Info(message string) {
	l.writeFormatted("INFO", message)
}

func (l *ConsoleServerLogger) Error(message string) {
	l.writeFormatted("ERROR", message)
}

func (l *ConsoleServerLogger) writeFormatted(level string, message string) {
	fmt.Printf("[%s] [%s] %s\n", time.Now().UTC().Format(time.RFC3339), level, message)
}

type FileServerLogger struct {
	logFilePath string
}

func (l *FileServerLogger) Info(message string) {
	l.appendLine("[INFO] " + message)
}

func (l *FileServerLogger) Error(message string) {
	l.appendLine("[ERROR] " + message)
}

func (l *FileServerLogger) appendLine(text string) {
	f, err := os.OpenFile(l.logFilePath, os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o644)
	if err != nil {
		return
	}
	defer f.Close()
	_, _ = f.WriteString(text + "\n")
}
