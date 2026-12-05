#![allow(clippy::missing_safety_doc)]

mod config;
mod filter;
mod unique_json;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use config::Config;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::ffi::{c_char, c_void, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::{Arc, OnceLock, RwLock};

const ABI_VERSION: u32 = 1;
const SCHEMA_VERSION: u32 = 6;

#[repr(C)]
pub struct ClipProxyBuffer {
    pub ptr: *mut c_void,
    pub len: usize,
}

#[repr(C)]
pub struct ClipProxyHostApi {
    pub abi_version: u32,
    pub host_ctx: *mut c_void,
    pub call: Option<
        unsafe extern "C" fn(
            *mut c_void,
            *const c_char,
            *const u8,
            usize,
            *mut ClipProxyBuffer,
        ) -> i32,
    >,
    pub free_buffer: Option<unsafe extern "C" fn(*mut c_void, usize)>,
}

pub type ClipProxyPluginCall =
    unsafe extern "C" fn(*const c_char, *const u8, usize, *mut ClipProxyBuffer) -> i32;
pub type ClipProxyPluginFree = unsafe extern "C" fn(*mut c_void, usize);
pub type ClipProxyPluginShutdown = unsafe extern "C" fn();

#[repr(C)]
pub struct ClipProxyPluginApi {
    pub abi_version: u32,
    pub call: Option<ClipProxyPluginCall>,
    pub free_buffer: Option<ClipProxyPluginFree>,
    pub shutdown: Option<ClipProxyPluginShutdown>,
}

#[derive(Debug, Deserialize)]
struct InterceptRequest {
    #[serde(rename = "RequestID", default)]
    request_id: String,
    #[serde(rename = "SourceFormat", default)]
    source_format: String,
    #[serde(rename = "Model", default)]
    model: String,
    #[serde(rename = "RequestedModel", default)]
    requested_model: String,
    #[serde(rename = "Body", default)]
    body: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LifecycleRequest {
    #[serde(rename = "schema_version", default)]
    schema_version: u32,
    #[serde(rename = "config_yaml", default)]
    config_yaml: Option<String>,
}

#[derive(Debug, Serialize)]
struct Envelope<T> {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<EnvelopeError>,
}

#[derive(Debug, Serialize)]
struct EnvelopeError {
    code: &'static str,
    message: String,
}

#[derive(Debug, Serialize, Default)]
struct InterceptResponse {
    #[serde(rename = "Body", skip_serializing_if = "Option::is_none")]
    body: Option<String>,
    #[serde(rename = "Terminate", skip_serializing_if = "Option::is_none")]
    terminate: Option<bool>,
    #[serde(rename = "StatusCode", skip_serializing_if = "Option::is_none")]
    status_code: Option<i32>,
    #[serde(rename = "ResponseHeaders", skip_serializing_if = "Option::is_none")]
    response_headers: Option<serde_json::Map<String, Value>>,
    #[serde(rename = "ResponseBody", skip_serializing_if = "Option::is_none")]
    response_body: Option<String>,
}

#[derive(Debug, Serialize)]
struct Metadata {
    #[serde(rename = "Name")]
    name: &'static str,
    #[serde(rename = "Version")]
    version: &'static str,
    #[serde(rename = "Author")]
    author: &'static str,
    #[serde(rename = "GitHubRepository")]
    github_repository: &'static str,
    #[serde(rename = "Logo")]
    logo: &'static str,
    #[serde(rename = "ConfigFields")]
    config_fields: Vec<ConfigField>,
}

#[derive(Debug, Serialize)]
struct ConfigField {
    #[serde(rename = "Name")]
    name: &'static str,
    #[serde(rename = "Type")]
    kind: &'static str,
    #[serde(rename = "Description")]
    description: &'static str,
}

#[derive(Debug, Serialize)]
struct Capabilities {
    request_interceptor: bool,
}

#[derive(Debug, Serialize)]
struct Registration {
    schema_version: u32,
    metadata: Metadata,
    capabilities: Capabilities,
}

struct RuntimeState {
    config: RwLock<Arc<Config>>,
}

impl RuntimeState {
    fn new() -> Self {
        Self {
            config: RwLock::new(Arc::new(Config::default())),
        }
    }

