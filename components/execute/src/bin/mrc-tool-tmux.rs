//! One-shot MRC tools. The only long-lived terminal service is native tmux.
#[path = "tmux/schema.rs"]
mod schema;
#[path = "tmux/session.rs"]
mod session;

use mrc_execute::records::deliver;
use protocol::{message::ErrorOutcome, output::Kind, tools::Request};
use schema::discovery;
use serde_json::{Value, json};
use std::io;

const LIMIT: usize = 1024 * 1024;
const VERSION: &str = env!("CARGO_PKG_VERSION");
const COMPONENT: &str = "mrc-tool-tmux";

fn write_json(value: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    deliver(1, &bytes)
}

fn report(req: Option<&Request>, code: &str, message: &str, outcome: ErrorOutcome) {
    let ctx = mrc_reporting::Reporter::new(COMPONENT, VERSION).context(
        req.map(|r| r.trace_id),
        req.and_then(|r| r.request_id.clone()),
        req.map(|r| r.operation.clone()),
    );
    let _ = ctx.error(code, message, Default::default(), Some(outcome), false);
}

fn invoke(req: &Request, publisher: &mrc_output::Publisher) -> Result<Value, String> {
    if req.operation == "describe_tools" && req.input == json!({}) {
        return Ok(json!({"tools":schema::tools()}));
    }
    let input = session::Input::parse(req).map_err(|reason| {
        schema::tools().iter().find(|t| t["name"] == req.operation)
            .and_then(|t| protocol::tools::argument_hint(&req.input, &t["parameters"]))
            .unwrap_or_else(|| reason.to_owned())
    })?;
    let session = session::Session::bind(req)?;
    match session.invoke(input) {
        Ok(value) => {
            if req.operation == "terminal_open" {
                publisher.emit_surface(
                    Kind::Data,
                    "terminal.opened",
                    &json!({
                        "terminal":value["terminal"],"attach":value["attach"]
                    }),
                );
            }
            Ok(value)
        }
        // A missing executable, busy shell or stale handle is a usable tool result.
        Err(message) => {
            Ok(json!({"ok":false,"error":message,"unavailable":message==session::MISSING}))
        }
    }
}
fn run() -> i32 {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let output = if args == ["describe", "--json"] {
        write_json(&discovery())
    } else if args == ["--help"] {
        deliver(1, b"mrc-tool-tmux describe --json | invoke\n")
    } else if args == ["--version"] {
        deliver(1, format!("{} {VERSION}\n", COMPONENT).as_bytes())
    } else if args == ["invoke"] {
        let frame = mrc_invocation::archive::read_frame(&mut io::stdin().lock(), LIMIT + 1);
        let Some(req) = frame
            .ok()
            .and_then(|b| protocol::codec::decode::<Request>(&b[..b.len() - 1], LIMIT).ok())
        else {
            report(
                None,
                "invalid_request",
                "Expected one bounded component request",
                ErrorOutcome::Rejected,
            );
            return 2;
        };
        let publisher = mrc_output::Publisher::new(
            &req.output_targets,
            req.trace_id,
            COMPONENT,
            mrc_reporting::instance_id(),
        );
        let (result, code) = match invoke(&req, &publisher) {
            Ok(result) => (result, 0),
            Err(message) => {
                report(
                    Some(&req),
                    "invalid_request",
                    &message,
                    ErrorOutcome::Rejected,
                );
                (
                    json!({"result_complete":false,"error":{"code":"invalid_request","message":message}}),
                    2,
                )
            }
        };
        let mut product =
            json!({"protocol":"mrc-component","version":1,"trace_id":req.trace_id,"result":result});
        if let Some(id) = &req.request_id {
            product["request_id"] = json!(id);
        }
        publisher.emit(Kind::Result, &product);
        if req.result_delivery.is_stdout() && write_json(&product).is_err() {
            report(
                Some(&req),
                "output_delivery_failed",
                "Could not deliver the tool product",
                ErrorOutcome::DeliveryFailed,
            );
            return 3;
        }
        return code;
    } else {
        report(
            None,
            "invalid_cli",
            "Expected describe --json or invoke",
            ErrorOutcome::Rejected,
        );
        return 2;
    };
    if output.is_err() {
        report(
            None,
            "output_delivery_failed",
            "Could not write command output",
            ErrorOutcome::DeliveryFailed,
        );
        return 3;
    }
    0
}

fn main() {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("pane")) {
        std::process::exit(session::pane());
    }
    let code = run();
    std::process::exit(if mrc_reporting::delivery_failed() {
        3
    } else {
        code
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_contracts_decode() {
        let bytes = serde_json::to_vec(&discovery()).unwrap();
        protocol::codec::decode::<protocol::Discovery>(&bytes, LIMIT).unwrap();
        let tools = schema::tools();
        assert_eq!(tools.len(), 5);
        for tool in tools {
            let bytes = serde_json::to_vec(&tool).unwrap();
            protocol::codec::decode::<protocol::tools::Description>(&bytes, LIMIT).unwrap();
        }
    }
}
