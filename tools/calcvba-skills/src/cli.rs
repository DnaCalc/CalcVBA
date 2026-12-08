//! The `vbacli` command line: `vbacli <command-id> [positional…] [--param
//! value…]`, plus `list-commands`, `describe-command`, `quickstart`, `run`
//! and `mcp`.

use std::io::{IsTerminal, Read, Write};

use serde_json::{Map, Value, json};

use crate::catalog::{self, Ty};
use crate::envelope::{CommandError, Timings, Transport, envelope};
use crate::service::Router;

const HELP: &str = "vbacli: CalcVBA compiler tooling for agents (CalcVBASkills)

usage:
  vbacli <command-id> [positional...] [--param value...] [--workspace PATH]
  vbacli run <command-id> --input '{json}' | --input @file.json | --input -
  vbacli list-commands [--ids-only]
  vbacli describe-command <command-id>
  vbacli quickstart
  vbacli mcp                serve the slim MCP tool set over stdio
  vbacli service status|stop the warm calcvba-service vbacli uses
  vbacli --version

Every command prints one JSON envelope: {ok, command_id, version, data,
errors[{code,message}], timings, transport}. Output is compact when stdout
is not a terminal; --pretty indents it.

Commands run in calcvba-service, which vbacli starts next to itself and
which keeps the workspace loaded between calls (transport.mode `service`);
when it cannot start they run in process and transport.fallback says why.
CALCVBA_SERVICE=off runs them in process.";

/// Run the CLI; returns the process exit code.
pub fn main(args: Vec<String>) -> i32 {
    let stdout = std::io::stdout();
    let pretty_default = stdout.is_terminal();
    let mut args = args;
    let pretty = take_flag(&mut args, "--pretty") || pretty_default;
    let mut out = stdout.lock();
    let Some(verb) = args.first().cloned() else {
        let _ = writeln!(out, "{HELP}");
        return 0;
    };
    let rest = args[1..].to_vec();
    match verb.as_str() {
        "-h" | "--help" | "help" => {
            let _ = writeln!(out, "{HELP}");
            0
        }
        "-V" | "--version" | "version" => {
            let _ = writeln!(out, "vbacli {}", env!("CARGO_PKG_VERSION"));
            0
        }
        "mcp" => crate::mcp::serve(std::io::stdin().lock(), out),
        "service" => {
            let mut router = Router::from_env("cli");
            let (id, result) = match rest.first().map(String::as_str) {
                Some("status") | None => ("service.status", Ok(router.service_status())),
                Some("stop") => (
                    "service.stop",
                    Ok(json!({"stopped": router.stop_service()})),
                ),
                Some(other) => (
                    "service",
                    Err(CommandError::invalid(format!(
                        "`service {other}`: use `service status` or `service stop`"
                    ))),
                ),
            };
            let ok = result.is_ok();
            let transport = Transport {
                mode: "cli",
                workspace: None,
            };
            print(
                &mut out,
                &envelope(id, result, Timings::default(), &transport),
                pretty,
            );
            if ok { 0 } else { 1 }
        }
        _ => {
            let (id, input) = match parse(&verb, &rest) {
                Ok(parsed) => parsed,
                Err(error) => {
                    let envelope = envelope(
                        &verb,
                        Err(error),
                        Timings::default(),
                        &Transport {
                            mode: "cli",
                            workspace: None,
                        },
                    );
                    print(&mut out, &envelope, pretty);
                    return 1;
                }
            };
            let envelope = Router::from_env("cli").run(&id, &input);
            print(&mut out, &envelope, pretty);
            if envelope["ok"].as_bool() == Some(true) {
                0
            } else {
                1
            }
        }
    }
}

fn take_flag(args: &mut Vec<String>, flag: &str) -> bool {
    let before = args.len();
    args.retain(|a| a != flag);
    args.len() != before
}

fn print(out: &mut impl Write, envelope: &Value, pretty: bool) {
    let text = if pretty {
        serde_json::to_string_pretty(envelope)
    } else {
        serde_json::to_string(envelope)
    }
    .unwrap_or_default();
    let _ = writeln!(out, "{text}");
}

