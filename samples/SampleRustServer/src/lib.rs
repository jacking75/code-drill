pub mod logging;
pub mod network;
pub mod packets;

use logging::{ConsoleServerLogger, ServerLogger};
use network::{ClientSession, GameAppServer, ServerConfig};
use packets::{try_parse_frame, PacketProcessor, RoomManager, ROOM_NET_SEND_FUNC};
use std::sync::{Arc, OnceLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    None = 0,
    InitFailed = 1,
}

pub static MAIN_LOGGER: OnceLock<Box<dyn ServerLogger>> = OnceLock::new();

pub struct MainServer {
    app_server: GameAppServer<ClientSession>,
    config: ServerConfig,
    pub room_mgr: RoomManager,
    pub packet_processor: Option<PacketProcessor>,
    logger: Box<dyn ServerLogger>,
}

impl MainServer {
    pub fn new() -> Self {
        Self {
            app_server: GameAppServer::new(),
            config: ServerConfig::default(),
            room_mgr: RoomManager::new(),
            packet_processor: None,
            logger: Box::new(ConsoleServerLogger),
        }
    }

    pub fn create_component(server: &mut Arc<MainServer>) -> ErrorCode {
        if let Some(srv) = Arc::get_mut(server) {
            ClientSession::create_index_pool(srv.config.max_connection_number);
            let _ = ROOM_NET_SEND_FUNC.set(Self::send_static_bridge);
            srv.room_mgr.create_rooms();

            let rooms = srv.room_mgr.get_rooms_list();
            srv.packet_processor = Some(PacketProcessor::create_and_start(
                rooms,
                Box::new(|session_id, payload| Self::send_static_bridge(session_id, payload)),
            ));
            srv.logger.info("create_component - Success");
        }
        ErrorCode::None
    }

    fn send_static_bridge(session_id: &str, payload: &[u8]) -> bool {
        let mut srv = MainServer::new();
        srv.send_data(session_id, payload)
    }

    pub fn on_receive_raw_data(
        &mut self,
        session_id: &str,
        buffer: &[u8],
        offset: usize,
        length: usize,
    ) {
        let slice = &buffer[offset..offset + length];
        let Some(packet) = try_parse_frame(session_id, slice) else {
            self.logger
                .error(&format!("Invalid packet frame from {}", session_id));
            return;
        };

        if let Some(ref processor) = self.packet_processor {
            processor.distribute(packet);
        }
    }

    pub fn send_data(&mut self, session_id: &str, send_data: &[u8]) -> bool {
        let Some(session) = self.app_server.get_session_by_id(session_id) else {
            return false;
        };

        if let Err(err) = session.send(send_data, 0, send_data.len()) {
            // 타임아웃 에러 발생 시 모든 로거 구현체 추적 및 세션 종료
            self.logger.error(err);
            session.send_end_when_sending_timeout();
            session.close();
        }

        true
    }
}
