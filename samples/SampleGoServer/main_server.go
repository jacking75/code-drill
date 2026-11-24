package samplegoserver

import (
	"samplegoserver/logging"
	"samplegoserver/network"
	"samplegoserver/packets"
)

type ErrorCode int

const (
	ErrorCodeNone ErrorCode = iota
	ErrorCodeInitFailed
)

var MainLogger logging.ServerLogger = &logging.ConsoleServerLogger{}

type MainServer struct {
	*network.GameAppServer[*network.ClientSession]
	config              network.ServerConfig
	RoomMgr             *packets.RoomManager
	MainPacketProcessor *packets.PacketProcessor
}

func NewMainServer() *MainServer {
	return &MainServer{
		GameAppServer:       network.NewGameAppServer[*network.ClientSession](),
		config:              network.DefaultServerConfig(),
		RoomMgr:             &packets.RoomManager{},
		MainPacketProcessor: packets.NewPacketProcessor(),
	}
}

func (s *MainServer) CreateComponent() ErrorCode {
	network.CreateSessionIndexPool(s.config.MaxConnectionNumber)

	packets.RoomNetSendFunc = s.SendData
	s.RoomMgr.CreateRooms()

	s.MainPacketProcessor = packets.NewPacketProcessor()
	s.MainPacketProcessor.CreateAndStart(s.RoomMgr.GetRoomsList(), s.SendData)

	MainLogger.Info("CreateComponent - Success")
	return ErrorCodeNone
}

func (s *MainServer) OnReceiveRawData(sessionID string, buffer []byte, offset int, length int) {
	slice := buffer[offset : offset+length]
	packet, ok := packets.TryParseFrame(sessionID, slice)
	if !ok || packet == nil {
		MainLogger.Error("Invalid packet frame from " + sessionID)
		return
	}

	s.MainPacketProcessor.Distribute(*packet)
}

func (s *MainServer) SendData(sessionID string, sendData []byte) bool {
	session, ok := s.GetSessionByID(sessionID)
	if !ok || session == nil {
		return false
	}

	if err := session.Send(sendData, 0, len(sendData)); err != nil {
		// 타임아웃 에러 발생 시 로깅 후 세션 종료
		MainLogger.Error(err.Error())
		session.SendEndWhenSendingTimeOut()
		session.Close()
	}

	return true
}
