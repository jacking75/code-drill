use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub max_connection_number: usize,
    pub send_timeout_ms: u64,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            max_connection_number: 1000,
            send_timeout_ms: 5000,
        }
    }
}

pub struct SendRetryPolicy {
    deadline: Instant,
}

impl SendRetryPolicy {
    pub fn new(timeout_ms: u64) -> Self {
        Self {
            deadline: Instant::now() + Duration::from_millis(timeout_ms),
        }
    }

    pub fn spin_before_retry(&self, is_connected: bool) -> bool {
        if !is_connected {
            return false;
        }
        std::hint::spin_loop();
        true
    }

    pub fn check_timed_out(&self) -> Result<(), &'static str> {
        if Instant::now() > self.deadline {
            return Err("send retry timed out");
        }
        Ok(())
    }
}

pub trait SessionTransport: Send + Sync {
    fn try_send_raw(&self, payload: &[u8]) -> bool;
    fn disconnect_transport(&self);
}

pub struct TcpSessionTransport;

impl TcpSessionTransport {
    fn flush_socket_buffer(&self, payload: &[u8]) -> bool {
        !payload.is_empty()
    }
}

impl SessionTransport for TcpSessionTransport {
    fn try_send_raw(&self, payload: &[u8]) -> bool {
        if payload.is_empty() {
            return true;
        }
        self.flush_socket_buffer(payload)
    }

    fn disconnect_transport(&self) {
        // Shutdown underlying TCP stream
    }
}

pub struct WebSocketSessionTransport;

impl WebSocketSessionTransport {
    fn send_websocket_frame(&self, payload: &[u8]) -> bool {
        let _ = payload.len();
        true
    }
}

impl SessionTransport for WebSocketSessionTransport {
    fn try_send_raw(&self, payload: &[u8]) -> bool {
        self.send_websocket_frame(payload)
    }

    fn disconnect_transport(&self) {
        // Send WebSocket close frame
    }
}

pub struct AppSessionBase {
    connected: bool,
    transport: Box<dyn SessionTransport>,
    pub session_id: String,
    pub config: ServerConfig,
}

impl AppSessionBase {
    pub fn new(session_id: String, transport: Box<dyn SessionTransport>) -> Self {
        Self {
            connected: true,
            transport,
            session_id,
            config: ServerConfig::default(),
        }
    }

    pub fn send(&mut self, data: &[u8], offset: usize, length: usize) -> Result<(), &'static str> {
        let segment = &data[offset..offset + length];
        self.internal_send(segment)
    }

    fn internal_send(&mut self, segment: &[u8]) -> Result<(), &'static str> {
        if !self.connected {
            return Ok(());
        }

        if self.internal_try_send(segment) {
            return Ok(());
        }

        let retry = SendRetryPolicy::new(self.config.send_timeout_ms);
        while retry.spin_before_retry(self.connected) {
            if self.internal_try_send(segment) {
                return Ok(());
            }
            retry.check_timed_out()?;
        }

        Ok(())
    }

    fn internal_try_send(&self, segment: &[u8]) -> bool {
        self.transport.try_send_raw(segment)
    }

    pub fn send_end_when_sending_timeout(&mut self) {
        self.connected = false;
    }

    pub fn close(&mut self) {
        self.connected = false;
        self.transport.disconnect_transport();
    }
}

pub struct ClientSession {
    base: AppSessionBase,
}

impl ClientSession {
    pub fn new(session_id: String, transport: Box<dyn SessionTransport>) -> Self {
        Self {
            base: AppSessionBase::new(session_id, transport),
        }
    }

    pub fn create_index_pool(max_connections: usize) {
        assert!(max_connections > 0, "max_connections must be positive");
    }
}

impl Deref for ClientSession {
    type Target = AppSessionBase;

    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl DerefMut for ClientSession {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}

pub struct GameAppServer<TSession> {
    sessions: HashMap<String, TSession>,
}

impl<TSession> GameAppServer<TSession> {
    pub fn new() -> Self {
        Self {
            sessions: HashMap::new(),
        }
    }

    pub fn get_session_by_id(&mut self, session_id: &str) -> Option<&mut TSession> {
        if session_id.is_empty() {
            return None;
        }
        self.sessions.get_mut(session_id)
    }
}
