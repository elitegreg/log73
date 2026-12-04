use std::fs::OpenOptions;

use tracing_subscriber::field::RecordFields;
use tracing_subscriber::fmt::format::{DefaultFields, FormatFields, Writer};
use tracing_subscriber::{EnvFilter, fmt, prelude::*};

use crate::Cli;

pub(crate) const MAX_DEBUG_PAYLOAD_LOG_LENGTH: usize = 4096;
pub(crate) const MAX_DEBUG_LOG_STRING_LENGTH: usize = 256;

// The formatter type keys tracing's cached span fields. Give the file layer
// its own type so it cannot reuse the console's ANSI-formatted fields.
#[derive(Default)]
struct FileFields(DefaultFields);

impl<'writer> FormatFields<'writer> for FileFields {
    fn format_fields<R: RecordFields>(
        &self,
        writer: Writer<'writer>,
        fields: R,
    ) -> std::fmt::Result {
        self.0.format_fields(writer, fields)
    }
}

pub(crate) fn init_tracing(
    cli: &Cli,
) -> std::io::Result<Vec<tracing_appender::non_blocking::WorkerGuard>> {
    let filter = EnvFilter::try_new(&cli.log_level).unwrap_or_else(|_| EnvFilter::new("info"));
    let (stdout_writer, stdout_guard) = tracing_appender::non_blocking(std::io::stdout());
    let stdout_layer = fmt::layer().with_writer(stdout_writer);

    if let Some(path) = &cli.log_file {
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        let (writer, guard) = tracing_appender::non_blocking(file);
        let file_layer = fmt::layer()
            .fmt_fields(FileFields::default())
            .with_writer(writer)
            .with_ansi(false);

        tracing_subscriber::registry()
            .with(filter)
            .with(stdout_layer)
            .with(file_layer)
            .init();

        return Ok(vec![stdout_guard, guard]);
    }

    tracing_subscriber::registry()
        .with(filter)
        .with(stdout_layer)
        .init();

    Ok(vec![stdout_guard])
}

pub(crate) fn debug_payload_log<T: serde::Serialize>(value: &T) -> String {
    let mut json = match serde_json::to_value(value) {
        Ok(json) => json,
        Err(error) => return format!("<unable to serialize json: {error}>"),
    };
    sanitize_debug_payload_value(None, &mut json);

    let serialized = serde_json::to_string(&json)
        .unwrap_or_else(|error| format!("<unable to serialize json: {error}>"));
    truncate_debug_log_text(&serialized, MAX_DEBUG_PAYLOAD_LOG_LENGTH)
}

fn sanitize_debug_payload_value(key: Option<&str>, value: &mut serde_json::Value) {
    if let Some(key) = key {
        if should_fully_redact_debug_field(key) {
            *value = serde_json::Value::String(redacted_debug_value_summary(value));
            return;
        }
        if should_redact_debug_string_field(key) {
            *value = serde_json::Value::String("<redacted>".to_string());
            return;
        }
    }

    match value {
        serde_json::Value::Object(map) => {
            for (child_key, child_value) in map.iter_mut() {
                sanitize_debug_payload_value(Some(child_key), child_value);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items.iter_mut() {
                sanitize_debug_payload_value(None, item);
            }
        }
        serde_json::Value::String(text) => {
            if text.chars().count() > MAX_DEBUG_LOG_STRING_LENGTH {
                *text = format!("<string length={}>", text.chars().count());
            }
        }
        serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {}
    }
}

fn should_fully_redact_debug_field(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "adif"
            | "contest_params"
            | "cw_messages"
            | "digital_messages"
            | "voice_messages"
            | "dxcluster_commands"
    )
}

fn should_redact_debug_string_field(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "call"
            | "station_callsign"
            | "dxcluster_callsign"
            | "tcp_host"
            | "dxcluster_host"
            | "serial_port"
            | "winkeyer_serial_port"
            | "cw_serial_port"
            | "sessionid"
            | "session_id"
            // Hide credential contents and lengths, including structured values.
            | "password"
            | "passwd"
            | "password_hash"
            | "login_password"
            | "login_password_change"
            | "login_password_confirm"
    )
}

fn redacted_debug_value_summary(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => {
            format!("<redacted string length={}>", text.chars().count())
        }
        serde_json::Value::Array(items) => format!("<redacted array length={}>", items.len()),
        serde_json::Value::Object(map) => format!("<redacted object keys={}>", map.len()),
        serde_json::Value::Null => "<redacted null>".to_string(),
        serde_json::Value::Bool(_) => "<redacted bool>".to_string(),
        serde_json::Value::Number(_) => "<redacted number>".to_string(),
    }
}

