use std::time::{Duration, Instant};

use crate::api::schema::{
    AgentPromptParams, AgentReadParams, AgentRenameParams, AgentSendKeysParams, AgentStartParams,
    AgentTarget, AgentWaitParams, EmptyParams, ErrorBody, ErrorResponse, Method,
    PaneProcessInfoParams, PaneTarget, Request,
};

const AGENT_START_POLL_INTERVAL: Duration = Duration::from_millis(100);
const PANE_SHELL_READINESS_RETRY_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) mod bindings;
#[cfg(test)]
mod bindings_tests;

pub(crate) fn command() -> clap::Command {
    bindings::command()
}

pub(super) fn run_agent_command(args: &[String]) -> std::io::Result<i32> {
    use super::projection::ParseError;
    use bindings::Operation;

    // `explain` and `wait` historically treat a bare `help` operand after the target as help.
    let help_args;
    let args = match args.first().map(String::as_str) {
        Some(leaf @ ("explain" | "wait")) => {
            let operands = super::projection::operands(&command(), args);
            let skip = usize::from(leaf == "wait");
            if operands.iter().skip(skip).any(|operand| *operand == "help") {
                help_args = [leaf.to_owned(), "--help".to_owned()];
                &help_args[..]
            } else {
                args
            }
        }
        _ => args,
    };
    let operation = match super::projection::parse(
        command().bin_name("herdr agent"),
        args,
        bindings::from_matches,
    ) {
        Ok(operation) => operation,
        Err(ParseError::Clap(error)) => return super::print_clap_error(&error),
        Err(ParseError::Usage(message)) => {
            eprintln!("{message}");
            return Ok(2);
        }
        Err(ParseError::Io(error)) => return Err(error),
    };
    match operation {
        Operation::List => agent_list(),
        Operation::Get(params) => agent_get(params),
        Operation::Focus(params) => agent_focus(params),
        Operation::Read(params) => agent_read(params),
        Operation::SendKeys(params) => agent_send_keys(params),
        Operation::Rename(params) => agent_rename(params),
        Operation::Wait(params, options) => agent_wait(params, options),
        Operation::Prompt(params) => agent_prompt(params),
        Operation::Start(params, options) => agent_start(params, options),
        Operation::Attach(params) => agent_attach(params),
        Operation::Explain(params) => agent_explain(params),
    }
}

fn agent_explain(params: bindings::Explain) -> std::io::Result<i32> {
    let bindings::Explain {
        file,
        agent,
        json,
        verbose,
        target,
    } = params;

    let explain = if let Some(path) = file {
        if target.is_some() {
            eprintln!("usage: herdr agent explain --file PATH --agent LABEL [--json]");
            return Ok(2);
        }
        let Some(agent_label) = agent else {
            eprintln!("herdr agent explain --file requires --agent LABEL");
            return Ok(2);
        };
        let content = match std::fs::read_to_string(&path) {
            Ok(content) => content,
            Err(err) => {
                let response = ErrorResponse {
                    id: "cli:agent:explain".into(),
                    error: ErrorBody {
                        code: "agent_explain_file_read_failed".into(),
                        message: format!("failed to read agent explain file {path}: {err}"),
                    },
                };
                let response = serde_json::to_string(&response).map_err(std::io::Error::other)?;
                eprintln!("{response}");
                return Ok(1);
            }
        };
        crate::detect::manifest::explain_to_json_value(&crate::detect::manifest::explain_for_label(
            &agent_label,
            &content,
        ))
    } else {
        let Some(target) = target else {
            eprintln!("usage: herdr agent explain <target> [--json]");
            eprintln!("usage: herdr agent explain --file PATH --agent LABEL [--json]");
            return Ok(2);
        };
        if agent.is_some() {
            eprintln!("--agent is only valid with --file");
            return Ok(2);
        }

        let response = super::send_request(&Request {
            id: "cli:agent:explain".into(),
            method: Method::AgentExplain(AgentTarget {
                target: target.to_owned(),
            }),
        })?;
        if response.get("error").is_some() {
            eprintln!("{}", serde_json::to_string(&response).unwrap());
            return Ok(1);
        }
        response["result"]["explain"].clone()
    };

    if json {
        println!("{explain}");
    } else {
        print_agent_explain_text(&explain, verbose);
    }
    Ok(0)
}

