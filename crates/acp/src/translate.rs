//! Pure translation of ACP session updates into the runner's session
//! events, with the per-session bookkeeping it needs (tool names, text).

use agent_client_protocol::schema::v1::{
    ContentBlock, PermissionOptionKind, RequestPermissionRequest, SessionUpdate,
    StopReason as AcpStop, ToolCallContent, ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields,
    ToolKind, Usage as AcpUsage,
};
use std::collections::HashMap;
use tenaz_core::session::{PermissionOption, SessionEvent, StopReason, ToolEffect, Usage};

/// A tool call the agent announced that has not run yet.
#[derive(Debug)]
struct Pending {
    name: String,
    /// The latest input the agent sent for it.
    args: serde_json::Value,
    /// What its latest `kind` says it does to files.
    effect: Option<ToolEffect>,
}

/// The most of a call's printed output kept as its result: the tail.
/// 16 KiB is about 4,100 tokens by `approx_tokens` (bytes / 4), half the
/// watchdog's default big-output size (`bigOutputTokens`, 8000), so a
/// cut output does not set off that check: Codex shows its model its own
/// shortened view, not all of it (not checked how much).
const MAX_PRINTED: usize = 16 * 1024;

/// A reported call that has not ended.
#[derive(Debug)]
struct Running {
    name: String,
    /// What it printed, when the agent sends that as
    /// `_meta.terminal_output_delta` and not as content. `codex-acp` does,
    /// with a `terminal` content block, even to a client without
    /// terminals. It is the call's result when the end brings no content,
    /// and no `rawOutput` other than an exit code.
    printed: String,
    /// The bytes cut from the front of `printed`.
    cut: usize,
}

impl Running {
    fn new(name: String) -> Self {
        Self {
            name,
            printed: String::new(),
            cut: 0,
        }
    }

    /// Adds output. The front is cut only past twice the cap, so a long
    /// output is not shifted on every delta.
    fn print(&mut self, delta: &str) {
        self.printed.push_str(delta);
        if self.printed.len() > 2 * MAX_PRINTED {
            self.keep_tail();
        }
    }

    /// Cuts `printed` to its last [`MAX_PRINTED`] bytes, at a character.
    fn keep_tail(&mut self) {
        let Some(mut from) = self.printed.len().checked_sub(MAX_PRINTED) else {
            return;
        };
        while !self.printed.is_char_boundary(from) {
            from += 1;
        }
        self.printed.drain(..from);
        self.cut += from;
    }

    /// Its name, and what it printed with a note of the bytes cut.
    fn finish(mut self) -> (String, Option<String>) {
        self.keep_tail();
        let printed = (!self.printed.is_empty()).then(|| match self.cut {
            0 => self.printed,
            cut => format!("[{cut} bytes cut]\n{}", self.printed),
        });
        (self.name, printed)
    }
}

/// Session state the translation depends on.
#[derive(Debug, Default)]
pub struct Translator {
    /// Calls announced as pending, by id. Such a call is reported only when
    /// it is about to run (its permission request, `in_progress` or its
    /// end), with the latest input: `OpenCode` and Qwen Code announce a call
    /// before its input is complete (`bash` with only `cwd`, a read with
    /// `{}`) and send the input with `in_progress`; fx sends it whole. Loop
    /// checks then see what the call really does.
    announced: HashMap<String, Pending>,
    /// Reported calls, by id, until they end.
    running: HashMap<String, Running>,
    text: String,
    thinking_chars: usize,
    first_token_sent: bool,
    /// `used` from the agent's last `usage_update`.
    pub last_used: Option<u64>,
    /// The agent talks to its vendor's own backend: its figure is its
    /// context, not tokens the run spent (ADR 0054).
    unmetered: bool,
}

impl Translator {
    pub fn new() -> Self {
        Self::default()
    }

    /// A translator for an agent whose tokens the run does not count.
    pub fn unmetered() -> Self {
        Self {
            unmetered: true,
            ..Self::default()
        }
    }

    /// Events for one `session/update`.
    pub fn update(&mut self, update: &SessionUpdate) -> Vec<SessionEvent> {
        match update {
            SessionUpdate::ToolCall(call) => {
                let id = call.tool_call_id.to_string();
                // A call announced again is the same call: what earlier
                // updates sent is kept, and a running call stays running.
                if !self.running.contains_key(&id) {
                    self.announced.entry(id).or_insert_with(|| Pending {
                        name: call.title.clone(),
                        args: serde_json::Value::Null,
                        effect: None,
                    });
                }
                self.tool_call_update(&ToolCallUpdate::from(call.clone()))
            }
            SessionUpdate::ToolCallUpdate(update) => self.tool_call_update(update),
            SessionUpdate::AgentMessageChunk(chunk) => {
                if let ContentBlock::Text(text) = &chunk.content {
                    self.text.push_str(&text.text);
                }
                self.first_token()
            }
            SessionUpdate::AgentThoughtChunk(chunk) => {
                if let ContentBlock::Text(text) = &chunk.content {
                    self.thinking_chars += text.text.chars().count();
                }
                self.first_token()
            }
            SessionUpdate::UsageUpdate(usage) => {
                self.last_used = Some(usage.used);
                Vec::new()
            }
            SessionUpdate::CompactionUpdate(_) => vec![SessionEvent::CompactionStart {
                reason: "agent compaction".to_owned(),
            }],
            _ => Vec::new(),
        }
    }

    fn tool_call_update(&mut self, update: &ToolCallUpdate) -> Vec<SessionEvent> {
        let id = update.tool_call_id.to_string();
        self.refresh(&id, &update.fields);
        // `None` and `pending` leave the call as it is; any other status,
        // `in_progress` or one a later protocol adds, runs it.
        let started = match update.fields.status {
            None | Some(ToolCallStatus::Pending) => None,
            Some(_) => self.start(&id),
        };
        // Output on the update that starts or ends a call is the call's too.
        if let (Some(delta), Some(call)) =
            (terminal_output_delta(update), self.running.get_mut(&id))
        {
            call.print(delta);
        }
        let ended = match update.fields.status {
            Some(status @ (ToolCallStatus::Completed | ToolCallStatus::Failed)) => {
                self.end(&id, &update.fields, status == ToolCallStatus::Failed)
            }
            _ => None,
        };
        started.into_iter().chain(ended).collect()
    }

