//! The agent's loop: ask the model, run the tools it wants, tell it what came out, and repeat
//! until it has answered.

use super::model::*;

/// A single request of the user never takes more rounds than this.
const MAX_ROUNDS: usize = 60;
pub const STOPPED: &str = "The user stopped you before this ran. It was not done.";

/// What the loop needs from the app.
pub trait Host {
    async fn step(&self, items: &[Item]) -> Result<Step, String>;
    /// Runs one tool call, asking the user first where that is needed.
    async fn call(&self, call: &Call) -> Output;
    fn stopped(&self) -> bool;
}

#[derive(Clone, PartialEq, Debug)]
pub enum End {
    Answered,
    Stopped,
    /// Something the user should know; the conversation can go on.
    Note(String),
}

/// Answers the last item of `items`, which is the user's. The history stays valid however this
/// ends: every tool call has its output, and what was done is never forgotten.
pub async fn answer(host: &impl Host, items: &mut Vec<Item>) -> Result<End, String> {
    let start = items.len();
    for _ in 0..MAX_ROUNDS {
        if host.stopped() {
            return Ok(End::Stopped);
        }
        let step = host.step(items).await;
        if host.stopped() {
            return Ok(End::Stopped);
        }
        let Step { answer, stop } = step?;
        // A cut or refused answer may hold half a tool call, so none of it runs.
        let plain = |text: String| {
            Item::Agent(Answer {
                text,
                calls: vec![],
                raw: None,
            })
        };
        match stop {
            Stop::Done => {}
            // The provider's own web tools took a break; asking again lets it go on.
            Stop::Paused if answer.calls.is_empty() => {
                items.push(Item::Agent(answer));
                continue;
            }
            Stop::Paused => {}
            Stop::TooLong => {
                items.push(plain(
                    format!("{} (cut off)", answer.text).trim().to_string(),
                ));
                return Ok(End::Note(
                    "The answer was too long and was cut off. Ask the agent to go on, or start a new chat."
                        .to_string(),
                ));
            }
            Stop::Refused(why) => {
                if items.len() == start {
                    // Nothing was done, so the declined request does not stay in the way.
                    items.pop();
                } else {
                    items.push(plain("(I could not continue with this.)".to_string()));
                }
                let why = if why.is_empty() {
                    String::new()
                } else {
                    format!(" ({why})")
                };
                return Ok(End::Note(format!("The model declined this request.{why}")));
            }
        }
        let calls = answer.calls.clone();
        items.push(Item::Agent(answer));
        if calls.is_empty() {
            return Ok(End::Answered);
        }
        let mut outputs = vec![];
        for call in &calls {
            outputs.push(match host.stopped() {
                true => Output {
                    id: call.id.clone(),
                    text: STOPPED.to_string(),
                    is_error: true,
                },
                false => host.call(call).await,
            });
        }
        items.push(Item::Outputs(outputs));
    }
    Ok(End::Note(
        "The agent stopped after many steps. Tell it to go on if it was not finished.".to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_saifu_core::json::Value;
    use std::cell::{Cell, RefCell};

    struct Fake {
        steps: RefCell<Vec<Result<Step, String>>>,
        ran: RefCell<Vec<String>>,
        stop_after: Option<usize>,
        stopped: Cell<bool>,
    }

    fn fake(steps: Vec<Result<Step, String>>) -> Fake {
        Fake {
            steps: RefCell::new(steps.into_iter().rev().collect()),
            ran: RefCell::default(),
            stop_after: None,
            stopped: Cell::new(false),
        }
    }

    impl Host for Fake {
        async fn step(&self, items: &[Item]) -> Result<Step, String> {
            // Every call must have been answered before the model is asked again.
            for (i, item) in items.iter().enumerate() {
                if let Item::Agent(a) = item
                    && !a.calls.is_empty()
                {
                    let Some(Item::Outputs(o)) = items.get(i + 1) else {
                        panic!("no outputs")
                    };
                    assert_eq!(o.len(), a.calls.len());
                }
            }
            self.steps.borrow_mut().pop().expect("one step too many")
        }

        async fn call(&self, call: &Call) -> Output {
            self.ran.borrow_mut().push(call.tool.clone());
            if Some(self.ran.borrow().len()) == self.stop_after {
                self.stopped.set(true);
            }
            Output {
                id: call.id.clone(),
                text: "ok".into(),
                is_error: false,
            }
        }

        fn stopped(&self) -> bool {
            self.stopped.get()
        }
    }

    fn says(text: &str, tools: &[&str], stop: Stop) -> Result<Step, String> {
        let calls = tools
            .iter()
            .map(|t| Call {
                id: format!("id-{t}"),
                tool: t.to_string(),
                arguments: Ok(Value::Object(vec![])),
            })
            .collect();
        Ok(Step {
            answer: Answer {
                text: text.into(),
                calls,
                raw: None,
            },
            stop,
        })
    }

    fn go(host: &Fake) -> (Result<End, String>, Vec<Item>) {
        let mut items = vec![Item::User("q".into())];
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let end = runtime.block_on(answer(host, &mut items));
        (end, items)
    }

    #[test]
    fn tools_run_in_order_until_the_model_answers() {
        let host = fake(vec![
            says("", &["a", "b"], Stop::Done),
            says("", &["c"], Stop::Done),
            says("Finished.", &[], Stop::Done),
        ]);
        let (end, items) = go(&host);
        assert_eq!(end, Ok(End::Answered));
        assert_eq!(*host.ran.borrow(), ["a", "b", "c"]);
        assert_eq!(items.len(), 6);
    }

    #[test]
    fn a_paused_web_search_goes_on_without_a_new_question() {
        let host = fake(vec![
            says("Searching", &[], Stop::Paused),
            says("Found it.", &[], Stop::Done),
        ]);
        let (end, items) = go(&host);
        assert_eq!(end, Ok(End::Answered));
        assert!(host.ran.borrow().is_empty());
        assert_eq!(items.len(), 3, "the question and both parts of the answer");
        assert!(matches!(&items[1], Item::Agent(a) if a.text == "Searching"));
        assert!(matches!(&items[2], Item::Agent(a) if a.text == "Found it."));
    }

    #[test]
    fn stopping_keeps_what_was_done_and_skips_the_rest() {
        let mut host = fake(vec![says("", &["pay", "pay_again"], Stop::Done)]);
        host.stop_after = Some(1);
        let (end, items) = go(&host);
        assert_eq!(end, Ok(End::Stopped));
        assert_eq!(*host.ran.borrow(), ["pay"]);
        let Some(Item::Outputs(o)) = items.last() else {
            panic!()
        };
        assert_eq!((o[0].text.as_str(), o[1].text.as_str()), ("ok", STOPPED));
    }

    #[test]
    fn cut_and_declined_answers_run_nothing() {
        for stop in [Stop::TooLong, Stop::Refused("no".into())] {
            let host = fake(vec![says("x", &["pay"], stop.clone())]);
            let (end, items) = go(&host);
            assert!(matches!(end, Ok(End::Note(_))));
            assert!(host.ran.borrow().is_empty());
            assert_eq!(items.len(), if stop == Stop::TooLong { 2 } else { 0 });
        }
        let host = fake(vec![
            says("", &["pay"], Stop::Done),
            says("", &[], Stop::Refused(String::new())),
        ]);
        let (_, items) = go(&host);
        assert_eq!(
            items.len(),
            4,
            "a payment made before the refusal is remembered"
        );
    }

    #[test]
    fn a_failed_request_keeps_the_question_for_another_try() {
        let (end, items) = go(&fake(vec![Err("offline".into())]));
        assert_eq!(end, Err("offline".into()));
        assert_eq!(items, [Item::User("q".into())]);
    }
}
