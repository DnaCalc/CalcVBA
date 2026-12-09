//! The IDE's side of a debug adapter (`calcvba_dap::serve`, what `calcvba-cli dap` runs) on
//! threads of the test's own process, speaking DAP to it over pipes.

use std::sync::mpsc::Receiver;
use std::time::Duration;

use serde_json::Value;

pub struct Ide {
    to_adapter: std::io::PipeWriter,
    messages: Receiver<Value>,
    seq: i64,
    events: Vec<Value>,
}

impl Ide {
    pub fn start() -> Self {
        use calcvba_dap::framing::read_dap;
        let (adapter_in, to_adapter) = std::io::pipe().unwrap();
        let (from_adapter, adapter_out) = std::io::pipe().unwrap();
        std::thread::spawn(move || {
            let config = calcvba_dap::AdapterConfig {
                host: "calcvba-cli".into(),
                host_args: Vec::new(),
            };
            calcvba_dap::serve(adapter_in, adapter_out, config).unwrap();
        });
        let (tx, messages) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut input = std::io::BufReader::new(from_adapter);
            while let Ok(Some(message)) = read_dap(&mut input) {
                if tx.send(message).is_err() {
                    return;
                }
            }
        });
        Self {
            to_adapter,
            messages,
            seq: 0,
            events: Vec::new(),
        }
    }

    /// The whole response to a request, failed or not.
    pub fn response(&mut self, command: &str, arguments: Value) -> Value {
        self.seq += 1;
        let request = serde_json::json!({
            "seq": self.seq, "type": "request", "command": command, "arguments": arguments,
        });
        calcvba_dap::framing::write_dap(&mut self.to_adapter, &request).unwrap();
        loop {
            let message = self.next();
            if message["type"] == "response" && message["request_seq"] == self.seq {
                return message;
            }
            self.events.push(message);
        }
    }

    pub fn request(&mut self, command: &str, arguments: Value) -> Value {
        let message = self.response(command, arguments);
        assert_eq!(message["success"], true, "{command}: {message}");
        message["body"].clone()
    }

    fn next(&mut self) -> Value {
        self.messages
            .recv_timeout(Duration::from_secs(30))
            .expect("a message from the adapter")
    }

    pub fn event(&mut self, name: &str) -> Value {
        if let Some(index) = self.events.iter().position(|e| e["event"] == name) {
            return self.events.remove(index)["body"].clone();
        }
        loop {
            let message = self.next();
            if message["type"] == "event" && message["event"] == name {
                return message["body"].clone();
            }
            self.events.push(message);
        }
    }
}