    /// Takes the name and input an update brings for a pending call. A new
    /// title is ignored: it describes the call for people (`ReadFile:
    /// a.txt`), and the loop checks need a name that stays the same.
    fn refresh(&mut self, id: &str, fields: &ToolCallUpdateFields) {
        if let Some(call) = self.announced.get_mut(id) {
            if let Some(name) = &fields.name {
                call.name.clone_from(name);
            }
            if let Some(input) = &fields.raw_input {
                call.args.clone_from(input);
            }
            // A later `other` (the default) does not undo a declared effect.
            if let Some(declared) = fields.kind.and_then(effect) {
                call.effect = Some(declared);
            }
        }
    }

    /// The start of a pending call, which then runs.
    fn start(&mut self, id: &str) -> Option<SessionEvent> {
        let call = self.announced.remove(id)?;
        self.running
            .insert(id.to_owned(), Running::new(call.name.clone()));
        Some(SessionEvent::ToolCallStart {
            id: id.to_owned(),
            name: call.name,
            args: call.args,
            effect: call.effect,
        })
    }

    /// The end of a running call. Any other call was never reported as
    /// started (a pending one its prompt's end forgot), so it has no end.
    fn end(
        &mut self,
        id: &str,
        fields: &ToolCallUpdateFields,
        is_error: bool,
    ) -> Option<SessionEvent> {
        let (name, printed) = self.running.remove(id)?.finish();
        let raw_output = fields.raw_output.as_ref();
        let exit_code = raw_output.and_then(exit_code_only);
        let result_text = fields
            .content
            .as_ref()
            .map(|c| content_text(c))
            .filter(|t| !t.is_empty())
            .or_else(|| {
                raw_output
                    .filter(|_| exit_code.is_none())
                    .map(ToString::to_string)
            })
            .unwrap_or_else(|| {
                with_exit_note(
                    printed.unwrap_or_default(),
                    exit_code.and_then(serde_json::Value::as_i64),
                )
            });
        Some(SessionEvent::ToolCallEnd {
            id: id.to_owned(),
            name: fields.name.clone().unwrap_or(name),
            result_text,
            is_error,
        })
    }

    fn first_token(&mut self) -> Vec<SessionEvent> {
        if self.first_token_sent {
            Vec::new()
        } else {
            self.first_token_sent = true;
            vec![SessionEvent::FirstToken]
        }
    }

    /// The events of one model request's end, from the proxy's usage.
    pub fn request_end(
        &mut self,
        usage: Usage,
        stop_reason: StopReason,
        error_message: Option<String>,
        server: Option<tenaz_core::session::ServerTimings>,
        sent: Option<tenaz_core::session::RequestSettings>,
    ) -> Vec<SessionEvent> {
        let text = std::mem::take(&mut self.text);
        let thinking_chars = std::mem::take(&mut self.thinking_chars);
        self.first_token_sent = false;
        vec![
            SessionEvent::MessageEnd {
                server,
                sent,
                usage,
                stop_reason,
                error_message,
                thinking_chars,
                text,
            },
            SessionEvent::TurnEnd,
        ]
    }

    /// The events when the agent finishes the prompt. Without a proxy feed,
    /// the whole prompt is one turn, whose `usage` is the agent's figure
    /// `used`. For an unmetered agent the turn's `usage` is zero, then come
    /// what its answer says the prompt `spent` (`AgentSpent`, ADR 0057) and
    /// `used` as its context (`ContextUsed`). `spent` is read only for an
    /// unmetered agent: another's tokens are the engine's to count.
    /// A call still pending never ran, and is forgotten without a report.
    /// Message text that arrived after the last request ended (`dsh`
    /// sends it so) is kept as late text of that message.
    pub fn prompt_end(
        &mut self,
        stop: AcpStop,
        request_seen: bool,
        spent: Option<&AcpUsage>,
    ) -> Vec<SessionEvent> {
        self.announced.clear();
        let aborted = stop == AcpStop::Cancelled;
        let mut events = Vec::new();
        if !request_seen {
            let used = self.last_used.unwrap_or(0);
            let usage = Usage {
                input: if self.unmetered { 0 } else { used },
                ..Default::default()
            };
            events.extend(self.request_end(usage, stop_reason(stop), None, None, None));
            if self.unmetered {
                events.extend(unmetered_figures(used, spent));
            }
        } else if !self.text.is_empty() {
            events.push(SessionEvent::LateText {
                text: std::mem::take(&mut self.text),
            });
        }
        events.push(SessionEvent::Settled { aborted });
        events
    }

    /// The events of a permission request: the start of its call, if not
    /// yet reported (with the request's input, the latest), then the request.
    pub fn permission_events(&mut self, request: &RequestPermissionRequest) -> Vec<SessionEvent> {
        let id = request.tool_call.tool_call_id.to_string();
        self.refresh(&id, &request.tool_call.fields);
        let start = self.start(&id);
        // The request names the call as its start did, not by its title.
        let (tool, args) = match &start {
            Some(SessionEvent::ToolCallStart { name, args, .. }) => {
                (Some(name.clone()), Some(args.clone()))
            }
            _ => (self.running.get(&id).map(|call| call.name.clone()), None),
        };
        let mut events: Vec<_> = start.into_iter().collect();
        events.push(Self::permission(request, tool, args));
        events
    }

    /// A permission request as the runner sees it. `tool` and `args` are
    /// the call's name and input as the translator knows them; for a call
    /// already running it keeps only the name.
    fn permission(
        request: &RequestPermissionRequest,
        tool: Option<String>,
        args: Option<serde_json::Value>,
    ) -> SessionEvent {
        let fields = &request.tool_call.fields;
        SessionEvent::PermissionRequest {
            id: request.tool_call.tool_call_id.to_string(),
            tool: tool
                .or_else(|| fields.name.clone())
                .or_else(|| fields.title.clone())
                .unwrap_or_default(),
            args: args
                .or_else(|| fields.raw_input.clone())
                .unwrap_or(serde_json::Value::Null),
            options: request
                .options
                .iter()
                .map(|o| PermissionOption {
                    id: o.option_id.to_string(),
                    kind: kind_name(o.kind).to_owned(),
                    name: o.name.clone(),
                })
                .collect(),
        }
    }
}

/// The reasoning text an update carries, if it is a thought chunk.
pub fn thought_text(update: &SessionUpdate) -> Option<&str> {
    match update {
        SessionUpdate::AgentThoughtChunk(chunk) => match &chunk.content {
            ContentBlock::Text(text) => Some(&text.text),
            _ => None,
        },
        _ => None,
    }
}