fn print_agent_explain_text(explain: &serde_json::Value, verbose: bool) {
    println!("agent: {}", explain["agent"].as_str().unwrap_or("unknown"));
    println!("state: {}", explain["state"].as_str().unwrap_or("unknown"));
    println!(
        "manifest: {} {}",
        explain["manifest_source"].as_str().unwrap_or("none"),
        explain["manifest_version"].as_str().unwrap_or("unknown")
    );
    if let Some(rule) = explain["matched_rule"].as_object() {
        let rule_id = rule
            .get("id")
            .and_then(|value| value.as_str())
            .unwrap_or("-");
        println!(
            "rule: {} (region={} priority={})",
            rule_id,
            rule.get("region")
                .and_then(|value| value.as_str())
                .unwrap_or("-"),
            rule.get("priority")
                .and_then(|value| value.as_i64())
                .unwrap_or(0),
        );
        if let Some(preview) = matched_rule_region_preview(explain, rule_id) {
            println!("evidence: {preview:?}");
        }
    } else {
        println!("rule: none");
    }
    if let Some(reason) = explain["fallback_reason"].as_str() {
        println!("fallback_reason: {reason}");
    }
    if let Some(reason) = explain["screen_detection_skip_reason"].as_str() {
        println!("screen_detection_skip_reason: {reason}");
    }
    if let Some(reason) = explain["skipped_update_reason"].as_str() {
        println!("skipped_update_reason: {reason}");
    }
    if let Some(warning) = explain["warning"].as_str() {
        println!("warning: {warning}");
    }

    if !verbose {
        return;
    }

    println!(
        "visible: idle={} blocker={} working={}",
        explain["visible_idle"].as_bool().unwrap_or(false),
        explain["visible_blocker"].as_bool().unwrap_or(false),
        explain["visible_working"].as_bool().unwrap_or(false)
    );
    println!(
        "cached_remote_version: {}",
        explain["cached_remote_version"].as_str().unwrap_or("none")
    );
    println!(
        "local_override_shadowing_remote: {}",
        explain["local_override_shadowing_remote"]
            .as_bool()
            .unwrap_or(false)
    );
    if let Some(status) = explain["remote_update_status"].as_str() {
        println!("remote_update_status: {status}");
    }
    if let Some(error) = explain["remote_update_error"].as_str() {
        println!("remote_update_error: {error}");
    }
    if let Some(evaluated_rules) = explain["evaluated_rules"]
        .as_array()
        .filter(|rules| !rules.is_empty())
    {
        println!("evaluated_rules:");
        for rule in evaluated_rules {
            println!(
                "  {} {} priority={} region={} state={}",
                if rule["matched"].as_bool().unwrap_or(false) {
                    "✓"
                } else {
                    "✗"
                },
                rule["id"].as_str().unwrap_or("-"),
                rule["priority"].as_i64().unwrap_or(0),
                rule["region"].as_str().unwrap_or("-"),
                rule["state"].as_str().unwrap_or("unknown")
            );
            let evidence = &rule["evidence"];
            println!(
                "    matchers: contains={:?} regex={:?} line_regex={:?} all={} any={} not={}",
                evidence["contains"],
                evidence["regex"],
                evidence["line_regex"],
                evidence["all_count"].as_u64().unwrap_or(0),
                evidence["any_count"].as_u64().unwrap_or(0),
                evidence["not_count"].as_u64().unwrap_or(0)
            );
            println!(
                "    region: bytes={} preview={:?}",
                evidence["region_bytes"].as_u64().unwrap_or(0),
                evidence["region_preview"].as_str().unwrap_or("")
            );
        }
    }
}

fn matched_rule_region_preview<'a>(
    explain: &'a serde_json::Value,
    rule_id: &str,
) -> Option<&'a str> {
    explain["evaluated_rules"]
        .as_array()?
        .iter()
        .find(|rule| rule["id"].as_str() == Some(rule_id))?["evidence"]["region_preview"]
        .as_str()
        .filter(|preview| !preview.is_empty())
}

