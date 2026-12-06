//! What tool calls return.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Duration;

use rx_script::{HostValue, OutputStream, ScriptOutput};

/// Longest section of a [`RunReport`], in bytes. Models pay for every character.
const MAX_SECTION: usize = 20_000;

#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    Text(String),
    /// A PNG file.
    Png(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolResult {
    pub content: Content,
    pub is_error: bool,
}

impl ToolResult {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: Content::Text(text.into()),
            is_error: false,
        }
    }

    pub fn json(value: &serde_json::Value) -> Self {
        Self::text(format!("{value:#}"))
    }

    pub fn png(file: Vec<u8>) -> Self {
        Self {
            content: Content::Png(file),
            is_error: false,
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            is_error: true,
            ..Self::text(message)
        }
    }
}

/// Takes the result of one tool call, now or later and from any thread. The first result counts.
#[derive(Debug, Clone)]
pub struct Reply(Sender<ToolResult>);

impl Reply {
    /// The receiver gets an error if every copy of the reply is dropped without a result.
    pub fn new() -> (Self, Receiver<ToolResult>) {
        let (sender, receiver) = channel();
        (Self(sender), receiver)
    }

    /// Ignored if nobody waits any more.
    pub fn send(&self, result: ToolResult) {
        let _ = self.0.send(result);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum RunEnd {
    Finished,
    /// Error message with traceback.
    Failed(String),
    /// By the user.
    Stopped,
    TimedOut(Duration),
    /// The main chunk returned; open windows or hooks keep the script running.
    Background(u64),
}

/// How a `run_lua` script went.
#[derive(Debug, Clone, PartialEq)]
pub struct RunReport {
    pub output: Vec<ScriptOutput>,
    pub returned: Vec<HostValue>,
    pub end: RunEnd,
}

impl RunReport {
    pub fn into_result(self) -> ToolResult {
        let error = match &self.end {
            RunEnd::Finished | RunEnd::Background(_) => None,
            RunEnd::Failed(error) => Some(error.trim_end().to_string()),
            RunEnd::Stopped => Some("The user stopped the script.".into()),
            RunEnd::TimedOut(after) => Some(format!(
                "The script was stopped after {} ms.",
                after.as_millis()
            )),
        };
        // The error that ended the script is also part of its output.
        let is_end = |o: &ScriptOutput| {
            o.stream == OutputStream::Error
                && matches!(&self.end, RunEnd::Failed(e) if *e == o.text)
        };
        let lines = self.output.iter().filter(|o| !is_end(o));
        let output: Vec<_> = lines.map(|o| o.text.as_str()).collect();
        let json = |v| serde_json::to_string(v).unwrap_or_else(|e| e.to_string());
        let returned: Vec<_> = self.returned.iter().map(json).collect();

        let mut sections = Vec::new();
        if !output.is_empty() {
            sections.push(format!("Output:\n{}", shorten(output.join("\n"))));
        }
        if !returned.is_empty() {
            sections.push(format!("Returned:\n{}", shorten(returned.join("\n"))));
        }
        if let RunEnd::Background(script) = self.end {
            sections.push(format!(
                "The script runs on in the background as script {script}: its windows or hooks keep \
                 it alive. It ends when its windows are closed and its hooks removed, or with \
                 stop_script {{\"script\": {script}}}."
            ));
        }
        let is_error = error.is_some();
        sections.extend(error.map(|e| format!("Error:\n{}", shorten(e))));
        if sections.is_empty() {
            sections.push("The script finished without output.".into());
        }
        ToolResult {
            is_error,
            ..ToolResult::text(sections.join("\n\n"))
        }
    }
}

/// Keeps the beginning and the end of a long text.
fn shorten(text: String) -> String {
    if text.len() <= MAX_SECTION {
        return text;
    }
    let head = text.floor_char_boundary(MAX_SECTION / 2);
    let tail = text.ceil_char_boundary(text.len() - MAX_SECTION / 2);
    let left_out = tail - head;
    format!(
        "{}\n[… {left_out} bytes left out …]\n{}",
        &text[..head],
        &text[tail..]
    )
}

#[cfg(test)]
mod tests {
    use rx_script::ScriptId;

    use super::*;

    fn run(
        output: &[(OutputStream, &str)],
        returned: Vec<HostValue>,
        end: RunEnd,
    ) -> (String, bool) {
        let output = output.iter().map(|(stream, text)| ScriptOutput {
            script: ScriptId(1),
            stream: *stream,
            text: (*text).into(),
        });
        let report = RunReport {
            output: output.collect(),
            returned,
            end,
        };
        let result = report.into_result();
        match result.content {
            Content::Text(text) => (text, result.is_error),
            Content::Png(_) => panic!("not text"),
        }
    }

    #[test]
    fn output_and_return_values() {
        let returned = vec![
            5.into(),
            HostValue::Nil,
            vec!["a".into(), 1.5.into()].into(),
        ];
        let output = [(OutputStream::Stdout, "one"), (OutputStream::Stderr, "two")];
        let (text, is_error) = run(&output, returned, RunEnd::Finished);
        assert_eq!(text, "Output:\none\ntwo\n\nReturned:\n5\nnull\n[\"a\",1.5]");
        assert!(!is_error);

        let (text, _) = run(&[], vec![], RunEnd::Finished);
        assert_eq!(text, "The script finished without output.");
    }

    #[test]
    fn background_scripts_are_not_errors() {
        let output = [(OutputStream::Stdout, "window open")];
        let (text, is_error) = run(&output, vec![], RunEnd::Background(7));
        assert!(
            text.starts_with("Output:\nwindow open\n\nThe script runs on"),
            "{text}"
        );
        assert!(text.contains("script 7"), "{text}");
        assert!(text.contains(r#"stop_script {"script": 7}"#), "{text}");
        assert!(!is_error);
    }

    #[test]
    fn errors_come_once_and_after_the_output() {
        let output = [(OutputStream::Stdout, "one"), (OutputStream::Error, "boom")];
        let (text, is_error) = run(&output, vec![], RunEnd::Failed("boom".into()));
        assert_eq!(text, "Output:\none\n\nError:\nboom");
        assert!(is_error);

        let end = RunEnd::TimedOut(Duration::from_secs(2));
        let (text, is_error) = run(&output[..1], vec![], end);
        assert_eq!(
            text,
            "Output:\none\n\nError:\nThe script was stopped after 2000 ms."
        );
        assert!(is_error);
    }

    #[test]
    fn long_output_is_shortened() {
        let long = format!("first{}last", "ä".repeat(MAX_SECTION));
        let (text, _) = run(&[(OutputStream::Stdout, &long)], vec![], RunEnd::Finished);
        assert!(text.len() < MAX_SECTION + 100);
        assert!(text.contains("first") && text.ends_with("last") && text.contains("left out"));
    }
}
