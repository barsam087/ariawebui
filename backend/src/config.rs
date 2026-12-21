use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Config {
    pub app_port: u16,
    pub config_dir: PathBuf,
    pub download_dir: PathBuf,
    pub static_dir: PathBuf,
    pub max_concurrent: u32,
    pub app_password: Option<String>,
    pub rpc_port: u16,
    pub rpc_secret: Option<String>,
    pub cookie_secure: bool,
    pub poll_interval_ms: u64,
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

impl Config {
    pub fn from_env() -> Self {
        let max_concurrent = env_nonempty("MAX_CONCURRENT_DOWNLOADS")
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|v| (1..=64).contains(v))
            .unwrap_or(3);
        Self {
            app_port: env_nonempty("APP_PORT")
                .and_then(|v| v.parse().ok())
                .unwrap_or(8080),
            config_dir: PathBuf::from(env_nonempty("CONFIG_DIR").unwrap_or("/config".into())),
            download_dir: PathBuf::from(
                env_nonempty("DOWNLOAD_DIR").unwrap_or("/downloads".into()),
            ),
            static_dir: PathBuf::from(env_nonempty("STATIC_DIR").unwrap_or("/app/static".into())),
            max_concurrent,
            app_password: env_nonempty("APP_PASSWORD"),
            rpc_port: env_nonempty("ARIA2_RPC_PORT")
                .and_then(|v| v.parse().ok())
                .unwrap_or(6800),
            rpc_secret: env_nonempty("ARIA2_RPC_SECRET"),
            cookie_secure: env_nonempty("APP_COOKIE_SECURE")
                .is_some_and(|v| v == "1" || v == "true"),
            poll_interval_ms: 1000,
        }
    }

    /// Configuration used by tests: all paths are caller-provided, no env lookups.
    pub fn for_test(config_dir: PathBuf, download_dir: PathBuf, rpc_port: u16) -> Self {
        Self {
            app_port: 0,
            config_dir,
            download_dir,
            static_dir: PathBuf::from("/nonexistent-static"),
            max_concurrent: 3,
            app_password: None,
            rpc_port,
            rpc_secret: Some("test-secret".into()),
            cookie_secure: false,
            poll_interval_ms: 50,
        }
    }

    pub fn uploads_dir(&self) -> PathBuf {
        self.config_dir.join("uploads")
    }

    pub fn db_path(&self) -> PathBuf {
        self.config_dir.join("app.db")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_config_for_test_is_sane() {
        let c = Config::for_test(PathBuf::from("/tmp/c"), PathBuf::from("/tmp/d"), 1234);
        assert_eq!(c.max_concurrent, 3);
        assert_eq!(c.rpc_port, 1234);
        assert_eq!(c.db_path(), PathBuf::from("/tmp/c/app.db"));
        assert_eq!(c.uploads_dir(), PathBuf::from("/tmp/c/uploads"));
        assert!(!c.cookie_secure);
    }
}