fn agent_start(params: AgentStartParams, options: bindings::StartOptions) -> std::io::Result<i32> {
    let AgentStartParams {
        name,
        kind,
        pane_id,
        args: agent_args,
        timeout_ms,
    } = params;
    let prompt = match options
        .prompt_file
        .as_deref()
        .map(read_prompt_file)
        .transpose()
    {
        Ok(prompt) => prompt,
        Err(error) => return super::print_response(&error),
    };
    let Some(expected_kind) = crate::detect::parse_agent_label(&kind) else {
        eprintln!("unsupported interactive agent kind: {kind}");
        return Ok(2);
    };
    let expected_kind = crate::detect::agent_label(expected_kind).to_string();
    let timeout = Duration::from_millis(timeout_ms.unwrap_or(30_000));
    let retryable_timeout = timeout > crate::app::AGENT_START_SETTLE_DELAY
        && timeout <= crate::app::MAX_AGENT_START_TIMEOUT;
    let pinned_terminal_id = pane_terminal_id(&pane_id)?;
    let mut retry_deadline = None;
    let mut previous_busy_response = None;
    let mut response = loop {
        if let Some(previous_busy_response) = previous_busy_response.as_ref() {
            let retry_expired = retry_deadline.is_some_and(|deadline| Instant::now() >= deadline);
            if retry_expired
                || pane_terminal_id(&pane_id)? != pinned_terminal_id
                || !pane_shell_is_initializing(&pane_id)?
            {
                return super::print_response(previous_busy_response);
            }
        }

        let response = super::send_request(&Request {
            id: "cli:agent:start".into(),
            method: Method::AgentStart(AgentStartParams {
                name: name.clone(),
                kind: kind.clone(),
                pane_id: pane_id.clone(),
                args: agent_args.clone(),
                timeout_ms,
            }),
        })?;
        if response.get("error").is_none() {
            break response;
        }
        if response["error"]["code"].as_str() != Some("agent_pane_busy")
            || !retryable_timeout
            || pinned_terminal_id.is_none()
            || pane_terminal_id(&pane_id)? != pinned_terminal_id
            || !pane_shell_is_initializing(&pane_id)?
        {
            return super::print_response(&response);
        }

        let deadline = *retry_deadline
            .get_or_insert_with(|| Instant::now() + PANE_SHELL_READINESS_RETRY_TIMEOUT);
        previous_busy_response = Some(response);
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            if let Some(previous_busy_response) = previous_busy_response.as_ref() {
                return super::print_response(previous_busy_response);
            }
        }
        std::thread::sleep(AGENT_START_POLL_INTERVAL.min(remaining));
    };

    let Some(expected_terminal_id) = response["result"]["agent"]["terminal_id"].as_str() else {
        return super::print_response(&cli_agent_error(
            "cli:agent:start",
            "agent_start_failed",
            "agent start response did not include terminal_id",
        ));
    };
    if pinned_terminal_id
        .as_deref()
        .is_some_and(|pinned| pinned != expected_terminal_id)
    {
        return super::print_response(&agent_name_lost_error("cli:agent:start", &name));
    }
    let waited = wait_for_named_agent(
        &name,
        &pane_id,
        timeout,
        &expected_kind,
        expected_terminal_id,
    );
    match waited {
        Ok(Ok(agent)) => {
            response["result"]["agent"] = agent;
            match prompt {
                Some(text) => prompt_started_agent(response, &name, text),
                None => super::print_response(&response),
            }
        }
        Ok(Err(error)) => super::print_response(&error),
        Err(err) => {
            print_agent_transport_error(err, "cli:agent:start", "agent_start_transport_failed")
        }
    }
}

/// Reads `--prompt-file` before `agent.start`, so an unusable file starts nothing.
fn read_prompt_file(path: &str) -> Result<String, serde_json::Value> {
    let text = std::fs::read_to_string(path).map_err(|err| {
        cli_agent_error(
            "cli:agent:start",
            "agent_prompt_file_read_failed",
            format!("failed to read prompt file {path}: {err}"),
        )
    })?;
    let text = text.trim_end_matches(['\n', '\r']);
    if text.is_empty() {
        return Err(cli_agent_error(
            "cli:agent:start",
            "agent_prompt_file_empty",
            format!("prompt file {path} is empty"),
        ));
    }
    Ok(text.to_owned())
}

/// Submits the `--prompt-file` text to the started agent without waiting. Its errors keep
/// the `cli:agent:start:prompt` id, which tells them apart from a failed start.
fn prompt_started_agent(
    mut started: serde_json::Value,
    name: &str,
    text: String,
) -> std::io::Result<i32> {
    let request_id = "cli:agent:start:prompt";
    let prompted = super::send_request(&Request {
        id: request_id.into(),
        method: Method::AgentPrompt(AgentPromptParams {
            target: name.to_owned(),
            text,
            wait: None,
        }),
    });
    let mut prompted = match prompted {
        Ok(prompted) => prompted,
        Err(err) => {
            return print_agent_transport_error(err, request_id, "agent_prompt_transport_failed")
        }
    };
    if prompted.get("error").is_some() {
        let message = prompted["error"]["message"].as_str().unwrap_or_default();
        prompted["error"]["message"] =
            format!("agent {name} is started, but its prompt failed: {message}").into();
        return super::print_response(&prompted);
    }
    started["result"]["prompted"] = serde_json::Value::Bool(true);
    super::print_response(&started)
}