/// What an ACP tool kind does to files: `read` reads, `edit` writes.
/// `delete` and `move` are left out: no agent has sent them to Tenaz. Any other kind says nothing, and the
/// watchdog then goes by the call's name (ADR 0021).
fn effect(kind: ToolKind) -> Option<ToolEffect> {
    match kind {
        ToolKind::Read => Some(ToolEffect::Read),
        ToolKind::Edit => Some(ToolEffect::Write),
        _ => None,
    }
}

fn kind_name(kind: PermissionOptionKind) -> &'static str {
    match kind {
        PermissionOptionKind::AllowOnce => "allow_once",
        PermissionOptionKind::AllowAlways => "allow_always",
        PermissionOptionKind::RejectOnce => "reject_once",
        PermissionOptionKind::RejectAlways => "reject_always",
        _ => "other",
    }
}

/// The option to pick for a decision: allow once, else allow always; reject once, else reject always.
pub fn choose_option(
    options: &[agent_client_protocol::schema::v1::PermissionOption],
    allow: bool,
) -> Option<agent_client_protocol::schema::v1::PermissionOptionId> {
    let wanted: [PermissionOptionKind; 2] = if allow {
        [
            PermissionOptionKind::AllowOnce,
            PermissionOptionKind::AllowAlways,
        ]
    } else {
        [
            PermissionOptionKind::RejectOnce,
            PermissionOptionKind::RejectAlways,
        ]
    };
    wanted
        .iter()
        .find_map(|kind| options.iter().find(|o| o.kind == *kind))
        .map(|o| o.option_id.clone())
}

/// A call's result as text. A diff is named by its path, not copied:
/// agents such as Qwen Code send the whole file before and after, which
/// would count as a big output.
fn content_text(content: &[ToolCallContent]) -> String {
    content
        .iter()
        .filter_map(|c| match c {
            ToolCallContent::Content(inner) => match &inner.content {
                ContentBlock::Text(text) => Some(text.text.clone()),
                _ => None,
            },
            ToolCallContent::Diff(diff) => Some(format!("wrote {}\n", diff.path.display())),
            _ => None,
        })
        .collect::<String>()
}

/// The exit code, when a call's `rawOutput` is that alone. `codex-acp`
/// ends a read, search or list command so, its output sent as printed
/// output: the code is not the output.
fn exit_code_only(raw_output: &serde_json::Value) -> Option<&serde_json::Value> {
    match raw_output.as_object()? {
        fields if fields.len() == 1 => fields.get("exit_code"),
        _ => None,
    }
}

/// What a call printed, with a line of its own for an exit code other
/// than 0, which the output may not show.
fn with_exit_note(mut printed: String, exit_code: Option<i64>) -> String {
    let Some(code) = exit_code.filter(|code| *code != 0) else {
        return printed;
    };
    if !printed.is_empty() && !printed.ends_with('\n') {
        printed.push('\n');
    }
    printed + &format!("[exit code {code}]\n")
}

/// The output a call's update carries in `_meta.terminal_output_delta.data`.
fn terminal_output_delta(update: &ToolCallUpdate) -> Option<&str> {
    update
        .meta
        .as_ref()?
        .get("terminal_output_delta")?
        .get("data")?
        .as_str()
}

/// What an unmetered agent's prompt leaves after its one turn: what the
/// agent says the prompt `spent`, when it says it, then its context `used`
/// (ADRs 0054, 0057).
fn unmetered_figures(used: u64, spent: Option<&AcpUsage>) -> Vec<SessionEvent> {
    spent
        .map(|spent| SessionEvent::AgentSpent {
            usage: agent_usage(spent),
        })
        .into_iter()
        .chain([SessionEvent::ContextUsed { tokens: used }])
        .collect()
}

/// The usage an agent answered a prompt with, as the proxy counts it. The
/// ACP schema calls these session totals, but codex-acp 2.13.0 sends the
/// prompt's own counts, with `inputTokens` uncached and the reasoning in
/// `outputTokens`, named apart as `thoughtTokens` (ADR 0057): Tenaz adds
/// them up per prompt, which an agent that sends totals would overcount.
fn agent_usage(spent: &AcpUsage) -> Usage {
    Usage {
        input: spent.input_tokens,
        output: spent.output_tokens,
        cache_read: spent.cached_read_tokens.unwrap_or(0),
        cache_write: spent.cached_write_tokens.unwrap_or(0),
        reasoning: spent.thought_tokens.unwrap_or(0),
    }
}

