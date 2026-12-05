use super::*;
use base64::engine::general_purpose::STANDARD;
use std::ffi::CString;
use std::ptr;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

static TEST_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn test_guard() -> std::sync::MutexGuard<'static, ()> {
    TEST_LOCK.get_or_init(|| Mutex::new(())).lock().unwrap()
}

fn call(method: &str, request: Value) -> Value {
    let method = CString::new(method).unwrap();
    let bytes = serde_json::to_vec(&request).unwrap();
    let mut response = ClipProxyBuffer {
        ptr: ptr::null_mut(),
        len: 0,
    };
    let status = unsafe {
        cliproxy_plugin_call(method.as_ptr(), bytes.as_ptr(), bytes.len(), &mut response)
    };
    assert_eq!(status, 0);
    let output =
        unsafe { std::slice::from_raw_parts(response.ptr.cast::<u8>(), response.len).to_vec() };
    unsafe {
        cliproxy_plugin_free(response.ptr, response.len);
    }
    serde_json::from_slice(&output).unwrap()
}

fn configure(yaml: &str) -> Value {
    call(
        "plugin.reconfigure",
        serde_json::json!({
            "schema_version": 6,
            "config_yaml": STANDARD.encode(yaml.as_bytes()),
        }),
    )
}

fn before(id: &str, format: &str, model: &str, body: Value) -> Value {
    call(
        "request.intercept_before",
        serde_json::json!({
            "RequestID": id,
            "SourceFormat": format,
            "Model": model,
            "RequestedModel": model,
            "Body": STANDARD.encode(serde_json::to_vec(&body).unwrap()),
        }),
    )
}

fn decoded_body(response: &Value) -> Value {
    let body = response["result"]["Body"]
        .as_str()
        .unwrap_or_else(|| panic!("response did not contain rewritten Body: {response}"));
    serde_json::from_slice(&STANDARD.decode(body).unwrap()).unwrap()
}

