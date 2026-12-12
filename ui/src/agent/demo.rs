//! A scripted model for the `demo` feature, so that the chat can be seen without an account.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use agent_saifu_core::json;

use super::client::Ask;
use super::model::*;

pub fn models() -> Vec<Model> {
    ["Demo model", "Another demo model"]
        .map(|name| Model {
            id: name.to_string(),
            name: name.to_string(),
            efforts: ["low", "medium", "high"].map(str::to_string).to_vec(),
            adaptive: true,
            max_output: 0,
        })
        .to_vec()
}

pub fn step(ask: &Ask, stop: &AtomicBool, on_text: &mut dyn FnMut(&str)) -> Result<Step, String> {
    let question = ask
        .items
        .iter()
        .rev()
        .find_map(|i| match i {
            Item::User(t) => Some(t.rsplit("</app_state>").next().unwrap_or(t).to_lowercase()),
            _ => None,
        })
        .unwrap_or_default();
    let tool_ran = matches!(ask.items.last(), Some(Item::Outputs(_)));
    let wallet = "Everyday wallet";
    let call = |tool: &str, args: String| Call {
        id: format!("demo-{tool}-{}", ask.items.len()),
        tool: tool.to_string(),
        arguments: Ok(json::parse(&args).unwrap_or(agent_saifu_core::json::Value::Null)),
    };
    let (text, calls) = match (tool_ran, question.as_str()) {
        (false, q) if q.contains("send") => (
            "I'll send that now.",
            vec![call(
                "send_asset",
                format!(
                    r#"{{"wallet_name":"{wallet}","chain_id":1,"asset":"native","to":"0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045","amount":"0.05"}}"#
                ),
            )],
        ),
        (false, q) if q.contains("create") => (
            "",
            vec![call(
                "create_wallet",
                r#"{"blockchain":"sui","wallet_name":"Savings"}"#.to_string(),
            )],
        ),
        (false, q) if q.contains("balance") || q.contains("have") => (
            "",
            vec![call(
                "get_wallet_balances",
                format!(r#"{{"wallet_name":"{wallet}"}}"#),
            )],
        ),
        (false, _) => (
            "Hi! I can check balances, send, swap and answer app requests. Try **\"What do I have?\"** or **\"Send 0.05 ETH to Vitalik\"**.",
            vec![],
        ),
        (true, _) if matches!(ask.items.last(), Some(Item::Outputs(o)) if o[0].is_error) => (
            "That did not go through, so **nothing was sent**. Tell me if you want to change something.",
            vec![],
        ),
        (true, q) if q.contains("send") => {
            ("Sent **0.05 ETH** to `0xd8dA…6045` on Ethereum.", vec![])
        }
        (true, _) => (
            "Your *Everyday wallet* holds:\n\n- **2.4521 ETH** on Ethereum\n- **1,250 USDC** on Ethereum\n\nThat is about **$9,100** in total.",
            vec![],
        ),
    };
    for word in text.split_inclusive(' ') {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
        on_text(word);
    }
    Ok(Step {
        answer: Answer {
            text: text.to_string(),
            calls,
            raw: None,
        },
        stop: Stop::Done,
    })
}