/// ACP stop reasons as the runner names them.
pub fn stop_reason(stop: AcpStop) -> StopReason {
    match stop {
        AcpStop::EndTurn => StopReason::Stop,
        AcpStop::MaxTokens => StopReason::MaxTokens,
        AcpStop::Cancelled => StopReason::Aborted,
        AcpStop::Refusal => StopReason::Other("refusal".to_owned()),
        AcpStop::MaxTurnRequests => StopReason::Other("max_turn_requests".to_owned()),
        _ => StopReason::Other("unknown".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use agent_client_protocol::schema::v1::{
        ContentChunk, PermissionOption as AcpOption, PermissionOptionId, SessionId, TextContent,
        ToolCall, ToolCallId, ToolCallUpdate, ToolCallUpdateFields, UsageUpdate,
    };

    use super::*;

    /// The id of the one call each test follows.
    const ID: &str = "c1";

    fn announce(t: &mut Translator, name: &str, args: serde_json::Value) {
        let call = ToolCall::new(ToolCallId::new(ID), name).raw_input(args);
        assert!(
            t.update(&SessionUpdate::ToolCall(call)).is_empty(),
            "a pending call waits until it runs"
        );
    }

    fn update(fields: ToolCallUpdateFields) -> SessionUpdate {
        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(ToolCallId::new(ID), fields))
    }

    fn running() -> ToolCallUpdateFields {
        ToolCallUpdateFields::new().status(ToolCallStatus::InProgress)
    }

    fn printed(delta: &str) -> SessionUpdate {
        serde_json::from_value(serde_json::json!({"sessionUpdate": "tool_call_update",
            "toolCallId": ID, "_meta": {"terminal_output_delta": {"data": delta}}}))
        .unwrap()
    }

    fn done() -> SessionUpdate {
        update(ToolCallUpdateFields::new().status(ToolCallStatus::Completed))
    }

    fn result_of(events: &[SessionEvent]) -> &str {
        match events {
            [SessionEvent::ToolCallEnd { result_text, .. }] => result_text,
            _ => panic!("{events:?}"),
        }
    }

    fn start(name: &str, args: serde_json::Value) -> SessionEvent {
        SessionEvent::ToolCallStart {
            id: ID.into(),
            name: name.into(),
            args,
            effect: None,
        }
    }

    fn end(name: &str, result_text: &str, is_error: bool) -> SessionEvent {
        SessionEvent::ToolCallEnd {
            id: ID.into(),
            name: name.into(),
            result_text: result_text.into(),
            is_error,
        }
    }

    fn permission_request(fields: ToolCallUpdateFields) -> RequestPermissionRequest {
        RequestPermissionRequest::new(
            SessionId::new("s"),
            ToolCallUpdate::new(ToolCallId::new(ID), fields),
            Vec::new(),
        )
    }

    #[test]
    fn an_edit_ends_with_the_file_it_changed_not_the_file_twice() {
        use agent_client_protocol::schema::v1::Diff;
        let mut t = Translator::new();
        announce(&mut t, "Edit", serde_json::json!({"file_path": "/w/a.py"}));
        t.update(&update(running()));
        let whole = "x = 1\n".repeat(5000);
        let done = ToolCallUpdateFields::new()
            .status(ToolCallStatus::Completed)
            .content(vec![ToolCallContent::Diff(
                Diff::new("/w/a.py", format!("{whole}y = 2\n")).old_text(whole.clone()),
            )])
            .raw_output(serde_json::json!({"originalContent": whole, "newContent": "..."}));
        assert_eq!(
            t.update(&update(done)),
            vec![end("Edit", "wrote /w/a.py\n", false)]
        );
    }

    /// `codex-acp`'s command, as a replay's raw ACP showed it (run of
    /// 2026-12-11): a `terminal` content block, the output in `_meta`
    /// deltas, then the end.
    #[test]
    fn a_command_ends_with_what_it_printed_in_terminal_deltas() {
        let mut t = Translator::new();
        let updates = [
            serde_json::json!({"sessionUpdate": "tool_call", "toolCallId": ID,
                "title": "./verify --all", "kind": "execute", "status": "in_progress",
                "rawInput": {"command": "./verify --all"},
                "content": [{"type": "terminal", "terminalId": ID}]}),
            serde_json::json!({"sessionUpdate": "tool_call_update", "toolCallId": ID,
                "_meta": {"terminal_output_delta": {"data": "PASS T000\n", "terminal_id": ID}}}),
            serde_json::json!({"sessionUpdate": "tool_call_update", "toolCallId": ID,
                "_meta": {"terminal_output_delta": {"data": "FAIL T001\n", "terminal_id": ID}}}),
            serde_json::json!({"sessionUpdate": "tool_call_update", "toolCallId": ID,
                "status": "failed",
                "_meta": {"terminal_exit": {"exit_code": 1, "signal": null, "terminal_id": ID}}}),
        ];
        let events: Vec<SessionEvent> = updates
            .into_iter()
            .flat_map(|json| t.update(&serde_json::from_value(json).unwrap()))
            .collect();
        let command = serde_json::json!({"command": "./verify --all"});
        assert_eq!(
            events,
            vec![
                SessionEvent::ToolCallStart {
                    id: ID.into(),
                    name: "./verify --all".into(),
                    args: command,
                    effect: effect(ToolKind::Execute),
                },
                end("./verify --all", "PASS T000\nFAIL T001\n", true),
            ]
        );
    }

    /// What a call printed is its result only when the end brings nothing.
    #[test]
    fn content_and_raw_output_come_before_the_printed_output() {
        let ends = [
            (
                ToolCallUpdateFields::new().content(vec![ToolCallContent::from(
                    ContentBlock::Text(TextContent::new("content")),
                )]),
                "content",
            ),
            (
                ToolCallUpdateFields::new().raw_output(serde_json::json!("raw")),
                "\"raw\"",
            ),
        ];
        for (fields, want) in ends {
            let mut t = Translator::new();
            announce(&mut t, "bash", serde_json::json!({}));
            t.update(&update(running()));
            t.update(&printed("printed\n"));
            let done = fields.status(ToolCallStatus::Completed);
            assert_eq!(t.update(&update(done)), vec![end("bash", want, false)]);
        }
    }

    /// `codex-acp` 2.13.0 ends a read, search or list command with only
    /// its exit code in `rawOutput`, and sends what it printed in `_meta`
    /// (its `commandEndRawOutput`; seen in the Pocket Roads run of
    /// 2026-12-12/13, where every such result read `{"exit_code":0}`).
    fn codex_read(printed: &str, exit_code: i32) -> Vec<SessionEvent> {
        let status = if exit_code == 0 {
            "completed"
        } else {
            "failed"
        };
        let mut t = Translator::new();
        let updates = [
            serde_json::json!({"sessionUpdate": "tool_call", "toolCallId": ID,
                "title": "Read file 'src/a.ts'", "kind": "read", "status": "in_progress",
                "locations": [{"path": "src/a.ts"}]}),
            serde_json::json!({"sessionUpdate": "tool_call_update", "toolCallId": ID,
                "_meta": {"terminal_output_delta": {"data": printed, "terminal_id": ID}}}),
            serde_json::json!({"sessionUpdate": "tool_call_update", "toolCallId": ID,
                "name": "exec_command", "status": status,
                "rawOutput": {"exit_code": exit_code}}),
        ];
        updates
            .into_iter()
            .flat_map(|json| t.update(&serde_json::from_value(json).unwrap()))
            .collect()
    }

    #[test]
    fn a_command_ending_with_only_its_exit_code_ends_with_what_it_printed() {
        let events = codex_read("export const a = 1;\n", 0);
        assert_eq!(
            events[1..],
            [end("exec_command", "export const a = 1;\n", false)]
        );
    }

    #[test]
    fn a_command_that_printed_nothing_and_exited_0_ends_with_nothing() {
        let events = codex_read("", 0);
        assert_eq!(events[1..], [end("exec_command", "", false)]);
    }

    #[test]
    fn a_command_s_exit_code_other_than_0_follows_what_it_printed() {
        let events = codex_read("rg: x: No such file\n", 2);
        let want = "rg: x: No such file\n[exit code 2]\n";
        assert_eq!(events[1..], [end("exec_command", want, true)]);
    }

    #[test]
    fn the_exit_note_has_a_line_of_its_own() {
        let events = codex_read("no newline", 1);
        let want = "no newline\n[exit code 1]\n";
        assert_eq!(events[1..], [end("exec_command", want, true)]);
    }

    #[test]
    fn a_command_that_printed_nothing_and_failed_ends_with_only_its_exit_code() {
        let events = codex_read("", 2);
        assert_eq!(events[1..], [end("exec_command", "[exit code 2]\n", true)]);
    }

    #[test]
    fn a_raw_output_with_more_than_an_exit_code_is_the_result() {
        let mut t = Translator::new();
        announce(&mut t, "bash", serde_json::json!({}));
        t.update(&update(running()));
        t.update(&printed("printed\n"));
        let raw = serde_json::json!({"exit_code": 0, "stdout": "raw"});
        let done = ToolCallUpdateFields::new()
            .status(ToolCallStatus::Completed)
            .raw_output(raw.clone());
        assert_eq!(
            t.update(&update(done)),
            vec![end("bash", &raw.to_string(), false)]
        );
    }

    /// Output printed before a cancelled prompt's end stays the call's.
    #[test]
    fn a_call_running_past_the_prompt_s_end_keeps_what_it_printed() {
        let mut t = Translator::new();
        announce(&mut t, "bash", serde_json::json!({}));
        t.update(&update(running()));
        t.update(&printed("before\n"));
        t.prompt_end(AcpStop::Cancelled, true, None);
        t.update(&printed("after\n"));
        assert_eq!(
            t.update(&done()),
            vec![end("bash", "before\nafter\n", false)]
        );
    }

    /// Output for a call that is not running (unknown, still pending, or
    /// ended) belongs to no call.
    #[test]
    fn printed_output_for_a_call_not_running_is_dropped() {
        let mut t = Translator::new();
        t.update(&printed("unknown\n"));
        announce(&mut t, "bash", serde_json::json!({}));
        t.update(&printed("pending\n"));
        t.update(&update(running()));
        t.update(&printed("ran\n"));
        assert_eq!(t.update(&done()), vec![end("bash", "ran\n", false)]);
        t.update(&printed("after the end\n"));
        announce(&mut t, "bash", serde_json::json!({}));
        t.update(&update(running()));
        assert_eq!(t.update(&done()), vec![end("bash", "", false)]);
    }

    /// Output sent with the update that starts the call, or that starts
    /// and ends it at once, is the call's.
    #[test]
    fn output_on_the_update_that_starts_or_ends_a_call_is_kept() {
        let mut t = Translator::new();
        announce(&mut t, "bash", serde_json::json!({}));
        let started = serde_json::json!({"sessionUpdate": "tool_call_update",
            "toolCallId": ID, "status": "in_progress",
            "_meta": {"terminal_output_delta": {"data": "first\n"}}});
        t.update(&serde_json::from_value(started).unwrap());
        let ended = serde_json::json!({"sessionUpdate": "tool_call_update",
            "toolCallId": ID, "status": "completed",
            "_meta": {"terminal_output_delta": {"data": "last\n"}}});
        let events = t.update(&serde_json::from_value(ended).unwrap());
        assert_eq!(result_of(&events), "first\nlast\n");
    }

    /// A long output keeps its last bytes, with a note of how many were cut.
    #[test]
    fn a_long_output_keeps_its_tail_with_a_note() {
        let mut t = Translator::new();
        announce(&mut t, "bash", serde_json::json!({}));
        t.update(&update(running()));
        for _ in 0..3 {
            t.update(&printed(&"a".repeat(MAX_PRINTED)));
        }
        t.update(&printed("tail"));
        let events = t.update(&done());
        let result = result_of(&events);
        let cut = 2 * MAX_PRINTED + 4;
        let note = format!("[{cut} bytes cut]\n");
        assert!(result.starts_with(&note), "{result:.40}");
        assert!(result.ends_with("atail"));
        assert_eq!(result.len(), note.len() + MAX_PRINTED);
    }

    /// The cut never splits a character: it moves to the next one.
    #[test]
    fn a_cut_output_starts_on_a_whole_character() {
        let mut t = Translator::new();
        announce(&mut t, "bash", serde_json::json!({}));
        t.update(&update(running()));
        // "é" is two bytes; the cap falls on its second byte.
        t.update(&printed(&format!("xé{}", "a".repeat(MAX_PRINTED - 1))));
        let events = t.update(&done());
        let result = result_of(&events);
        assert!(result.starts_with("[3 bytes cut]\naaa"), "{result:.40}");
        assert_eq!(result.len(), "[3 bytes cut]\n".len() + MAX_PRINTED - 1);
    }

    #[test]
    fn tool_calls_become_start_and_end_events_with_their_names() {
        let mut t = Translator::new();
        let call = ToolCall::new(ToolCallId::new(ID), "Run shell")
            .name("mcp_lease_slow_render")
            .raw_input(serde_json::json!({"seconds": 10}));
        assert!(t.update(&SessionUpdate::ToolCall(call)).is_empty());
        let started = start("mcp_lease_slow_render", serde_json::json!({"seconds": 10}));
        assert_eq!(t.update(&update(running())), vec![started]);
        assert!(
            t.update(&update(running())).is_empty(),
            "a call starts once"
        );
        let done = ToolCallUpdateFields::new()
            .status(ToolCallStatus::Completed)
            .content(vec![ToolCallContent::from(ContentBlock::Text(
                TextContent::new("/tmp/out.png"),
            ))]);
        assert_eq!(
            t.update(&update(done)),
            vec![end("mcp_lease_slow_render", "/tmp/out.png", false)]
        );
    }

    /// The effect of a call announced with `announced` and run with
    /// `running` as its kind.
    fn effect_of(announced: ToolKind, running_kind: ToolKind) -> Option<ToolEffect> {
        let mut t = Translator::new();
        let call = ToolCall::new(ToolCallId::new(ID), "ToolCall").kind(announced);
        assert!(t.update(&SessionUpdate::ToolCall(call)).is_empty());
        match t.update(&update(running().kind(running_kind))).as_slice() {
            [SessionEvent::ToolCallStart { effect, .. }] => *effect,
            other => panic!("expected one start, got {other:?}"),
        }
    }

    #[test]
    fn a_call_starts_with_the_effect_its_kind_declares() {
        use ToolKind::{Delete, Edit, Execute, Other, Read, Search};
        let cases = [
            (Read, Other, Some(ToolEffect::Read)),
            (Other, Edit, Some(ToolEffect::Write)),
            (Read, Edit, Some(ToolEffect::Write)),
            (Edit, Other, Some(ToolEffect::Write)),
            (Other, Delete, None),
            (Other, Execute, None),
            (Search, Other, None),
        ];
        // (announced kind, running kind, effect)
        for (announced, running_kind, want) in cases {
            assert_eq!(
                effect_of(announced, running_kind),
                want,
                "announced {announced:?}, running {running_kind:?}"
            );
        }
    }

    #[test]
    fn a_call_starts_with_the_input_sent_when_it_runs() {
        // OpenCode 1.19.5 and Qwen Code 0.26.6: `bash` announced with only
        // `cwd`, its command sent with `in_progress`.
        let mut t = Translator::new();
        announce(&mut t, "bash", serde_json::json!({"cwd": "/p"}));
        let full = serde_json::json!({"cwd": "/p", "command": "cat probe.txt"});
        assert_eq!(
            t.update(&update(running().raw_input(full.clone()))),
            vec![start("bash", full)]
        );
    }

    #[test]
    fn a_name_and_input_sent_before_the_call_runs_are_kept() {
        let mut t = Translator::new();
        announce(&mut t, "bash", serde_json::json!({}));
        let input = serde_json::json!({"command": "ls"});
        let streamed = ToolCallUpdateFields::new()
            .name("shell")
            .raw_input(input.clone());
        assert!(t.update(&update(streamed)).is_empty());
        assert_eq!(t.update(&update(running())), vec![start("shell", input)]);
    }

    #[test]
    fn calls_in_parallel_start_and_end_on_their_own() {
        let mut t = Translator::new();
        let step = |t: &mut Translator, id: &str, fields: ToolCallUpdateFields| {
            t.update(&SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                ToolCallId::new(id),
                fields,
            )))
        };
        let status = |s| ToolCallUpdateFields::new().status(s);
        for id in ["a", "b"] {
            let call = ToolCall::new(ToolCallId::new(id), "read").raw_input(serde_json::json!({}));
            assert!(t.update(&SessionUpdate::ToolCall(call)).is_empty());
            let input = ToolCallUpdateFields::new().raw_input(serde_json::json!({ "path": id }));
            assert!(step(&mut t, id, input).is_empty());
        }
        let starts = |events: &[SessionEvent], want: &str| matches!(events, [SessionEvent::ToolCallStart { id, args, .. }] if id == want && args["path"] == want);
        let ends = |events: &[SessionEvent], want: &str| matches!(events, [SessionEvent::ToolCallEnd { id, name, .. }] if id == want && name == "read");
        let a = step(&mut t, "a", status(ToolCallStatus::InProgress));
        assert!(starts(&a, "a"), "{a:?}");
        let b = step(&mut t, "b", status(ToolCallStatus::InProgress));
        assert!(starts(&b, "b"), "{b:?}");
        let b = step(&mut t, "b", status(ToolCallStatus::Completed));
        assert!(ends(&b, "b"), "{b:?}");
        let a = step(&mut t, "a", status(ToolCallStatus::Completed));
        assert!(ends(&a, "a"), "{a:?}");
    }

    #[test]
    fn a_pending_call_announced_again_keeps_what_updates_sent() {
        let mut t = Translator::new();
        announce(&mut t, "bash", serde_json::json!({}));
        let input = serde_json::json!({"command": "ls"});
        let sent = ToolCallUpdateFields::new()
            .name("shell")
            .raw_input(input.clone());
        t.update(&update(sent));
        let again = ToolCall::new(ToolCallId::new(ID), "bash");
        assert!(t.update(&SessionUpdate::ToolCall(again)).is_empty());
        assert_eq!(t.update(&update(running())), vec![start("shell", input)]);
    }

    #[test]
    fn a_running_call_announced_again_does_not_start_again() {
        let mut t = Translator::new();
        announce(&mut t, "bash", serde_json::json!({"command": "ls"}));
        t.update(&update(running()));
        let again = ToolCall::new(ToolCallId::new(ID), "bash");
        assert!(t.update(&SessionUpdate::ToolCall(again)).is_empty());
        let done = ToolCallUpdateFields::new().status(ToolCallStatus::Completed);
        assert_eq!(t.update(&update(done)), vec![end("bash", "", false)]);
    }

    #[test]
    fn a_call_announced_as_done_starts_and_ends_at_once() {
        let mut t = Translator::new();
        let call = ToolCall::new(ToolCallId::new(ID), "ls").status(ToolCallStatus::Completed);
        assert_eq!(
            t.update(&SessionUpdate::ToolCall(call)),
            vec![start("ls", serde_json::Value::Null), end("ls", "", false)]
        );
    }

    #[test]
    fn updates_for_a_call_never_announced_are_not_reported() {
        let mut t = Translator::new();
        assert!(t.update(&update(running())).is_empty());
        let done = ToolCallUpdateFields::new().status(ToolCallStatus::Completed);
        assert!(t.update(&update(done)).is_empty());
    }

    #[test]
    fn a_failed_call_that_never_ran_starts_and_ends_at_once() {
        let mut t = Translator::new();
        announce(&mut t, "ReadFile", serde_json::json!({}));
        let failed = ToolCallUpdateFields::new()
            .status(ToolCallStatus::Failed)
            .raw_input(serde_json::json!({"file_path": "a"}));
        assert_eq!(
            t.update(&update(failed)),
            vec![
                start("ReadFile", serde_json::json!({"file_path": "a"})),
                end("ReadFile", "", true),
            ]
        );
    }

    #[test]
    fn a_call_starts_before_its_permission_request() {
        // fx 0.0.16: the whole input in `tool_call` (titled "Running"),
        // then the request, then `in_progress`.
        let mut t = Translator::new();
        announce(&mut t, "Running", serde_json::json!({"command": "ls"}));
        let events = t.permission_events(&permission_request(ToolCallUpdateFields::new()));
        let [started, asked] = events.as_slice() else {
            panic!("{events:?}")
        };
        assert_eq!(
            *started,
            start("Running", serde_json::json!({"command": "ls"}))
        );
        assert!(matches!(asked, SessionEvent::PermissionRequest { id, .. } if id == ID));
    }

    #[test]
    fn a_call_started_by_its_permission_request_does_not_start_again() {
        let mut t = Translator::new();
        announce(&mut t, "Running", serde_json::json!({"command": "ls"}));
        let request = permission_request(ToolCallUpdateFields::new());
        t.permission_events(&request);
        assert!(
            t.update(&update(running())).is_empty(),
            "in_progress does not start it again"
        );
        assert!(
            matches!(
                t.permission_events(&request).as_slice(),
                [SessionEvent::PermissionRequest { .. }]
            ),
            "a second request does not start it again"
        );
    }

    #[test]
    fn a_permission_request_brings_the_latest_input() {
        let mut t = Translator::new();
        announce(&mut t, "bash", serde_json::json!({"cwd": "/p"}));
        let input = serde_json::json!({"cwd": "/p", "command": "rm -r build"});
        let request = permission_request(ToolCallUpdateFields::new().raw_input(input.clone()));
        assert_eq!(
            t.permission_events(&request).first(),
            Some(&start("bash", input))
        );
    }

    #[test]
    fn a_permission_request_names_the_call_as_its_start_does() {
        // The request's title describes the call for people; the runner
        // checks the call by the name and input it started with.
        let mut t = Translator::new();
        announce(&mut t, "bash", serde_json::json!({"command": "ls"}));
        let request = permission_request(ToolCallUpdateFields::new().title("Running ls"));
        let events = t.permission_events(&request);
        let [_, SessionEvent::PermissionRequest { tool, args, .. }] = events.as_slice() else {
            panic!("{events:?}")
        };
        assert_eq!(tool, "bash");
        assert_eq!(*args, serde_json::json!({"command": "ls"}));
    }

    #[test]
    fn a_permission_request_for_an_unknown_call_is_only_a_request() {
        let mut t = Translator::new();
        let request = permission_request(ToolCallUpdateFields::new().name("bash"));
        assert!(matches!(
            t.permission_events(&request).as_slice(),
            [SessionEvent::PermissionRequest { id, .. }] if id == ID
        ));
    }

    #[test]
    fn a_call_still_pending_when_the_prompt_ends_is_never_reported() {
        let mut t = Translator::new();
        announce(&mut t, "bash", serde_json::json!({"command": "ls"}));
        let events = t.prompt_end(AcpStop::Cancelled, true, None);
        assert_eq!(events, vec![SessionEvent::Settled { aborted: true }]);
        assert!(
            t.update(&update(running())).is_empty(),
            "a late update does not start a call of an ended prompt"
        );
        let done = ToolCallUpdateFields::new().status(ToolCallStatus::Completed);
        assert!(
            t.update(&update(done)).is_empty(),
            "a call never reported as started has no end"
        );
    }

    #[test]
    fn a_running_call_keeps_its_name_after_the_prompt_ends() {
        let mut t = Translator::new();
        announce(&mut t, "bash", serde_json::json!({"command": "sleep 1"}));
        t.update(&update(running()));
        t.prompt_end(AcpStop::Cancelled, true, None);
        let done = ToolCallUpdateFields::new().status(ToolCallStatus::Completed);
        assert_eq!(t.update(&update(done)), vec![end("bash", "", false)]);
    }

    #[test]
    fn a_call_that_is_already_running_starts_at_once() {
        let mut t = Translator::new();
        let call = ToolCall::new(ToolCallId::new(ID), "ls").status(ToolCallStatus::InProgress);
        assert_eq!(
            t.update(&SessionUpdate::ToolCall(call)),
            vec![start("ls", serde_json::Value::Null)]
        );
    }

    #[test]
    fn only_thought_chunks_carry_thought_text() {
        let chunk = |s: &str| ContentChunk::new(ContentBlock::Text(TextContent::new(s)));
        assert_eq!(
            thought_text(&SessionUpdate::AgentThoughtChunk(chunk("hmm"))),
            Some("hmm")
        );
        assert_eq!(
            thought_text(&SessionUpdate::AgentMessageChunk(chunk("hi"))),
            None
        );
    }

    #[test]
    fn text_and_thoughts_accumulate_into_the_message_end() {
        let mut t = Translator::new();
        let chunk = |s: &str| ContentChunk::new(ContentBlock::Text(TextContent::new(s)));
        assert_eq!(
            t.update(&SessionUpdate::AgentThoughtChunk(chunk("hmm"))),
            vec![SessionEvent::FirstToken]
        );
        assert!(
            t.update(&SessionUpdate::AgentMessageChunk(chunk("hel")))
                .is_empty()
        );
        t.update(&SessionUpdate::AgentMessageChunk(chunk("lo")));
        t.update(&SessionUpdate::UsageUpdate(UsageUpdate::new(8060, 131072)));
        let events = t.prompt_end(AcpStop::EndTurn, false, None);
        assert_eq!(events.len(), 3);
        assert!(
            matches!(&events[0], SessionEvent::MessageEnd { usage, stop_reason: StopReason::Stop, thinking_chars: 3, text, .. } if text == "hello" && usage.input == 8060)
        );
        assert_eq!(events[1], SessionEvent::TurnEnd);
        assert_eq!(events[2], SessionEvent::Settled { aborted: false });
        assert_eq!(
            t.prompt_end(AcpStop::Cancelled, true, None),
            vec![SessionEvent::Settled { aborted: true }]
        );
    }

    /// An unmetered agent's figure is its context: it goes to
    /// `context_peak` after the prompt's one turn, whose `usage` is zero
    /// (ADR 0054).
    #[test]
    fn an_unmetered_agent_s_figure_is_its_context_not_its_usage() {
        let mut t = Translator::unmetered();
        t.update(&SessionUpdate::UsageUpdate(UsageUpdate::new(8060, 131072)));
        let events = t.prompt_end(AcpStop::EndTurn, false, None);
        assert!(
            matches!(&events[0], SessionEvent::MessageEnd { usage, .. } if *usage == Usage::default())
        );
        assert_eq!(
            events[1..],
            [
                SessionEvent::TurnEnd,
                SessionEvent::ContextUsed { tokens: 8060 },
                SessionEvent::Settled { aborted: false }
            ]
        );
    }

    /// What `t` says the agent spent on its next prompt, which it answers
    /// with `answer`, and that prompt's events.
    fn answered_with(
        t: &mut Translator,
        answer: Option<&AcpUsage>,
    ) -> (Option<Usage>, Vec<SessionEvent>) {
        stopped_with(t, AcpStop::EndTurn, answer)
    }

    /// As [`answered_with`], for a prompt that ends with `stop`.
    fn stopped_with(
        t: &mut Translator,
        stop: AcpStop,
        answer: Option<&AcpUsage>,
    ) -> (Option<Usage>, Vec<SessionEvent>) {
        let events = t.prompt_end(stop, false, answer);
        let spent = events.iter().find_map(|e| match e {
            SessionEvent::AgentSpent { usage } => Some(*usage),
            _ => None,
        });
        (spent, events)
    }

    /// An unmetered agent's `t` after a `usage_update` of 8060.
    fn unmetered_at_8060() -> Translator {
        let mut t = Translator::unmetered();
        t.update(&SessionUpdate::UsageUpdate(UsageUpdate::new(8060, 131072)));
        t
    }

    /// An unmetered agent that answers the prompt with its usage says
    /// what the prompt spent, apart from the turn, whose `usage` stays
    /// zero, and from its context (ADR 0057).
    #[test]
    fn an_unmetered_agent_s_answer_says_what_its_prompt_spent() {
        let mut t = unmetered_at_8060();
        let answer = AcpUsage::new(12_600, 3_100, 900)
            .cached_read_tokens(8_400)
            .cached_write_tokens(200)
            .thought_tokens(500);
        let (spent, events) = answered_with(&mut t, Some(&answer));
        let all = Usage {
            input: 3_100,
            output: 900,
            cache_read: 8_400,
            cache_write: 200,
            reasoning: 500,
        };
        assert_eq!(spent, Some(all));
        assert!(
            events.iter().any(|e| matches!(e, SessionEvent::MessageEnd { usage, .. } if *usage == Usage::default())),
            "{events:?}"
        );
        assert!(
            events.contains(&SessionEvent::ContextUsed { tokens: 8060 }),
            "{events:?}"
        );
    }

    /// A count the answer leaves out is zero.
    #[test]
    fn a_count_the_answer_leaves_out_is_zero() {
        let mut t = unmetered_at_8060();
        let bare = AcpUsage::new(4_000, 3_100, 900);
        let only_named = Usage {
            input: 3_100,
            output: 900,
            ..Usage::default()
        };
        assert_eq!(answered_with(&mut t, Some(&bare)).0, Some(only_named));
    }

    /// A cancelled prompt still says what it spent before it stopped.
    #[test]
    fn a_cancelled_prompt_still_says_what_it_spent() {
        let mut t = unmetered_at_8060();
        let answer = AcpUsage::new(4_000, 3_100, 900);
        let (spent, _) = stopped_with(&mut t, AcpStop::Cancelled, Some(&answer));
        assert_eq!(spent.map(|u| u.output), Some(900));
    }

    /// An answer without usage says nothing of what the prompt spent, and
    /// the context still comes.
    #[test]
    fn an_answer_without_usage_says_nothing_spent() {
        let mut t = unmetered_at_8060();
        let (spent, events) = answered_with(&mut t, None);
        assert_eq!(spent, None);
        assert!(
            events.contains(&SessionEvent::ContextUsed { tokens: 8060 }),
            "{events:?}"
        );
    }

    /// A metered agent's turn keeps its own figure as `input`, whatever
    /// its answer names: its tokens are the engine's to count.
    #[test]
    fn a_metered_agent_s_answered_usage_is_not_counted() {
        let mut t = Translator::new();
        t.update(&SessionUpdate::UsageUpdate(UsageUpdate::new(8060, 131072)));
        let answer = AcpUsage::new(4_000, 3_100, 900);
        let (spent, events) = answered_with(&mut t, Some(&answer));
        let own = Usage {
            input: 8060,
            ..Usage::default()
        };
        assert_eq!(spent, None);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, SessionEvent::MessageEnd { usage, .. } if *usage == own)),
            "{events:?}"
        );
    }

    #[test]
    fn text_sent_after_its_request_ended_is_kept_as_late_text() {
        let mut t = Translator::new();
        let chunk = |s: &str| ContentChunk::new(ContentBlock::Text(TextContent::new(s)));
        let request_seen = true;
        t.update(&SessionUpdate::AgentMessageChunk(chunk("calling the tool")));
        let ended = t.request_end(Usage::default(), StopReason::Stop, None, None, None);
        t.update(&SessionUpdate::AgentMessageChunk(chunk("marmalade-")));
        t.update(&SessionUpdate::AgentMessageChunk(chunk("4817")));
        let settled = t.prompt_end(AcpStop::EndTurn, request_seen, None);

        assert!(
            matches!(&ended[0], SessionEvent::MessageEnd { text, .. } if text == "calling the tool")
        );
        assert_eq!(
            settled,
            vec![
                SessionEvent::LateText {
                    text: "marmalade-4817".to_owned()
                },
                SessionEvent::Settled { aborted: false },
            ]
        );
    }

    #[test]
    fn late_text_is_reported_once() {
        let mut t = Translator::new();
        let request_seen = true;
        t.request_end(Usage::default(), StopReason::Stop, None, None, None);
        t.update(&SessionUpdate::AgentMessageChunk(ContentChunk::new(
            ContentBlock::Text(TextContent::new("done")),
        )));
        t.prompt_end(AcpStop::EndTurn, request_seen, None);
        assert_eq!(
            t.prompt_end(AcpStop::EndTurn, request_seen, None),
            vec![SessionEvent::Settled { aborted: false }]
        );
    }

    /// What the agent said before a prompt was cancelled is still its
    /// answer so far, and is reported as late text.
    #[test]
    fn late_text_of_a_cancelled_prompt_is_kept() {
        let mut t = Translator::new();
        let request_seen = true;
        t.request_end(Usage::default(), StopReason::Stop, None, None, None);
        t.update(&SessionUpdate::AgentMessageChunk(ContentChunk::new(
            ContentBlock::Text(TextContent::new("half an answer")),
        )));
        assert_eq!(
            t.prompt_end(AcpStop::Cancelled, request_seen, None),
            vec![
                SessionEvent::LateText {
                    text: "half an answer".to_owned()
                },
                SessionEvent::Settled { aborted: true },
            ]
        );
    }

    #[test]
    fn permission_requests_and_option_choice() {
        let options = vec![
            AcpOption::new(
                PermissionOptionId::new("always"),
                "Always",
                PermissionOptionKind::AllowAlways,
            ),
            AcpOption::new(
                PermissionOptionId::new("once"),
                "Once",
                PermissionOptionKind::AllowOnce,
            ),
            AcpOption::new(
                PermissionOptionId::new("no"),
                "No",
                PermissionOptionKind::RejectOnce,
            ),
        ];
        let update = ToolCallUpdate::new(
            ToolCallId::new(ID),
            ToolCallUpdateFields::new()
                .name("shell")
                .raw_input(serde_json::json!({"cmd": "ls"})),
        );
        let request = RequestPermissionRequest::new(SessionId::new("s"), update, options.clone());
        let events = Translator::new().permission_events(&request);
        assert!(
            matches!(events.as_slice(), [SessionEvent::PermissionRequest { id, tool, options, .. }] if id == ID && tool == "shell" && options.len() == 3 && options[0].kind == "allow_always")
        );
        assert_eq!(choose_option(&options, true).unwrap().to_string(), "once");
        assert_eq!(choose_option(&options, false).unwrap().to_string(), "no");
        assert_eq!(choose_option(&[], true), None);
    }
}