/// The command id and its JSON input from the command line.
pub fn parse(verb: &str, rest: &[String]) -> Result<(String, Value), CommandError> {
    match verb {
        "list-commands" => {
            let ids_only = rest.iter().any(|a| a == "--ids-only" || a == "--ids_only");
            return Ok((verb.to_string(), json!({ "ids_only": ids_only })));
        }
        "describe-command" => {
            let id = rest.first().cloned().unwrap_or_default();
            return Ok((verb.to_string(), json!({ "command_id": id })));
        }
        "quickstart" => return Ok((verb.to_string(), json!({}))),
        "run" => {
            let Some(id) = rest.first() else {
                return Err(CommandError::invalid("run needs a command id"));
            };
            let (_, input) = parse_for(id, &rest[1..])?;
            return Ok((id.clone(), input));
        }
        _ => {}
    }
    parse_for(verb, rest)
}

fn parse_for(id: &str, rest: &[String]) -> Result<(String, Value), CommandError> {
    let command = catalog::find(id);
    let mut input = Map::new();
    let mut flags = Map::new();
    let mut positionals = Vec::new();
    let mut i = 0;
    while i < rest.len() {
        let arg = &rest[i];
        if let Some(name) = arg.strip_prefix("--") {
            let (name, inline) = match name.split_once('=') {
                Some((n, v)) => (n.to_string(), Some(v.to_string())),
                None => (name.to_string(), None),
            };
            let name = name.replace('-', "_");
            let is_bool = command.is_some_and(|c| {
                c.params.iter().any(|p| {
                    p.ty == Ty::Bool && (p.name == name || p.aliases.contains(&name.as_str()))
                })
            });
            let value = match inline {
                Some(v) => v,
                None => match rest.get(i + 1) {
                    Some(next)
                        if !next.starts_with("--")
                            && (!is_bool
                                || matches!(
                                    next.to_ascii_lowercase().as_str(),
                                    "true" | "false"
                                )) =>
                    {
                        i += 1;
                        next.clone()
                    }
                    _ if is_bool => "true".to_string(),
                    _ => return Err(CommandError::invalid(format!("--{name} needs a value"))),
                },
            };
            if name == "input" {
                let text = read_input(&value)?;
                let parsed: Value = serde_json::from_str(&text)
                    .map_err(|e| CommandError::invalid(format!("--input is not JSON: {e}")))?;
                let Value::Object(map) = parsed else {
                    return Err(CommandError::invalid("--input must be a JSON object"));
                };
                input.extend(map);
            } else {
                flags.insert(name, Value::String(value));
            }
        } else {
            positionals.push(arg.clone());
        }
        i += 1;
    }
    if !positionals.is_empty() {
        let Some(command) = command else {
            return Ok((id.to_string(), Value::Object(input)));
        };
        let Some(form) = command
            .positional
            .iter()
            .find(|form| form.len() == positionals.len())
        else {
            return Err(CommandError::invalid(format!(
                "{} takes positionals {}; got {}",
                command.id,
                command
                    .positional
                    .iter()
                    .map(|f| format!("[{}]", f.join(" ")))
                    .collect::<Vec<_>>()
                    .join(" or "),
                positionals.len()
            )));
        };
        for (name, value) in form.iter().zip(positionals) {
            input.insert((*name).to_string(), Value::String(value));
        }
    }
    input.extend(flags);
    Ok((id.to_string(), Value::Object(input)))
}

fn read_input(value: &str) -> Result<String, CommandError> {
    if value == "-" {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .map_err(|e| CommandError::invalid(format!("cannot read stdin: {e}")))?;
        Ok(text)
    } else if let Some(path) = value.strip_prefix('@') {
        std::fs::read_to_string(path)
            .map_err(|e| CommandError::invalid(format!("cannot read {path}: {e}")))
    } else {
        Ok(value.to_string())
    }
}
