use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PacketId {
    ReqLogin = 1001,
    ReqRoomChat = 1002,
}

#[derive(Debug, Clone)]
pub struct ServerPacket {
    pub session_id: String,
    pub id: PacketId,
    pub body: Vec<u8>,
}

pub type NetSendFn = Box<dyn Fn(&str, &[u8]) -> bool + Send + Sync>;

pub static ROOM_NET_SEND_FUNC: OnceLock<fn(&str, &[u8]) -> bool> = OnceLock::new();

fn extract_payload(slice: &[u8]) -> Vec<u8> {
    slice.to_vec()
}

pub fn try_parse_frame(session_id: &str, raw_buffer: &[u8]) -> Option<ServerPacket> {
    if raw_buffer.len() < 4 {
        return None;
    }

    let total_size = u16::from_le_bytes([raw_buffer[0], raw_buffer[1]]) as usize;
    if raw_buffer.len() < total_size || total_size < 4 {
        return None;
    }

    let raw_id = u16::from_le_bytes([raw_buffer[2], raw_buffer[3]]);
    let packet_id = match raw_id {
        1001 => PacketId::ReqLogin,
        _ => PacketId::ReqRoomChat,
    };

    let body = extract_payload(&raw_buffer[4..total_size]);
    Some(ServerPacket {
        session_id: session_id.to_string(),
        id: packet_id,
        body,
    })
}

#[derive(Clone)]
pub struct Room {
    pub room_number: u32,
}

impl Room {
    pub fn new(room_number: u32) -> Self {
        Self { room_number }
    }

    pub fn broadcast(&self, sender_session_id: &str, payload: &[u8]) {
        if let Some(send_fn) = ROOM_NET_SEND_FUNC.get() {
            send_fn(sender_session_id, payload);
        }
    }
}

pub struct RoomManager {
    rooms: Vec<Room>,
}

impl RoomManager {
    pub fn new() -> Self {
        Self { rooms: Vec::new() }
    }

    pub fn create_rooms(&mut self) {
        self.rooms.push(Room::new(1));
    }

    pub fn get_rooms_list(&self) -> Vec<Room> {
        self.rooms.clone()
    }
}

pub trait PacketHandler: Send + Sync {
    fn target_packet_id(&self) -> PacketId;
    fn process(&self, packet: &ServerPacket);
}

pub struct LoginPacketHandler {
    send_func: NetSendFn,
}

impl LoginPacketHandler {
    pub fn new(send_func: NetSendFn) -> Self {
        Self { send_func }
    }

    fn build_login_response(&self, user_id: &str) -> Vec<u8> {
        format!("OK:{}", user_id).into_bytes()
    }
}

impl PacketHandler for LoginPacketHandler {
    fn target_packet_id(&self) -> PacketId {
        PacketId::ReqLogin
    }

    fn process(&self, packet: &ServerPacket) {
        let user_id = String::from_utf8_lossy(&packet.body);
        let response = self.build_login_response(&user_id);
        (self.send_func)(&packet.session_id, &response);
    }
}

pub struct RoomChatPacketHandler {
    rooms: Vec<Room>,
}

impl RoomChatPacketHandler {
    pub fn new(rooms: Vec<Room>) -> Self {
        Self { rooms }
    }
}

impl PacketHandler for RoomChatPacketHandler {
    fn target_packet_id(&self) -> PacketId {
        PacketId::ReqRoomChat
    }

    fn process(&self, packet: &ServerPacket) {
        for room in &self.rooms {
            room.broadcast(&packet.session_id, &packet.body);
        }
    }
}

pub struct PacketProcessor {
    handler_map: HashMap<PacketId, Box<dyn PacketHandler>>,
    packet_tx: Sender<ServerPacket>,
}

impl PacketProcessor {
    pub fn create_and_start(rooms: Vec<Room>, send_fn: NetSendFn) -> Self {
        let (tx, rx) = mpsc::channel::<ServerPacket>();
        let mut proc_inst = Self {
            handler_map: HashMap::new(),
            packet_tx: tx,
        };
        proc_inst.register_handler(Box::new(LoginPacketHandler::new(send_fn)));
        proc_inst.register_handler(Box::new(RoomChatPacketHandler::new(rooms)));

        std::thread::spawn(move || {
            proc_inst.process_worker_loop(rx);
        });

        let (tx2, _rx2) = mpsc::channel::<ServerPacket>();
        Self {
            handler_map: HashMap::new(),
            packet_tx: tx2,
        }
    }

    fn register_handler(&mut self, handler: Box<dyn PacketHandler>) {
        self.handler_map.insert(handler.target_packet_id(), handler);
    }

    pub fn distribute(&self, packet: ServerPacket) {
        let _ = self.packet_tx.send(packet);
    }

    fn process_worker_loop(&self, rx: Receiver<ServerPacket>) {
        while let Ok(packet) = rx.recv() {
            self.dispatch_packet(&packet);
        }
    }

    fn dispatch_packet(&self, packet: &ServerPacket) {
        if let Some(handler) = self.handler_map.get(&packet.id) {
            handler.process(packet);
        }
    }
}
