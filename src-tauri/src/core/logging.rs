use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::Local;

const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024; // 2 MB

/// 解析 LiteKit 日志目录（优先 `%LOCALAPPDATA%\com.litekit.toolbox\logs`）。
pub fn resolve_logs_dir() -> PathBuf {
    #[cfg(windows)]
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        let trimmed = local_app_data.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed)
                .join("com.litekit.toolbox")
                .join("logs");
        }
    }
    std::env::temp_dir().join("litekit-logs")
}

/// 当主日志文件超过上限时自动轮转为 `.log.old`（最多保留两份，控制磁盘占用）。
pub fn rotate_log_if_needed(log_path: &Path, max_bytes: u64) {
    if let Ok(meta) = fs::metadata(log_path) {
        if meta.len() >= max_bytes {
            let old_path = log_path.with_extension("log.old");
            let _ = fs::remove_file(&old_path);
            let _ = fs::rename(log_path, &old_path);
        }
    }
}

struct SharedFileWriter {
    path: PathBuf,
    file: Mutex<Option<File>>,
}

impl SharedFileWriter {
    fn open(path: PathBuf) -> Self {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        rotate_log_if_needed(&path, MAX_LOG_BYTES);
        let file = OpenOptions::new().create(true).append(true).open(&path).ok();
        Self {
            path,
            file: Mutex::new(file),
        }
    }

    fn write_bytes(&self, buf: &[u8]) {
        if let Ok(mut guard) = self.file.lock() {
            let need_rotate = guard
                .as_ref()
                .and_then(|f| f.metadata().ok())
                .map(|m| m.len() >= MAX_LOG_BYTES)
                .unwrap_or(false);
            if need_rotate {
                *guard = None;
                rotate_log_if_needed(&self.path, MAX_LOG_BYTES);
                *guard = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&self.path)
                    .ok();
            }
            if let Some(ref mut f) = *guard {
                let _ = f.write_all(buf);
                let _ = f.flush();
            }
        }
        #[cfg(debug_assertions)]
        {
            let _ = io::stderr().write_all(buf);
        }
    }
}

#[derive(Clone)]
struct LogMakeWriter {
    inner: Arc<SharedFileWriter>,
}

struct LogWriterGuard {
    inner: Arc<SharedFileWriter>,
}

impl Write for LogWriterGuard {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write_bytes(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogMakeWriter {
    type Writer = LogWriterGuard;

    fn make_writer(&'a self) -> Self::Writer {
        LogWriterGuard {
            inner: self.inner.clone(),
        }
    }
}

/// 初始化轮转文件日志与全局 panic 崩溃落盘钩子（Release 无控制台时亦可完整排查问题）。
pub fn init_logging_and_panic_hook() {
    let logs_dir = resolve_logs_dir();
    let _ = fs::create_dir_all(&logs_dir);

    let log_path = logs_dir.join("litekit.log");
    let make_writer = LogMakeWriter {
        inner: Arc::new(SharedFileWriter::open(log_path)),
    };

    let _ = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(make_writer)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "litekit_lib=info,warn".into()),
        )
        .try_init();

    let crash_path = logs_dir.join("crash.log");
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        rotate_log_if_needed(&crash_path, MAX_LOG_BYTES);
        let ts = Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("unnamed");
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".into());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".into()
        };

        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&crash_path)
        {
            let _ = writeln!(
                f,
                "[{ts}] PANIC in thread '{thread_name}' at {location}: {payload}"
            );
            let _ = f.flush();
        }
        prev_hook(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_log_file_when_exceeding_threshold() {
        let dir = std::env::temp_dir().join(format!(
            "litekit_log_rotate_test_{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        let log_path = dir.join("test.log");
        let old_path = dir.join("test.log.old");
        let _ = fs::remove_file(&log_path);
        let _ = fs::remove_file(&old_path);

        fs::write(&log_path, vec![b'a'; 128]).unwrap();
        rotate_log_if_needed(&log_path, 64);

        assert!(!log_path.exists());
        assert!(old_path.exists());
        assert_eq!(fs::metadata(&old_path).unwrap().len(), 128);

        let _ = fs::remove_dir_all(&dir);
    }
}