#[test]
fn registration_exposes_interceptor_and_management_fields() {
    let _guard = test_guard();
    let yaml = "enabled: true\npriority: 1\nstore: {id: test}\nrules_json: '[{\"from\":\"old\",\"to\":\"new\"}]'\nmodels: sample\n";
    let response = call(
        "plugin.register",
        serde_json::json!({"schema_version":6,"config_yaml":STANDARD.encode(yaml)}),
    );
    assert_eq!(response["ok"], true);
    let changed = before(
        "register-1",
        "openai",
        "sample",
        serde_json::json!({"messages":[{"role":"user","content":"old"}]}),
    );
    assert_eq!(decoded_body(&changed)["messages"][0]["content"], "new");
    assert_eq!(response["result"]["schema_version"], 6);
    assert_eq!(response["result"]["metadata"]["Name"], "keyword-filter");
    assert_eq!(response["result"]["metadata"]["Author"], "CPA-manager");
    assert_eq!(
        response["result"]["capabilities"],
        serde_json::json!({"request_interceptor": true})
    );
    let metadata = &response["result"]["metadata"];
    assert_eq!(metadata["Version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(metadata["GitHubRepository"], env!("CARGO_PKG_REPOSITORY"));
    assert!(!metadata["GitHubRepository"].as_str().unwrap().is_empty());
    assert!(metadata["ConfigFields"]
        .as_array()
        .unwrap()
        .iter()
        .any(|field| { field["Name"] == "protect_opaque_tokens" && field["Type"] == "boolean" }));
}

#[test]
fn config_accepts_rules_json_and_exact_models() {
    let _guard = test_guard();
    let response =
        configure("rules_json: '[{\"from\":\"old\",\"to\":\"new\"}]'\nmodels: model-a, model-b\n");
    assert_eq!(response["ok"], true);
    let changed = before(
        "cfg-1",
        "openai",
        "model-b",
        serde_json::json!({"messages":[{"role":"user","content":"old"}]}),
    );
    assert_eq!(decoded_body(&changed)["messages"][0]["content"], "new");
    let untouched = before(
        "cfg-2",
        "openai",
        "model-c",
        serde_json::json!({"messages":[{"role":"user","content":"old"}]}),
    );
    assert_eq!(untouched["result"], serde_json::json!({}));
}

#[test]
fn config_rejects_empty_rule_from_and_unknown_yaml() {
    let _guard = test_guard();
    let empty = configure("rules:\n  - from: ''\n    to: x\n");
    assert_eq!(empty["ok"], false);
    let unknown = configure("rules_json: '[]'\nunknown: yes\n");
    assert_eq!(unknown["ok"], false);
}

#[test]
fn multiple_rules_unicode_and_json_escaping_are_literal_and_ordered() {
    let _guard = test_guard();
    let rules = serde_json::json!([
        {"from":"猫", "to":"犬"},
        {"from":"\"q\"", "to":"quoted"}
    ])
    .to_string();
    let yaml = format!("rules_json: '{}'\n", rules);
    assert_eq!(configure(&yaml)["ok"], true);
    let response = before(
        "rules-1",
        "openai",
        "m",
        serde_json::json!({"messages":[{"role":"user","content":"猫 \"q\""}]}),
    );
    assert_eq!(
        decoded_body(&response)["messages"][0]["content"],
        "犬 quoted"
    );
}

#[test]
fn protocol_specific_text_and_protected_values() {
    let _guard = test_guard();
    configure("rules_json: '[{\"from\":\"SECRET\",\"to\":\"MASK\"}]'\n");
    let body = serde_json::json!({
        "system": [{"type":"text","text":"SECRET"}],
        "messages": [{"role":"tool","content":[{"type":"tool_result","content":"SECRET"}]}],
        "tools": [{"type":"function","function":{"name":"SECRET","description":"SECRET","parameters":{"type":"object","properties":{"x":{"type":"string","description":"SECRET","enum":["SECRET"],"default":"SECRET","const":"SECRET","examples":["SECRET"]}}}}}],
        "id": "https://SECRET.example/SECRET",
        "n": 900719925474099312345678901234567890i128,
        "data": "U0VDUkVUAAAAAAAAAAAA",
    });
    let response = before("protected-1", "openai", "m", body);
    let output = decoded_body(&response);
    assert_eq!(output["system"][0]["text"], "MASK");
    assert_eq!(output["messages"][0]["content"][0]["content"], "MASK");
    assert_eq!(output["tools"][0]["function"]["name"], "SECRET");
    assert_eq!(output["tools"][0]["function"]["description"], "MASK");
    assert_eq!(
        output["tools"][0]["function"]["parameters"]["properties"]["x"]["description"],
        "MASK"
    );
    assert_eq!(
        output["tools"][0]["function"]["parameters"]["properties"]["x"]["enum"][0],
        "SECRET"
    );
    assert_eq!(
        output["tools"][0]["function"]["parameters"]["properties"]["x"]["default"],
        "SECRET"
    );
    assert_eq!(
        output["tools"][0]["function"]["parameters"]["properties"]["x"]["const"],
        "SECRET"
    );
    assert_eq!(output["id"], "https://SECRET.example/SECRET");
    assert_eq!(
        output["n"].to_string(),
        "900719925474099312345678901234567890"
    );
    assert_eq!(output["data"], "U0VDUkVUAAAAAAAAAAAA");
}

#[test]
fn opaque_token_protection_defaults_on_and_can_be_disabled() {
    let _guard = test_guard();
    let body = serde_json::json!({
        "messages": [{"role":"user","content":[
            {"type":"text","text":"old https://example.invalid/old data:old mailto:old AAAAoldAAAAAAAAA"},
            {"type":"image_url","image_url":{"url":"data:old"}}
        ]}],
        "tools": [{"type":"function","function":{"name":"old","description":"old https://example.invalid/old"}}]
    });
    assert_eq!(
        configure("rules_json: '[{\"from\":\"old\",\"to\":\"new\"}]'\n")["ok"],
        true
    );
    let protected = decoded_body(&before("tokens-1", "openai", "m", body.clone()));
    assert_eq!(
        protected["messages"][0]["content"][0]["text"],
        "new https://example.invalid/old data:old mailto:old AAAAoldAAAAAAAAA"
    );
    assert_eq!(
        protected["tools"][0]["function"]["description"],
        "new https://example.invalid/old"
    );
    assert_eq!(
        protected["messages"][0]["content"][1]["image_url"]["url"],
        "data:old"
    );
    assert_eq!(
        configure(
            "rules_json: '[{\"from\":\"old\",\"to\":\"new\"}]'\nprotect_opaque_tokens: false\n"
        )["ok"],
        true
    );
    let literal = decoded_body(&before("tokens-2", "openai", "m", body));
    assert_eq!(
        literal["messages"][0]["content"][0]["text"],
        "new https://example.invalid/new data:new mailto:new AAAAnewAAAAAAAAA"
    );
    assert_eq!(
        literal["tools"][0]["function"]["description"],
        "new https://example.invalid/new"
    );
    assert_eq!(literal["tools"][0]["function"]["name"], "old");
    assert_eq!(
        literal["messages"][0]["content"][1]["image_url"]["url"],
        "data:old"
    );
    let gemini = decoded_body(&before(
        "tokens-3",
        "gemini",
        "m",
        serde_json::json!({
            "contents":[{"parts":[{"text":"https://example.invalid/old"},{"inlineData":{"data":"old"}}]}]
        }),
    ));
    assert_eq!(
        gemini["contents"][0]["parts"][0]["text"],
        "https://example.invalid/new"
    );
    assert_eq!(
        gemini["contents"][0]["parts"][1]["inlineData"]["data"],
        "old"
    );
}

#[test]
fn responses_claude_gemini_and_tool_output_text() {
    let _guard = test_guard();
    configure("rules_json: '[{\"from\":\"old\",\"to\":\"new\"}]'\n");
    let r = before(
        "response-1",
        "openai-response",
        "m",
        serde_json::json!({"instructions":"old","input":[{"type":"message","role":"user","content":[{"type":"input_text","text":"old"}]},{"type":"function_call_output","output":"old"}]}),
    );
    assert_eq!(decoded_body(&r)["input"][0]["content"][0]["text"], "new");
    let c = before(
        "claude-1",
        "claude",
        "m",
        serde_json::json!({"system":"old","messages":[{"role":"user","content":[{"type":"text","text":"old"}]}]}),
    );
    assert_eq!(decoded_body(&c)["messages"][0]["content"][0]["text"], "new");
    let g = before(
        "gemini-1",
        "gemini",
        "m",
        serde_json::json!({"contents":[{"parts":[{"text":"old"},{"functionCall":{"args":"old"}}]}]}),
    );
    assert_eq!(decoded_body(&g)["contents"][0]["parts"][0]["text"], "new");
    assert_eq!(
        decoded_body(&g)["contents"][0]["parts"][1]["functionCall"]["args"],
        "old"
    );
}

#[test]
fn repeated_request_id_filters_each_original_body_and_after_is_empty() {
    let _guard = test_guard();
    assert_eq!(
        configure("rules_json: '[{\"from\":\"old\",\"to\":\"new\"}]'\n")["ok"],
        true
    );
    let first = before(
        "same-id",
        "openai",
        "m",
        serde_json::json!({
            "messages":[{"role":"user","content":"old first"}]
        }),
    );
    assert_eq!(decoded_body(&first)["messages"][0]["content"], "new first");
    let second = before(
        "same-id",
        "openai",
        "m",
        serde_json::json!({
            "messages":[{"role":"user","content":"old second"}]
        }),
    );
    assert_eq!(
        decoded_body(&second)["messages"][0]["content"],
        "new second"
    );
    for _ in 0..2 {
        let after = call(
            "request.intercept_after",
            serde_json::json!({"RequestID":"same-id"}),
        );
        assert_eq!(after["result"], serde_json::json!({}));
    }
}

#[test]
fn empty_rules_bypass_any_format_without_parsing_body() {
    let _guard = test_guard();
    assert_eq!(configure("rules_json: '[]'\nmodels: allowed\n")["ok"], true);
    for format in ["unknown", "openai-image", "gemini"] {
        let response = call(
            "request.intercept_before",
            serde_json::json!({
                "RequestID":"empty-rules",
                "SourceFormat":format,
                "Model":"allowed",
                "RequestedModel":"allowed",
                "Body":"not-base64"
            }),
        );
        assert_eq!(response["ok"], true, "format: {format}");
        assert_eq!(
            response["result"],
            serde_json::json!({}),
            "format: {format}"
        );
    }
}

#[test]
fn invalid_json_base64_and_unknown_format_are_explicit_errors() {
    let _guard = test_guard();
    configure("rules_json: '[{\"from\":\"old\",\"to\":\"new\"}]'\n");
    let malformed = call(
        "request.intercept_before",
        serde_json::json!({"RequestID":"bad-1","SourceFormat":"openai","Body":"not-base64"}),
    );
    assert_eq!(malformed["ok"], true);
    assert_eq!(malformed["result"]["Terminate"], true);
    assert_eq!(
        configure("rules_json: '[{\"from\":\"old\",\"to\":\"new\"}]'\nmodels: allowed\n")["ok"],
        true
    );
    for format in [
        "unknown",
        "",
        "interactions",
        "codex",
        "openai-image",
        "openai-video",
    ] {
        let unmatched = before(
            "bad-2",
            format,
            "unmatched",
            serde_json::json!({"messages":[]}),
        );
        assert_eq!(
            unmatched["result"],
            serde_json::json!({}),
            "format: {format}"
        );
        let matched = before(
            "bad-2",
            format,
            "allowed",
            serde_json::json!({"messages":[]}),
        );
        assert_eq!(matched["ok"], true, "format: {format}");
        assert_eq!(matched["result"]["Terminate"], true, "format: {format}");
        assert_eq!(matched["result"]["StatusCode"], 400, "format: {format}");
    }
}

#[test]
fn c_abi_init_and_concurrent_reconfiguration_are_usable() {
    let _guard = test_guard();
    let host = ClipProxyHostApi {
        abi_version: 1,
        host_ctx: ptr::null_mut(),
        call: None,
        free_buffer: None,
    };
    let mut plugin = ClipProxyPluginApi {
        abi_version: 0,
        call: None,
        free_buffer: None,
        shutdown: None,
    };
    assert_eq!(unsafe { cliproxy_plugin_init(&host, &mut plugin) }, 0);
    assert_eq!(plugin.abi_version, 1);
    assert!(plugin.call.is_some() && plugin.free_buffer.is_some() && plugin.shutdown.is_some());
    let barrier = Arc::new(std::sync::Barrier::new(8));
    let mut workers = Vec::new();
    for i in 0..8 {
        let barrier = barrier.clone();
        workers.push(thread::spawn(move || {
            barrier.wait();
            for n in 0..30 {
                if (i + n) % 2 == 0 {
                    let _ = configure("rules_json: '[{\"from\":\"a\",\"to\":\"b\"}]'\n");
                } else {
                    let _ = before(
                        &format!("concurrent-{i}-{n}"),
                        "openai",
                        "m",
                        serde_json::json!({"messages":[{"role":"user","content":"a"}]}),
                    );
                }
            }
        }));
    }
    for worker in workers {
        worker.join().unwrap();
    }
}