fn agent_list() -> std::io::Result<i32> {
    super::print_response(&super::send_request(&Request {
        id: "cli:agent:list".into(),
        method: Method::AgentList(EmptyParams::default()),
    })?)
}

fn agent_get(params: AgentTarget) -> std::io::Result<i32> {
    super::print_response(&super::send_request(&Request {
        id: "cli:agent:get".into(),
        method: Method::AgentGet(params),
    })?)
}

fn agent_focus(params: AgentTarget) -> std::io::Result<i32> {
    super::print_response(&super::send_request(&Request {
        id: "cli:agent:focus".into(),
        method: Method::AgentFocus(params),
    })?)
}

fn agent_attach(params: bindings::Attach) -> std::io::Result<i32> {
    let bindings::Attach { target, takeover } = params;

    let response = resolve_agent_target(&target, "cli:agent:attach:resolve")?;
    if response.get("error").is_some() {
        eprintln!("{}", serde_json::to_string(&response).unwrap());
        return Ok(1);
    }
    let Some(terminal_id) = response["result"]["agent"]["terminal_id"].as_str() else {
        eprintln!("agent attach failed: response did not include terminal_id");
        return Ok(1);
    };
    crate::client::run_terminal_attach(terminal_id.to_owned(), takeover)?;
    Ok(0)
}

fn agent_wait(mut params: AgentWaitParams, options: bindings::WaitOptions) -> std::io::Result<i32> {
    if options.next {
        let response = resolve_agent_target(&params.target, "cli:agent:wait")?;
        if response.get("error").is_some() {
            return super::print_response(&response);
        }
        let Some(seq) = response["result"]["agent"]["state_change_seq"].as_u64() else {
            return super::print_response(&cli_agent_error(
                "cli:agent:wait",
                "agent_wait_after_seq_unsupported",
                "server did not report the agent's state_change_seq, so --next cannot work",
            ));
        };
        params.after_state_change_seq = Some(seq);
    }
    let after_state_change_seq = params.after_state_change_seq;
    let response = super::send_request(&Request {
        id: "cli:agent:wait".into(),
        method: Method::AgentWait(params),
    })?;
    super::print_response(&agent_wait_after_seq_guard(
        response,
        after_state_change_seq,
    ))
}

/// A server without `after_state_change_seq` ignores it and can report a match at or
/// before the baseline; report that instead of a success the caller did not ask for.
fn agent_wait_after_seq_guard(
    response: serde_json::Value,
    after_state_change_seq: Option<u64>,
) -> serde_json::Value {
    let Some(baseline) = after_state_change_seq else {
        return response;
    };
    if response.get("error").is_some() {
        return response;
    }
    let seq = response["result"]["agent"]["state_change_seq"].as_u64();
    if seq.is_some_and(|seq| seq > baseline) {
        return response;
    }
    let seq = seq.map_or_else(|| "none".to_owned(), |seq| seq.to_string());
    cli_agent_error(
        "cli:agent:wait",
        "agent_wait_after_seq_unsupported",
        format!(
            "server ignored --after-seq {baseline}: it returned state_change_seq {seq}; update and restart the herdr server"
        ),
    )
}

