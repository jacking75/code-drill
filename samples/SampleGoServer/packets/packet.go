package packets

import (
	"encoding/binary"
)

type PacketID uint16

const (
	PacketReqLogin PacketID = 1001 + iota
	PacketReqRoomChat
)

type ServerPacket struct {
	SessionID string
	ID        PacketID
	Body      []byte
}

func TryParseFrame(sessionID string, rawBuffer []byte) (*ServerPacket, bool) {
	if len(rawBuffer) < 4 {
		return nil, false
	}

	totalSize := int(binary.LittleEndian.Uint16(rawBuffer[:2]))
	if len(rawBuffer) < totalSize || totalSize < 4 {
		return nil, false
	}

	packetID := PacketID(binary.LittleEndian.Uint16(rawBuffer[2:4]))
	body := extractPayload(rawBuffer[4:totalSize])
	return &ServerPacket{
		SessionID: sessionID,
		ID:        packetID,
		Body:      body,
	}, true
}

func extractPayload(slice []byte) []byte {
	copied := make([]byte, len(slice))
	copy(copied, slice)
	return copied
}

var RoomNetSendFunc func(sessionID string, payload []byte) bool

type Room struct {
	RoomNumber int
}

func (r *Room) Broadcast(senderSessionID string, payload []byte) {
	if RoomNetSendFunc != nil {
		RoomNetSendFunc(senderSessionID, payload)
	}
}

type RoomManager struct {
	rooms []*Room
}

func (rm *RoomManager) CreateRooms() {
	rm.rooms = append(rm.rooms, &Room{RoomNumber: 1})
}

func (rm *RoomManager) GetRoomsList() []*Room {
	return rm.rooms
}

type PacketHandler interface {
	TargetPacketID() PacketID
	Process(packet ServerPacket)
}

type LoginPacketHandler struct {
	sendFunc func(sessionID string, payload []byte) bool
}

func NewLoginPacketHandler(sendFn func(sessionID string, payload []byte) bool) *LoginPacketHandler {
	return &LoginPacketHandler{
		sendFunc: sendFn,
	}
}

func (h *LoginPacketHandler) TargetPacketID() PacketID {
	return PacketReqLogin
}

func (h *LoginPacketHandler) Process(packet ServerPacket) {
	userID := string(packet.Body)
	resp := h.buildLoginResponse(userID)
	h.sendFunc(packet.SessionID, resp)
}

func (h *LoginPacketHandler) buildLoginResponse(userID string) []byte {
	return []byte("OK:" + userID)
}

type RoomChatPacketHandler struct {
	rooms []*Room
}

func NewRoomChatPacketHandler(rooms []*Room) *RoomChatPacketHandler {
	return &RoomChatPacketHandler{
		rooms: rooms,
	}
}

func (h *RoomChatPacketHandler) TargetPacketID() PacketID {
	return PacketReqRoomChat
}

func (h *RoomChatPacketHandler) Process(packet ServerPacket) {
	if len(h.rooms) == 0 {
		return
	}
	h.rooms[0].Broadcast(packet.SessionID, packet.Body)
}

type PacketProcessor struct {
	handlerMap map[PacketID]PacketHandler
	packetCh   chan ServerPacket
}

func NewPacketProcessor() *PacketProcessor {
	return &PacketProcessor{
		handlerMap: make(map[PacketID]PacketHandler),
		packetCh:   make(chan ServerPacket, 256),
	}
}

func (p *PacketProcessor) CreateAndStart(rooms []*Room, sendFn func(string, []byte) bool) {
	p.registerHandler(NewLoginPacketHandler(sendFn))
	p.registerHandler(NewRoomChatPacketHandler(rooms))
	go p.processWorkerLoop()
}

func (p *PacketProcessor) registerHandler(handler PacketHandler) {
	p.handlerMap[handler.TargetPacketID()] = handler
}

func (p *PacketProcessor) Distribute(packet ServerPacket) {
	p.packetCh <- packet
}

func (p *PacketProcessor) processWorkerLoop() {
	for packet := range p.packetCh {
		p.dispatchPacket(packet)
	}
}

func (p *PacketProcessor) dispatchPacket(packet ServerPacket) {
	if handler, ok := p.handlerMap[packet.ID]; ok {
		handler.Process(packet)
	}
}