    fn config(&self) -> Arc<Config> {
        self.config
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn replace_config(&self, config: Config) {
        *self
            .config
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Arc::new(config);
    }

    fn reset(&self) {
        self.replace_config(Config::default());
    }
}

static STATE: OnceLock<RuntimeState> = OnceLock::new();

fn state() -> &'static RuntimeState {
    STATE.get_or_init(RuntimeState::new)
}

fn empty_response() -> Envelope<InterceptResponse> {
    Envelope {
        ok: true,
        result: Some(InterceptResponse::default()),
        error: None,
    }
}

fn error_response(message: impl Into<String>) -> Envelope<InterceptResponse> {
    Envelope {
        ok: false,
        result: None,
        error: Some(EnvelopeError {
            code: "plugin_error",
            message: message.into(),
        }),
    }
}

fn reject_response(message: &str) -> Envelope<InterceptResponse> {
    let body = serde_json::json!({
        "error": { "type": "plugin_request_rejected", "message": message }
    });
    let response_body = serde_json::to_vec(&body)
        .unwrap_or_else(|_| b"{\"error\":{\"type\":\"plugin_request_rejected\"}}".to_vec());
    let mut headers = serde_json::Map::new();
    headers.insert(
        "Content-Type".to_owned(),
        Value::Array(vec![Value::String("application/json".to_owned())]),
    );
    Envelope {
        ok: true,
        result: Some(InterceptResponse {
            terminate: Some(true),
            status_code: Some(400),
            response_headers: Some(headers),
            response_body: Some(STANDARD.encode(response_body)),
            ..InterceptResponse::default()
        }),
        error: None,
    }
}

fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, String> {
    serde_json::to_vec(value).map_err(|_| "failed to encode plugin response".to_owned())
}

fn is_supported_format(format: &str) -> bool {
    matches!(format, "openai" | "openai-response" | "claude" | "gemini")
}

fn configure(raw: &[u8]) -> Result<(), String> {
    let request: LifecycleRequest = if raw.is_empty() {
        LifecycleRequest {
            schema_version: SCHEMA_VERSION,
            config_yaml: None,
        }
    } else {
        serde_json::from_slice(raw).map_err(|_| "invalid reconfigure request JSON".to_owned())?
    };
    if request.schema_version < SCHEMA_VERSION {
        return Err(format!(
            "host schema version {} is older than required {}",
            request.schema_version, SCHEMA_VERSION
        ));
    }
    let yaml = match request.config_yaml {
        Some(encoded) => STANDARD
            .decode(encoded)
            .map_err(|_| "config_yaml is not valid base64")?,
        None => Vec::new(),
    };
    let config = Config::parse(&yaml).map_err(str::to_owned)?;
    state().replace_config(config);
    Ok(())
}

fn registration() -> Envelope<Registration> {
    Envelope {
        ok: true,
        error: None,
        result: Some(Registration {
            schema_version: SCHEMA_VERSION,
            metadata: Metadata {
                name: "keyword-filter",
                version: env!("CARGO_PKG_VERSION"),
                author: "CPA-manager",
                github_repository: env!("CARGO_PKG_REPOSITORY"),
                logo: "",
                config_fields: vec![
                    ConfigField { name: "rules_json", kind: "string", description: "JSON array of literal, case-sensitive from/to rules. Omit for built-in rules; [] disables replacement." },
                    ConfigField { name: "models", kind: "string", description: "Comma-separated exact requestedModel or model values; empty or * means all." },
                    ConfigField { name: "protect_opaque_tokens", kind: "boolean", description: "Protect URL, data, mailto, base64-like and binary-looking tokens in text; defaults to true." },
                ],
            },
            capabilities: Capabilities { request_interceptor: true },
        }),
    }
}

fn intercept_before(raw: &[u8]) -> Result<Envelope<InterceptResponse>, String> {
    let request: InterceptRequest = serde_json::from_slice(raw)
        .map_err(|_| "invalid request.intercept_before JSON".to_owned())?;
    if request.request_id.is_empty() {
        return Err("RequestID is required".to_owned());
    }
    let config = state().config();
    if !config.matches_model(&request.requested_model, &request.model, "") {
        return Ok(empty_response());
    }
    if config.rules.is_empty() {
        return Ok(empty_response());
    }
    if !is_supported_format(&request.source_format) {
        return Ok(reject_response("unsupported source format"));
    }
    let encoded_body = request.body.unwrap_or_default();
    if encoded_body.is_empty() {
        return Ok(empty_response());
    }
    let body = STANDARD
        .decode(encoded_body)
        .map_err(|_| "request Body is not valid base64".to_owned())?;
    let mut json = crate::unique_json::parse(&body).map_err(str::to_owned)?;
    let changed = crate::filter::apply_for_format(
        &mut json,
        &request.source_format,
        &config.rules,
        config.protect_opaque_tokens,
    )
    .map_err(str::to_owned)?;
    if !changed {
        return Ok(empty_response());
    }
    let rewritten =
        serde_json::to_vec(&json).map_err(|_| "failed to serialize rewritten JSON".to_owned())?;
    Ok(Envelope {
        ok: true,
        error: None,
        result: Some(InterceptResponse {
            body: Some(STANDARD.encode(rewritten)),
            ..InterceptResponse::default()
        }),
    })
}

fn intercept_after(raw: &[u8]) -> Result<Envelope<InterceptResponse>, String> {
    let _: InterceptRequest = serde_json::from_slice(raw)
        .map_err(|_| "invalid request.intercept_after JSON".to_owned())?;
    Ok(empty_response())
}

fn dispatch(method: &str, raw: &[u8]) -> Vec<u8> {
    let result: Result<Vec<u8>, String> = match method {
        "plugin.register" | "plugin.reconfigure" => {
            configure(raw).and_then(|_| encode(&registration()))
        }
        "request.intercept_before" => match intercept_before(raw) {
            Ok(response) => encode(&response),
            Err(message) => encode(&reject_response(&message)),
        },
        "request.intercept_after" => match intercept_after(raw) {
            Ok(response) => encode(&response),
            Err(message) => encode(&reject_response(&message)),
        },
        _ => encode(&error_response(format!("unknown method: {method}"))),
    };
    result.unwrap_or_else(|message| encode(&error_response(message)).unwrap_or_else(|_| b"{\"ok\":false,\"error\":{\"code\":\"plugin_error\",\"message\":\"encode failure\"}}".to_vec()))
}

fn dispatch_with_panic_guard(method: &str, raw: &[u8]) -> Vec<u8> {
    match catch_unwind(AssertUnwindSafe(|| dispatch(method, raw))) {
        Ok(response) => response,
        Err(_) if method == "request.intercept_before" => encode(&reject_response("plugin internal panic")).unwrap_or_else(|_| b"{\"ok\":false}".to_vec()),
        Err(_) => b"{\"ok\":false,\"error\":{\"code\":\"plugin_panic\",\"message\":\"plugin handler panicked\"}}".to_vec(),
    }
}

unsafe fn write_buffer(response: *mut ClipProxyBuffer, bytes: Vec<u8>) -> i32 {
    if response.is_null() {
        return 1;
    }
    let boxed = bytes.into_boxed_slice();
    (*response).len = boxed.len();
    (*response).ptr = Box::into_raw(boxed).cast::<u8>().cast();
    0
}

#[no_mangle]
pub unsafe extern "C" fn cliproxy_plugin_call(
    method: *const c_char,
    request: *const u8,
    request_len: usize,
    response: *mut ClipProxyBuffer,
) -> i32 {
    if method.is_null() || response.is_null() || (request.is_null() && request_len != 0) {
        return 1;
    }
    (*response).ptr = ptr::null_mut();
    (*response).len = 0;
    let method = match CStr::from_ptr(method).to_str() {
        Ok(method) => method,
        Err(_) => {
            return write_buffer(
                response,
                encode(&error_response("method is not valid UTF-8")).unwrap_or_default(),
            )
        }
    };
    let request = if request_len == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(request, request_len)
    };
    write_buffer(response, dispatch_with_panic_guard(method, request))
}

#[no_mangle]
pub unsafe extern "C" fn cliproxy_plugin_free(ptr: *mut c_void, len: usize) {
    if !ptr.is_null() {
        let slice = ptr::slice_from_raw_parts_mut(ptr.cast::<u8>(), len);
        drop(Box::from_raw(slice));
    }
}

#[no_mangle]
pub unsafe extern "C" fn cliproxy_plugin_shutdown() {
    state().reset();
}

#[no_mangle]
pub unsafe extern "C" fn cliproxy_plugin_init(
    host: *const ClipProxyHostApi,
    plugin: *mut ClipProxyPluginApi,
) -> i32 {
    if host.is_null() || plugin.is_null() {
        return 1;
    }
    if (*host).abi_version != ABI_VERSION {
        return 1;
    }
    (*plugin).abi_version = ABI_VERSION;
    (*plugin).call = Some(cliproxy_plugin_call);
    (*plugin).free_buffer = Some(cliproxy_plugin_free);
    (*plugin).shutdown = Some(cliproxy_plugin_shutdown);
    let _ = state();
    0
}

#[cfg(test)]
mod tests;