fn wait_for_named_agent(
    name: &str,
    fallback_pane_id: &str,
    timeout: Duration,
    expected_kind: &str,
    expected_terminal_id: &str,
) -> std::io::Result<Result<serde_json::Value, serde_json::Value>> {
    let deadline = Instant::now().checked_add(timeout);
    let mut first_poll = true;
    loop {
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            // Let the server reconcile its matching startup deadline before
            // returning so the pending name is immediately reusable.
            let _ = resolve_agent_target_unchecked(name, "cli:agent:start:timeout");
            return Ok(Err(agent_wait_timeout()));
        }
        let poll_id = "cli:agent:start";
        let mut response = if first_poll {
            first_poll = false;
            resolve_agent_target(name, poll_id)?
        } else {
            resolve_agent_target_unchecked(name, poll_id)?
        };
        if response.get("error").is_some() {
            response = resolve_agent_target_unchecked(fallback_pane_id, poll_id)?;
            if response.get("error").is_some() {
                std::thread::sleep(AGENT_START_POLL_INTERVAL);
                continue;
            }
        }
        let agent = &response["result"]["agent"];
        let outcome = if agent["terminal_id"].as_str() != Some(expected_terminal_id) {
            Some(Err(agent_name_lost_error("cli:agent:start", name)))
        } else if let Some(actual) = agent["agent"]
            .as_str()
            .filter(|actual| *actual != expected_kind)
        {
            Some(Err(cli_agent_error(
                "cli:agent:start",
                "agent_kind_mismatch",
                format!("expected {expected_kind}, detected {actual}"),
            )))
        } else if agent["name"].as_str() != Some(name) {
            Some(Err(agent_name_lost_error("cli:agent:start", name)))
        } else {
            match agent["agent_status"].as_str() {
                Some("blocked") => Some(Err(cli_agent_error(
                    "cli:agent:start",
                    "agent_not_ready",
                    format!("agent {name} is blocked during startup and is not ready for prompts"),
                ))),
                Some("unknown")
                    if expected_kind == "codex"
                        && agent["interactive_ready"].as_bool() == Some(true) =>
                {
                    Some(Ok(agent.clone()))
                }
                Some("working" | "unknown") => None,
                Some("idle" | "done") if agent["interactive_ready"].as_bool() == Some(true) => {
                    Some(Ok(agent.clone()))
                }
                Some("idle" | "done") if !agent["launch_pending"].as_bool().unwrap_or(false) => {
                    Some(Err(cli_agent_error(
                        "cli:agent:start",
                        "agent_start_failed",
                        "agent process exited before becoming interactive",
                    )))
                }
                _ => None,
            }
        };
        if let Some(outcome) = outcome {
            return Ok(outcome);
        }
        std::thread::sleep(AGENT_START_POLL_INTERVAL);
    }
}

fn pane_terminal_id(pane_id: &str) -> std::io::Result<Option<String>> {
    let response = super::send_request(&Request {
        id: "cli:agent:start:pane".into(),
        method: Method::PaneGet(PaneTarget {
            pane_id: pane_id.to_owned(),
        }),
    })?;
    Ok(response["result"]["pane"]["terminal_id"]
        .as_str()
        .map(str::to_owned))
}

fn pane_shell_is_initializing(pane_id: &str) -> std::io::Result<bool> {
    let response = super::send_request(&Request {
        id: "cli:agent:start:process_info".into(),
        method: Method::PaneProcessInfo(PaneProcessInfoParams {
            pane_id: Some(pane_id.to_owned()),
        }),
    })?;
    Ok(process_info_shows_shell_initialization(
        &response["result"]["process_info"],
    ))
}

#[cfg(unix)]
fn process_info_shows_shell_initialization(process_info: &serde_json::Value) -> bool {
    let Some(shell_pid) = process_info["shell_pid"].as_u64() else {
        return false;
    };
    if process_info["foreground_process_group_id"].as_u64() != Some(shell_pid) {
        return false;
    }
    process_info["foreground_processes"]
        .as_array()
        .is_some_and(|processes| {
            processes.iter().any(|process| {
                process["pid"].as_u64() == Some(shell_pid)
                    && (process["name"]
                        .as_str()
                        .is_some_and(crate::platform::is_pane_shell_process_name)
                        || process["argv"]
                            .as_array()
                            .and_then(|argv| argv.first())
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(crate::platform::is_pane_shell_process_name))
            })
        })
}

// Windows exposes no foreground process group, so shell initialization is not
// observable and a busy `agent.start` is not retried there.
#[cfg(not(unix))]
fn process_info_shows_shell_initialization(_process_info: &serde_json::Value) -> bool {
    false
}

fn agent_name_lost_error(request_id: &str, expected_name: &str) -> serde_json::Value {
    cli_agent_error(
        request_id,
        "agent_name_not_found",
        format!("named agent {expected_name} no longer owns the target terminal"),
    )
}

fn print_agent_transport_error(
    err: std::io::Error,
    request_id: &str,
    code: &str,
) -> std::io::Result<i32> {
    if super::protocol_mismatch_was_reported(&err) {
        return Ok(1);
    }
    // A dead-server marker reaches here from `send_request` in the agent
    // startup path; surface its deferred response exactly once instead of
    // printing a second, generic transport-error line.
    if let Some(response) = super::server_not_running_reported_response(&err) {
        let value = serde_json::to_value(response).map_err(std::io::Error::other)?;
        return super::print_response(&value);
    }
    super::print_response(&cli_agent_error(request_id, code, err.to_string()))
}

