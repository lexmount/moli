pub(crate) const DEFAULT_SCREENCAST_INTERVAL_MS: u32 = 1000;
pub(crate) const DEFAULT_TIMEOUT_SECS: u32 = 10;

/// The serve page-load deadline. Zero disables the server-side deadline.
pub(crate) fn navigation_load_timeout(timeout_secs: u32) -> Option<std::time::Duration> {
    (timeout_secs > 0).then(|| std::time::Duration::from_secs(u64::from(timeout_secs)))
}

/// Network and connection settings for the automation protocol server.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub timeout_secs: u32,
    /// Additional allowed origins, one per entry; `*` allows all origins.
    /// Requests without Origin and requests from the bound server's own HTTP
    /// origin are allowed by default. Other origins require this allowlist.
    pub remote_allow_origins: Vec<String>,
    /// Allow CDP clients to read the process command line.
    pub enable_automation: bool,
    /// Base screencast interval in milliseconds; must be positive.
    pub screencast_interval_ms: u32,
}

impl ServerConfig {
    pub fn bind_target(&self) -> (&str, u16) {
        (&self.host, self.port)
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_owned(),
            port: 9222,
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            remote_allow_origins: Vec::new(),
            enable_automation: false,
            screencast_interval_ms: DEFAULT_SCREENCAST_INTERVAL_MS,
        }
    }
}
