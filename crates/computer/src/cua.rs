//! The Cua driver behind [`Driver`]: linked into this process, called on its own runtime.

use std::sync::Arc;

use cua_driver_sdk::CuaDriver;
use serde_json::Value;

use crate::driver::{Driver, Effect, Picture, Reply};

pub struct Cua {
    runtime: tokio::runtime::Runtime,
    driver: Arc<CuaDriver>,
}

impl Cua {
    pub fn start() -> Result<Cua, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        // The driver keeps the handle of the runtime it was created on.
        let driver = {
            let _entered = runtime.enter();
            CuaDriver::create(None).map_err(|e| e.to_string())?
        };
        Ok(Cua { runtime, driver })
    }
}

fn reply(result: cua_driver_sdk::ToolResult) -> Reply {
    let mut structured: Option<Value> = result
        .structured_json
        .as_deref()
        .and_then(|text| serde_json::from_str(text).ok());
    // The typed records say the same as the structured answer; they are read through JSON so
    // this file depends on their published spelling and not on the driver's Rust types.
    let record = |value: Option<Value>| value.filter(Value::is_object);
    let action = record(
        result
            .action
            .as_ref()
            .and_then(|action| serde_json::to_value(action).ok()),
    )
    .or_else(|| structured.clone().filter(|s| s["effect"].is_string()));
    if let Some(verification) = record(
        result
            .verification
            .as_ref()
            .and_then(|v| serde_json::to_value(v).ok()),
    ) {
        structured = Some(verification);
    }
    let effect = action
        .as_ref()
        .and_then(|a| a["effect"].as_str())
        .and_then(Effect::from_word);
    let evidence = action
        .as_ref()
        .and_then(|a| a["evidence"].as_array())
        .map(|all| {
            all.iter()
                .filter_map(|e| e["detail"].as_str().or(e["kind"].as_str()))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    Reply {
        text: result.text,
        images: result
            .images
            .into_iter()
            .map(|i| Picture {
                mime: i.mime_type,
                base64: i.data_base64,
            })
            .collect(),
        structured,
        is_error: result.is_error,
        effect,
        evidence,
    }
}

impl Driver for Cua {
    fn tools(&self) -> Result<Vec<Value>, String> {
        let listed = self
            .runtime
            .block_on(self.driver.list_tools_json())
            .map_err(|e| e.to_string())?;
        let listed: Value = serde_json::from_str(&listed).map_err(|e| e.to_string())?;
        Ok(listed
            .get("tools")
            .unwrap_or(&listed)
            .as_array()
            .cloned()
            .unwrap_or_default())
    }

    fn ask(&self, name: &str, args: &Value) -> Result<Reply, String> {
        self.runtime
            .block_on(self.driver.call_tool(name.to_owned(), args.to_string()))
            .map(reply)
            .map_err(|e| e.to_string())
    }

    fn act(&self, name: &str, args: &Value) -> Result<Reply, String> {
        self.runtime
            .block_on(
                self.driver
                    .call_tool_from_trusted_adapter(name, args.clone()),
            )
            .map(reply)
            .map_err(|e| e.to_string())
    }
}