fn agent_wait_timeout() -> serde_json::Value {
    cli_agent_error(
        "cli:agent:start",
        "timeout",
        "timed out waiting for agent startup",
    )
}

fn cli_agent_error(id: &str, code: &str, message: impl Into<String>) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "error": { "code": code, "message": message.into() }
    })
}

fn resolve_agent_target(target: &str, request_id: &str) -> std::io::Result<serde_json::Value> {
    super::send_request(&agent_get_request(target, request_id))
}

fn resolve_agent_target_unchecked(
    target: &str,
    request_id: &str,
) -> std::io::Result<serde_json::Value> {
    super::send_request_unchecked(&agent_get_request(target, request_id))
}

fn agent_get_request(target: &str, request_id: &str) -> Request {
    Request {
        id: request_id.into(),
        method: Method::AgentGet(AgentTarget {
            target: target.to_owned(),
        }),
    }
}

fn agent_rename(params: AgentRenameParams) -> std::io::Result<i32> {
    super::print_response(&super::send_request(&Request {
        id: "cli:agent:rename".into(),
        method: Method::AgentRename(params),
    })?)
}

fn agent_prompt(params: AgentPromptParams) -> std::io::Result<i32> {
    let response = super::send_request(&Request {
        id: "cli:agent:prompt".into(),
        method: Method::AgentPrompt(params),
    })?;
    super::print_response(&response)
}

fn agent_send_keys(params: AgentSendKeysParams) -> std::io::Result<i32> {
    super::print_response(&super::send_request(&Request {
        id: "cli:agent:send-keys".into(),
        method: Method::AgentSendKeys(params),
    })?)
}

fn agent_read(params: AgentReadParams) -> std::io::Result<i32> {
    let response = super::send_request(&Request {
        id: "cli:agent:read".into(),
        method: Method::AgentRead(params),
    })?;
    super::print_read_response(&response)
}

#[cfg(test)]
mod tests {
    use super::{agent_wait_after_seq_guard, read_prompt_file};

    fn waited(state_change_seq: u64) -> serde_json::Value {
        serde_json::json!({
            "id": "cli:agent:wait",
            "result": {"type": "agent_info", "agent": {"agent_status": "idle", "state_change_seq": state_change_seq}}
        })
    }

    #[test]
    fn agent_wait_after_seq_guard_rejects_a_match_at_or_before_the_baseline() {
        for seq in [4, 5] {
            let guarded = agent_wait_after_seq_guard(waited(seq), Some(5));
            assert_eq!(guarded["id"], "cli:agent:wait");
            assert_eq!(guarded["error"]["code"], "agent_wait_after_seq_unsupported");
            assert!(guarded.get("result").is_none());
        }
        let missing = serde_json::json!({"id": "cli:agent:wait", "result": {"agent": {}}});
        assert_eq!(
            agent_wait_after_seq_guard(missing, Some(0))["error"]["code"],
            "agent_wait_after_seq_unsupported"
        );
        assert_eq!(agent_wait_after_seq_guard(waited(6), Some(5)), waited(6));
        assert_eq!(agent_wait_after_seq_guard(waited(5), None), waited(5));
        let timeout = serde_json::json!({"id": "cli:agent:wait", "error": {"code": "timeout", "message": "m"}});
        assert_eq!(
            agent_wait_after_seq_guard(timeout.clone(), Some(5)),
            timeout
        );
    }

    struct TempDir(std::path::PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn prompt_file_must_be_readable_and_non_empty() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = TempDir(
            std::env::temp_dir().join(format!("herdr-prompt-file-{}-{nanos}", std::process::id())),
        );
        std::fs::create_dir(&dir.0).unwrap();
        let path = |name: &str| dir.0.join(name).to_string_lossy().into_owned();

        let missing = read_prompt_file(&path("missing.md")).unwrap_err();
        assert_eq!(missing["id"], "cli:agent:start");
        assert_eq!(missing["error"]["code"], "agent_prompt_file_read_failed");

        std::fs::write(path("blank.md"), "\n\r\n").unwrap();
        assert_eq!(
            read_prompt_file(&path("blank.md")).unwrap_err()["error"]["code"],
            "agent_prompt_file_empty"
        );

        std::fs::write(path("brief.md"), "  line one\n\nline two\r\n\n").unwrap();
        assert_eq!(
            read_prompt_file(&path("brief.md")).unwrap(),
            "  line one\n\nline two"
        );
    }
}
