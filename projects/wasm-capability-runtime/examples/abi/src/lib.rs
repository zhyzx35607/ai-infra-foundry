wit_bindgen::generate!({
    path: "wit",
    world: "tool",
});

struct Tool;

impl Guest for Tool {
    fn run(input: String) -> String {
        match serde_json::from_str::<serde_json::Value>(&input) {
            Ok(value) => {
                if let Some(call) = value.get("kv").and_then(serde_json::Value::as_object) {
                    let namespace = call.get("namespace").and_then(serde_json::Value::as_str).unwrap_or_default();
                    let key = call.get("key").and_then(serde_json::Value::as_str).unwrap_or_default();
                    if let Some(value) = call.get("put").and_then(serde_json::Value::as_str) {
                        bindings::example::tool::kv::put(namespace, key, value);
                        serde_json::json!({ "put": true }).to_string()
                    } else {
                        serde_json::json!({ "value": bindings::example::tool::kv::get(namespace, key) }).to_string()
                    }
                } else {
                    serde_json::json!({ "echo": value }).to_string()
                }
            }
            Err(error) => serde_json::json!({ "error": error.to_string() }).to_string(),
        }
    }
}

export!(Tool);
