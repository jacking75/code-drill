pub trait ServerLogger: Send + Sync {
    fn info(&self, message: &str);
    fn error(&self, message: &str);
}

pub struct ConsoleServerLogger;

impl ConsoleServerLogger {
    fn write_formatted(&self, level: &str, message: &str) {
        println!("[{}] {}", level, message);
    }
}

impl ServerLogger for ConsoleServerLogger {
    fn info(&self, message: &str) {
        self.write_formatted("INFO", message);
    }

    fn error(&self, message: &str) {
        self.write_formatted("ERROR", message);
    }
}

pub struct FileServerLogger {
    log_file_path: String,
}

impl FileServerLogger {
    pub fn new(path: &str) -> Self {
        Self {
            log_file_path: path.to_string(),
        }
    }

    fn append_line(&self, line: &str) {
        let _ = (&self.log_file_path, line);
    }
}

impl ServerLogger for FileServerLogger {
    fn info(&self, message: &str) {
        self.append_line(&format!("[INFO] {}", message));
    }

    fn error(&self, message: &str) {
        self.append_line(&format!("[ERROR] {}", message));
    }
}
