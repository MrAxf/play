//! Mensajes JSON-RPC 2.0 y su codificación en una línea.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::MAX_LINE;

/// Códigos de error. Los negativos altos son los estándar de JSON-RPC; los `-320xx` son propios.
pub mod error_codes {
    pub const PARSE_ERROR: i64 = -32700;
    pub const INVALID_REQUEST: i64 = -32600;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const INTERNAL_ERROR: i64 = -32603;
    /// El plugin no implementa ese método.
    pub const NOT_SUPPORTED: i64 = -32001;
    /// La operación se canceló (`cancel`).
    pub const CANCELLED: i64 = -32002;
    /// Falta una dependencia externa (un programa, una clave…).
    pub const MISSING_DEPENDENCY: i64 = -32003;
}

/// Error de una petición.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    pub fn not_supported(method: &str) -> Self {
        Self::new(
            error_codes::NOT_SUPPORTED,
            format!("método no soportado: {method}"),
        )
    }

    pub fn method_not_found(method: &str) -> Self {
        Self::new(
            error_codes::METHOD_NOT_FOUND,
            format!("método desconocido: {method}"),
        )
    }

    pub fn invalid_params(msg: impl fmt::Display) -> Self {
        Self::new(
            error_codes::INVALID_PARAMS,
            format!("parámetros no válidos: {msg}"),
        )
    }

    pub fn internal(msg: impl Into<String>) -> Self {
        Self::new(error_codes::INTERNAL_ERROR, msg)
    }

    pub fn cancelled() -> Self {
        Self::new(error_codes::CANCELLED, "cancelado")
    }

    pub fn missing_dependency(msg: impl Into<String>) -> Self {
        Self::new(error_codes::MISSING_DEPENDENCY, msg)
    }
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

impl std::error::Error for RpcError {}

/// Un mensaje del protocolo.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Request {
        id: u64,
        method: String,
        params: Value,
    },
    Response {
        id: u64,
        result: Result<Value, RpcError>,
    },
    Notification {
        method: String,
        params: Value,
    },
}

impl Message {
    pub fn request(id: u64, method: &str, params: impl Serialize) -> Self {
        Message::Request {
            id,
            method: method.into(),
            params: to_value(params),
        }
    }

    pub fn notification(method: &str, params: impl Serialize) -> Self {
        Message::Notification {
            method: method.into(),
            params: to_value(params),
        }
    }

    pub fn response(id: u64, result: Result<Value, RpcError>) -> Self {
        Message::Response { id, result }
    }
}

fn to_value(v: impl Serialize) -> Value {
    // Los tipos del protocolo siempre se pueden serializar.
    serde_json::to_value(v).unwrap_or(Value::Null)
}

/// Error al leer un mensaje.
#[derive(Debug, thiserror::Error)]
pub enum ProtoError {
    #[error("JSON no válido: {0}")]
    Json(#[from] serde_json::Error),
    #[error("versión de JSON-RPC no soportada: {0:?}")]
    Version(String),
    #[error("mensaje no válido: {0}")]
    Invalid(&'static str),
    #[error("línea demasiado larga ({0} bytes)")]
    TooLong(usize),
}

/// Forma de un mensaje en la red.
#[derive(Serialize, Deserialize)]
struct Raw {
    jsonrpc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    params: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<RpcError>,
}

/// Codifica un mensaje en una línea (sin el `\n` final). serde_json escapa los saltos de línea
/// de las cadenas, así que nunca hay uno dentro.
pub fn encode(msg: &Message) -> String {
    let raw = match msg {
        Message::Request { id, method, params } => Raw {
            jsonrpc: "2.0".into(),
            id: Some(*id),
            method: Some(method.clone()),
            params: Some(params.clone()),
            result: None,
            error: None,
        },
        Message::Response { id, result } => {
            let (result, error) = match result {
                Ok(v) => (Some(v.clone()), None),
                Err(e) => (None, Some(e.clone())),
            };
            Raw {
                jsonrpc: "2.0".into(),
                id: Some(*id),
                method: None,
                params: None,
                // `null` se escribe explícitamente: una respuesta sin `result` ni `error` no
                // es válida en JSON-RPC.
                result: result.or(error.is_none().then_some(Value::Null)),
                error,
            }
        }
        Message::Notification { method, params } => Raw {
            jsonrpc: "2.0".into(),
            id: None,
            method: Some(method.clone()),
            params: Some(params.clone()),
            result: None,
            error: None,
        },
    };
    serde_json::to_string(&raw).expect("un mensaje siempre se puede serializar")
}

/// Lee un mensaje de una línea (con o sin `\r\n` final).
pub fn decode(line: &str) -> Result<Message, ProtoError> {
    if line.len() > MAX_LINE {
        return Err(ProtoError::TooLong(line.len()));
    }
    let raw: Raw = serde_json::from_str(line.trim_end())?;
    if raw.jsonrpc != "2.0" {
        return Err(ProtoError::Version(raw.jsonrpc));
    }
    match (raw.id, raw.method) {
        (Some(id), Some(method)) => Ok(Message::Request {
            id,
            method,
            params: raw.params.unwrap_or(Value::Null),
        }),
        (None, Some(method)) => Ok(Message::Notification {
            method,
            params: raw.params.unwrap_or(Value::Null),
        }),
        (Some(id), None) => {
            let result = match raw.error {
                Some(e) => Err(e),
                None => Ok(raw.result.unwrap_or(Value::Null)),
            };
            Ok(Message::Response { id, result })
        }
        (None, None) => Err(ProtoError::Invalid("sin id ni método")),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn ida_y_vuelta(m: Message) {
        let line = encode(&m);
        assert!(!line.contains('\n'), "{line}");
        assert_eq!(decode(&line).unwrap(), m);
    }

    #[test]
    fn todos_los_tipos() {
        ida_y_vuelta(Message::request(
            1,
            "search",
            json!({"query": "a\nb", "limit": 3}),
        ));
        ida_y_vuelta(Message::notification(
            "log",
            json!({"level": "info", "msg": "hola"}),
        ));
        ida_y_vuelta(Message::response(7, Ok(json!({"items": []}))));
        ida_y_vuelta(Message::response(7, Ok(Value::Null)));
        ida_y_vuelta(Message::response(8, Err(RpcError::cancelled())));
    }

    #[test]
    fn respuesta_nula_explicita() {
        let line = encode(&Message::response(3, Ok(Value::Null)));
        assert!(line.contains("\"result\":null"), "{line}");
    }

    #[test]
    fn tolera_crlf_y_params_ausentes() {
        let m = decode("{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"shutdown\"}\r\n").unwrap();
        assert_eq!(
            m,
            Message::Request {
                id: 2,
                method: "shutdown".into(),
                params: Value::Null
            }
        );
    }

    #[test]
    fn rechaza_mensajes_no_validos() {
        assert!(matches!(decode("{no es json"), Err(ProtoError::Json(_))));
        assert!(matches!(
            decode(r#"{"jsonrpc":"1.0","id":1,"method":"x"}"#),
            Err(ProtoError::Version(_))
        ));
        assert!(matches!(
            decode(r#"{"jsonrpc":"2.0"}"#),
            Err(ProtoError::Invalid(_))
        ));
        let long = "x".repeat(MAX_LINE + 1);
        assert!(matches!(decode(&long), Err(ProtoError::TooLong(_))));
    }
}
