package network

import (
	"errors"
	"runtime"
	"time"
)

var ErrSendTimedOut = errors.New("send retry timed out")

type ServerConfig struct {
	MaxConnectionNumber int
	SendTimeOutMs       int
}

func DefaultServerConfig() ServerConfig {
	return ServerConfig{
		MaxConnectionNumber: 1000,
		SendTimeOutMs:       5000,
	}
}

type SendRetryPolicy struct {
	deadline time.Time
}

func NewSendRetryPolicy(timeoutMs int) SendRetryPolicy {
	return SendRetryPolicy{
		deadline: time.Now().Add(time.Duration(timeoutMs) * time.Millisecond),
	}
}

func (p *SendRetryPolicy) SpinBeforeRetry(isConnected bool) bool {
	if !isConnected {
		return false
	}
	runtime.Gosched()
	return true
}

func (p *SendRetryPolicy) CheckTimedOut() error {
	if time.Now().After(p.deadline) {
		return ErrSendTimedOut
	}
	return nil
}

type SessionTransport interface {
	TrySendRaw(payload []byte) bool
	DisconnectTransport()
}

type TcpSessionTransport struct{}

func (t *TcpSessionTransport) TrySendRaw(payload []byte) bool {
	if len(payload) == 0 {
		return true
	}
	return t.flushSocketBuffer(payload)
}

func (t *TcpSessionTransport) flushSocketBuffer(payload []byte) bool {
	return payload != nil
}

func (t *TcpSessionTransport) DisconnectTransport() {
	// Close underlying TCP connection
}

type WebSocketSessionTransport struct{}

func (t *WebSocketSessionTransport) TrySendRaw(payload []byte) bool {
	return t.sendWebSocketFrame(payload)
}

func (t *WebSocketSessionTransport) sendWebSocketFrame(payload []byte) bool {
	return len(payload) >= 0
}

func (t *WebSocketSessionTransport) DisconnectTransport() {
	// Send WebSocket close frame
}

type AppSessionBase struct {
	connected bool
	transport SessionTransport
	SessionID string
	Config    ServerConfig
}

func NewAppSessionBase(sessionID string, transport SessionTransport) *AppSessionBase {
	return &AppSessionBase{
		connected: true,
		transport: transport,
		SessionID: sessionID,
		Config:    DefaultServerConfig(),
	}
}

func (s *AppSessionBase) Send(data []byte, offset int, length int) error {
	segment := data[offset : offset+length]
	return s.internalSend(segment)
}

func (s *AppSessionBase) internalSend(segment []byte) error {
	if !s.connected {
		return nil
	}

	if s.internalTrySend(segment) {
		return nil
	}

	retry := NewSendRetryPolicy(s.Config.SendTimeOutMs)
	for retry.SpinBeforeRetry(s.connected) {
		if s.internalTrySend(segment) {
			return nil
		}
		if err := retry.CheckTimedOut(); err != nil {
			return err
		}
	}
	return nil
}

func (s *AppSessionBase) internalTrySend(segment []byte) bool {
	return s.transport.TrySendRaw(segment)
}

func (s *AppSessionBase) SendEndWhenSendingTimeOut() {
	s.connected = false
}

func (s *AppSessionBase) Close() {
	s.connected = false
	s.transport.DisconnectTransport()
}

// ClientSession embeds *AppSessionBase (Go struct embedding promotion).
type ClientSession struct {
	*AppSessionBase
}

func CreateSessionIndexPool(maxConnections int) {
	if maxConnections <= 0 {
		panic("maxConnections must be positive")
	}
}

type GameAppServer[TSession any] struct {
	sessionMap map[string]TSession
}

func NewGameAppServer[TSession any]() *GameAppServer[TSession] {
	return &GameAppServer[TSession]{
		sessionMap: make(map[string]TSession),
	}
}

func (srv *GameAppServer[TSession]) GetSessionByID(sessionID string) (TSession, bool) {
	var zero TSession
	if sessionID == "" {
		return zero, false
	}
	sess, ok := srv.sessionMap[sessionID]
	return sess, ok
}