fn truncate_debug_log_text(text: &str, max_len: usize) -> String {
    if text.chars().count() <= max_len {
        return text.to_string();
    }

    let suffix = format!("…<truncated total_chars={}>", text.chars().count());
    let keep_len = max_len.saturating_sub(suffix.chars().count());
    let prefix = text.chars().take(keep_len).collect::<String>();
    format!("{prefix}{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{self, Write};
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct LogBuffer(Arc<Mutex<Vec<u8>>>);

    impl Write for LogBuffer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn file_logs_keep_span_fields_without_console_ansi() {
        let console = LogBuffer::default();
        let file = LogBuffer::default();
        let subscriber = tracing_subscriber::registry()
            .with(fmt::layer().with_ansi(true).with_writer({
                let console = console.clone();
                move || console.clone()
            }))
            .with(
                fmt::layer()
                    .fmt_fields(FileFields::default())
                    .with_ansi(false)
                    .with_writer({
                        let file = file.clone();
                        move || file.clone()
                    }),
            );

        tracing::subscriber::with_default(subscriber, || {
            let span = tracing::info_span!("http_request", method = "GET");
            let _entered = span.enter();
            tracing::info!("request completed");
        });

        assert!(console.0.lock().unwrap().contains(&0x1b));
        let file = String::from_utf8(file.0.lock().unwrap().clone()).unwrap();
        assert!(file.contains("http_request{method=\"GET\"}:"));
        assert!(file.contains("request completed"));
        assert!(!file.contains('\x1b'));
    }

    #[test]
    fn debug_payload_log_redacts_sensitive_fields() {
        let payload = json!({
            "station_callsign": "N0CALL",
            "contest_params": { "State": "SC" },
            "cw_messages": "F1 CQ TEST",
            "digital_messages": "F1 CQ DIGITAL SECRET",
            "voice_messages": "F1 CQ,operator1/cq.wav",
            "dxcluster_commands": "set/whatever",
            "tcp_host": "127.0.0.1",
            "serial_port": "/dev/ttyUSB0",
            "call": "K1ABC",
            "sessionId": "origin-session",
            "name": "Local radio"
        });

        let logged = debug_payload_log(&payload);

        assert!(logged.contains("\"station_callsign\":\"<redacted>\""));
        assert!(logged.contains("\"contest_params\":\"<redacted object keys=1>\""));
        assert!(logged.contains("\"cw_messages\":\"<redacted string length=10>\""));
        assert!(logged.contains("\"digital_messages\":\"<redacted string length="));
        assert!(logged.contains("\"voice_messages\":\"<redacted string length="));
        assert!(logged.contains("\"dxcluster_commands\":\"<redacted string length=12>\""));
        assert!(logged.contains("\"tcp_host\":\"<redacted>\""));
        assert!(logged.contains("\"serial_port\":\"<redacted>\""));
        assert!(logged.contains("\"call\":\"<redacted>\""));
        assert!(logged.contains("\"sessionId\":\"<redacted>\""));
        assert!(logged.contains("\"name\":\"Local radio\""));
        assert!(!logged.contains("N0CALL"));
        assert!(!logged.contains("SC"));
        assert!(!logged.contains("operator1/cq.wav"));
        assert!(!logged.contains("127.0.0.1"));
        assert!(!logged.contains("/dev/ttyUSB0"));
        assert!(!logged.contains("K1ABC"));
        assert!(!logged.contains("F1 CQ DIGITAL SECRET"));
    }

    #[test]
    fn debug_payload_log_redacts_nested_credentials_and_messages() {
        let payload = json!({
            "login_password_change": "new-password-secret",
            "login_password_confirm": "confirm-password-secret",
            "auth": {
                "LOGIN_PASSWORD": { "Set": "stored-hash-secret" },
                "Password_Hash": "argon2-hash-secret"
            },
            "attempts": [
                { "password": "attempt-password-secret" },
                { "PASSWD": ["array-password-secret"] },
                { "DiGiTaL_MeSsAgEs": "nested-digital-secret" }
            ],
            "name": "Local radio",
            "iaru_region": 2,
            "disable_login": false,
            "tcp_port": 4532
        });

        let logged = debug_payload_log(&payload);
        let sanitized: serde_json::Value = serde_json::from_str(&logged).unwrap();

        for value in [
            &sanitized["login_password_change"],
            &sanitized["login_password_confirm"],
            &sanitized["auth"]["LOGIN_PASSWORD"],
            &sanitized["auth"]["Password_Hash"],
            &sanitized["attempts"][0]["password"],
            &sanitized["attempts"][1]["PASSWD"],
        ] {
            assert_eq!(value, "<redacted>");
        }
        assert!(
            sanitized["attempts"][2]["DiGiTaL_MeSsAgEs"]
                .as_str()
                .unwrap()
                .starts_with("<redacted string length=")
        );
        assert_eq!(sanitized["name"], "Local radio");
        assert_eq!(sanitized["iaru_region"], 2);
        assert_eq!(sanitized["disable_login"], false);
        assert_eq!(sanitized["tcp_port"], 4532);

        for secret in [
            "new-password-secret",
            "confirm-password-secret",
            "stored-hash-secret",
            "argon2-hash-secret",
            "attempt-password-secret",
            "array-password-secret",
            "nested-digital-secret",
        ] {
            assert!(!logged.contains(secret), "sensitive value leaked");
        }
    }

    #[test]
    fn debug_payload_log_truncates_large_output() {
        let payload = json!({
            "notes": "x".repeat(MAX_DEBUG_PAYLOAD_LOG_LENGTH * 2),
            "other": vec!["value"; MAX_DEBUG_PAYLOAD_LOG_LENGTH]
        });

        let logged = debug_payload_log(&payload);

        assert!(logged.contains("<string length="));
        assert!(logged.contains("<truncated total_chars="));
        assert!(logged.chars().count() <= MAX_DEBUG_PAYLOAD_LOG_LENGTH);
    }

    #[test]
    fn debug_payload_log_truncates_multibyte_output_within_bounds() {
        // Individual strings stay below the per-string limit, exercising total truncation.
        let payload = json!({ "notes": vec!["📻".repeat(100); 100] });

        let logged = debug_payload_log(&payload);

        assert!(logged.contains('📻'));
        assert!(logged.contains("<truncated total_chars="));
        assert!(logged.chars().count() <= MAX_DEBUG_PAYLOAD_LOG_LENGTH);
    }
}
