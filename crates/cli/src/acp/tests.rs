//! Сервер ACP целиком: клиент — `tokio::io::duplex`, агент — настоящий
//! `Agent` на скриптованном провайдере.

use std::sync::Mutex as StdMutex;

use async_trait::async_trait;
use mark2_core::message::{ContentBlock, Message, Role, Usage};
use mark2_core::provider::{MessageStream, Provider, ProviderError, ProviderRequest, StreamChunk};
use mark2_core::tools::{EditStrategy, ToolRegistry};
use mark2_core::{AgentConfig, PermissionPolicy};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines};
use tokio::sync::Notify;

use super::*;

/// Ответ провайдера: текст или текст с тул-коллами; может ждать ворот.
#[derive(Clone)]
struct Reply {
    gate: Option<Arc<Notify>>,
    text: String,
    calls: Vec<(String, String, Value)>,
}

fn text(text: &str) -> Reply {
    Reply {
        gate: None,
        text: text.into(),
        calls: Vec::new(),
    }
}

fn call(text: &str, id: &str, name: &str, input: Value) -> Reply {
    Reply {
        gate: None,
        text: text.into(),
        calls: vec![(id.into(), name.into(), input)],
    }
}

struct Scripted {
    replies: StdMutex<VecDeque<Reply>>,
    seen: StdMutex<Vec<ProviderRequest>>,
}

#[async_trait]
impl Provider for Scripted {
    fn name(&self) -> &str {
        "scripted"
    }

    async fn stream(&self, req: ProviderRequest) -> Result<MessageStream, ProviderError> {
        self.seen.lock().unwrap().push(req);
        let reply = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("скрипт провайдера кончился");
        let mut blocks = vec![ContentBlock::text(&reply.text)];
        for (id, name, input) in &reply.calls {
            blocks.push(ContentBlock::tool_use(id, name, input.clone()));
        }
        let chunks = vec![
            StreamChunk::TextDelta(reply.text.clone()),
            StreamChunk::Complete {
                message: Message::new(Role::Assistant, blocks),
                usage: Usage::new(10, 2),
            },
        ];
        let gate = reply.gate.clone();
        let wait = futures::stream::once(async move {
            if let Some(gate) = gate {
                gate.notified().await;
            }
        })
        .filter_map(|()| futures::future::ready(None::<Result<StreamChunk, ProviderError>>));
        use futures::StreamExt;
        Ok(Box::pin(
            wait.chain(futures::stream::iter(chunks.into_iter().map(Ok))),
        ))
    }
}

struct Client {
    write: DuplexStream,
    read: Lines<BufReader<DuplexStream>>,
    next_id: u64,
    server: JoinHandle<Result<()>>,
    provider: Arc<Scripted>,
    _sessions: tempfile::TempDir,
}

impl Client {
    fn start(replies: Vec<Reply>, policy: PermissionPolicy) -> Self {
        let provider = Arc::new(Scripted {
            replies: StdMutex::new(replies.into()),
            seen: StdMutex::new(Vec::new()),
        });
        let sessions = tempfile::tempdir().unwrap();
        let for_build = Arc::clone(&provider);
        let options = Options {
            build: Arc::new(move |cwd: &Path| {
                let agent = Agent::new(
                    Arc::clone(&for_build) as Arc<dyn Provider>,
                    ToolRegistry::with_defaults(EditStrategy::SearchReplace),
                    AgentConfig::new("mock").with_cwd(cwd).with_policy(policy),
                )
                .with_system_prompt("test");
                Ok((agent, "mock".to_string()))
            }),
            sessions_dir: Some(sessions.path().to_path_buf()),
            provider: "scripted".into(),
        };
        let (client_write, server_read) = tokio::io::duplex(1 << 20);
        let (server_write, client_read) = tokio::io::duplex(1 << 20);
        let server = tokio::spawn(serve(server_read, server_write, options));
        Self {
            write: client_write,
            read: BufReader::new(client_read).lines(),
            next_id: 100,
            server,
            provider,
            _sessions: sessions,
        }
    }

    async fn send(&mut self, message: Value) {
        let mut line = message.to_string();
        line.push('\n');
        self.write.write_all(line.as_bytes()).await.unwrap();
    }

    /// Отправить запрос; вернуть его id.
    async fn request(&mut self, method: &str, params: Value) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        id
    }

    async fn next(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(10), self.read.next_line())
            .await
            .expect("сервер молчит")
            .unwrap()
            .expect("сервер закрыл поток");
        serde_json::from_str(&line).unwrap()
    }

    /// Читать до ответа на `id`; вернуть ответ и всё, что пришло до него.
    async fn until_response(&mut self, id: u64) -> (Value, Vec<Value>) {
        let mut before = Vec::new();
        loop {
            let message = self.next().await;
            if message["id"] == json!(id) && message.get("method").is_none() {
                return (message, before);
            }
            before.push(message);
        }
    }

    async fn call(&mut self, method: &str, params: Value) -> (Value, Vec<Value>) {
        let id = self.request(method, params).await;
        self.until_response(id).await
    }

    async fn new_session(&mut self, cwd: &Path) -> String {
        let (response, _) = self
            .call("session/new", json!({"cwd": cwd, "mcpServers": []}))
            .await;
        response["result"]["sessionId"]
            .as_str()
            .unwrap()
            .to_string()
    }

    async fn finish(mut self) {
        self.write.shutdown().await.unwrap();
        drop(self.write);
        tokio::time::timeout(Duration::from_secs(10), self.server)
            .await
            .expect("сервер не завершился на EOF")
            .unwrap()
            .unwrap();
    }
}

fn updates<'a>(messages: &'a [Value], kind: &str) -> Vec<&'a Value> {
    messages
        .iter()
        .filter(|message| message["method"] == "session/update")
        .map(|message| &message["params"]["update"])
        .filter(|update| update["sessionUpdate"] == kind)
        .collect()
}

fn streamed_text(messages: &[Value], kind: &str) -> String {
    updates(messages, kind)
        .iter()
        .filter_map(|update| update["content"]["text"].as_str())
        .collect()
}

#[tokio::test]
async fn initialize_declares_the_protocol_and_capabilities() {
    let mut client = Client::start(vec![], PermissionPolicy::Yolo);
    let (response, _) = client
        .call(
            "initialize",
            json!({"protocolVersion": 1, "clientCapabilities": {}}),
        )
        .await;
    let result = &response["result"];
    assert_eq!(result["protocolVersion"], 1);
    assert_eq!(result["agentCapabilities"]["loadSession"], true);
    assert_eq!(
        result["agentCapabilities"]["promptCapabilities"]["image"],
        false
    );
    assert_eq!(result["agentInfo"]["name"], "mark2");

    let (unknown, _) = client.call("session/set_mode", json!({})).await;
    assert_eq!(unknown["error"]["code"], METHOD_NOT_FOUND);

    client.send(json!("не объект")).await;
    client.write.write_all(b"{broken\n").await.unwrap();
    assert_eq!(client.next().await["error"]["code"], INVALID_REQUEST);
    assert_eq!(client.next().await["error"]["code"], PARSE_ERROR);
    client.finish().await;
}

/// Ход: текст стримится `agent_message_chunk`, ответ на промпт —
/// `end_turn`; модель видит историю прошлых ходов.
#[tokio::test]
async fn prompt_streams_the_answer_and_ends_the_turn() {
    let dir = tempfile::tempdir().unwrap();
    let mut client = Client::start(vec![text("привет"), text("снова")], PermissionPolicy::Yolo);
    let session = client.new_session(dir.path()).await;

    let (response, before) = client
        .call(
            "session/prompt",
            json!({"sessionId": session, "prompt": [{"type": "text", "text": "здравствуй"}]}),
        )
        .await;
    assert_eq!(response["result"]["stopReason"], "end_turn");
    assert_eq!(streamed_text(&before, "agent_message_chunk"), "привет");
    assert_eq!(updates(&before, "available_commands_update").len(), 1);

    let (response, _) = client
        .call(
            "session/prompt",
            json!({"sessionId": session, "prompt": [{"type": "text", "text": "ещё"}]}),
        )
        .await;
    assert_eq!(response["result"]["stopReason"], "end_turn");
    let seen = client.provider.seen.lock().unwrap().clone();
    let history: Vec<String> = seen[1].messages.iter().map(Message::text).collect();
    assert_eq!(history, ["здравствуй", "привет", "ещё"]);

    let (bad, _) = client
        .call("session/prompt", json!({"sessionId": "нет", "prompt": []}))
        .await;
    assert_eq!(bad["error"]["code"], INVALID_PARAMS);
    let (relative, _) = client.call("session/new", json!({"cwd": "rel"})).await;
    assert_eq!(relative["error"]["code"], INVALID_PARAMS);
    client.finish().await;
}

/// Тул под подтверждением: карточка `tool_call` → запрос
/// `session/request_permission` → разрешение → живой вывод и итог.
#[tokio::test]
async fn tool_calls_ask_permission_and_stream_their_output() {
    let dir = tempfile::tempdir().unwrap();
    let mut client = Client::start(
        vec![
            call(
                "запускаю",
                "call_0",
                "bash",
                json!({"command": "echo живой"}),
            ),
            text("готово"),
        ],
        PermissionPolicy::AskWrites,
    );
    let session = client.new_session(dir.path()).await;
    let prompt = client
        .request(
            "session/prompt",
            json!({"sessionId": session, "prompt": [{"type": "text", "text": "запусти"}]}),
        )
        .await;

    let mut before = Vec::new();
    let permission = loop {
        let message = client.next().await;
        if message["method"] == "session/request_permission" {
            break message;
        }
        before.push(message);
    };
    let card = updates(&before, "tool_call")[0].clone();
    assert_eq!(card["kind"], "execute");
    assert_eq!(card["title"], "echo живой");
    assert_eq!(card["status"], "pending");
    let tool_call_id = card["toolCallId"].clone();
    assert_eq!(permission["params"]["toolCall"]["toolCallId"], tool_call_id);
    let options: Vec<&str> = permission["params"]["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|option| option["kind"].as_str().unwrap())
        .collect();
    assert_eq!(options, ["allow_once", "allow_always", "reject_once"]);

    client
        .send(json!({
            "jsonrpc": "2.0",
            "id": permission["id"],
            "result": {"outcome": {"outcome": "selected", "optionId": "allow_once"}},
        }))
        .await;
    let (response, after) = client.until_response(prompt).await;
    assert_eq!(response["result"]["stopReason"], "end_turn");

    let tool_updates: Vec<&Value> = updates(&after, "tool_call_update")
        .into_iter()
        .filter(|update| update["toolCallId"] == tool_call_id)
        .collect();
    assert_eq!(tool_updates[0]["status"], "in_progress");
    let last = tool_updates.last().unwrap();
    assert_eq!(last["status"], "completed");
    assert!(
        last["content"][0]["content"]["text"]
            .as_str()
            .unwrap()
            .contains("живой")
    );
    assert!(
        tool_updates
            .iter()
            .any(|update| update.get("status").is_none() && update["content"].is_array()),
        "живой вывод: {tool_updates:?}"
    );
    assert_eq!(streamed_text(&after, "agent_message_chunk"), "готово");
    client.finish().await;
}

/// Отказ в подтверждении — тул не исполняется, карточка `failed`.
#[tokio::test]
async fn rejected_permission_fails_the_tool_card() {
    let dir = tempfile::tempdir().unwrap();
    let mut client = Client::start(
        vec![
            call(
                "пишу",
                "call_0",
                "write",
                json!({"path": "a.txt", "content": "x"}),
            ),
            text("не дали"),
        ],
        PermissionPolicy::AskWrites,
    );
    let session = client.new_session(dir.path()).await;
    let prompt = client
        .request(
            "session/prompt",
            json!({"sessionId": session, "prompt": [{"type": "text", "text": "запиши"}]}),
        )
        .await;
    let mut before = Vec::new();
    let permission = loop {
        let message = client.next().await;
        if message["method"] == "session/request_permission" {
            break message;
        }
        before.push(message);
    };
    let card = updates(&before, "tool_call")[0].clone();
    assert_eq!(card["content"][0]["type"], "diff");
    assert_eq!(card["content"][0]["newText"], "x");
    client
        .send(json!({
            "jsonrpc": "2.0",
            "id": permission["id"],
            "result": {"outcome": {"outcome": "selected", "optionId": "reject_once"}},
        }))
        .await;
    let (response, after) = client.until_response(prompt).await;
    assert_eq!(response["result"]["stopReason"], "end_turn");
    assert_eq!(
        updates(&after, "tool_call_update").last().unwrap()["status"],
        "failed"
    );
    assert!(!dir.path().join("a.txt").exists());
    client.finish().await;
}

/// `session/cancel` посреди хода — ответ `cancelled`; второй промпт до
/// ответа без отмены — ошибка.
#[tokio::test]
async fn cancel_ends_the_prompt_with_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let gate = Arc::new(Notify::new());
    let mut client = Client::start(
        vec![
            Reply {
                gate: Some(Arc::clone(&gate)),
                ..text("никогда")
            },
            text("после отмены"),
        ],
        PermissionPolicy::Yolo,
    );
    let session = client.new_session(dir.path()).await;
    let prompt = client
        .request(
            "session/prompt",
            json!({"sessionId": session, "prompt": [{"type": "text", "text": "долго"}]}),
        )
        .await;
    let (busy, _) = client
        .call(
            "session/prompt",
            json!({"sessionId": session, "prompt": [{"type": "text", "text": "ещё"}]}),
        )
        .await;
    assert_eq!(busy["error"]["code"], INTERNAL_ERROR);

    client
        .send(
            json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session}}),
        )
        .await;
    let (response, _) = client.until_response(prompt).await;
    assert_eq!(response["result"]["stopReason"], "cancelled");

    let (next, _) = client
        .call(
            "session/prompt",
            json!({"sessionId": session, "prompt": [{"type": "text", "text": "снова"}]}),
        )
        .await;
    assert_eq!(next["result"]["stopReason"], "end_turn");
    client.finish().await;
}

/// `/compact` и `/clear` — команды: ответ после исхода в ядре.
#[tokio::test]
async fn slash_commands_reach_the_core() {
    let dir = tempfile::tempdir().unwrap();
    let mut client = Client::start(
        vec![
            text("ответ"),
            text("Task: саммари"),
            text("с чистого листа"),
        ],
        PermissionPolicy::Yolo,
    );
    let session = client.new_session(dir.path()).await;
    let say =
        |text: &str| json!({"sessionId": session, "prompt": [{"type": "text", "text": text}]});

    let (response, _) = client.call("session/prompt", say("вопрос")).await;
    assert_eq!(response["result"]["stopReason"], "end_turn");
    let (response, before) = client.call("session/prompt", say("/compact")).await;
    assert_eq!(response["result"]["stopReason"], "end_turn");
    assert!(
        streamed_text(&before, "agent_thought_chunk").contains("compact"),
        "{before:?}"
    );
    let (response, _) = client.call("session/prompt", say("/clear")).await;
    assert_eq!(response["result"]["stopReason"], "end_turn");
    let (response, _) = client.call("session/prompt", say("новый")).await;
    assert_eq!(response["result"]["stopReason"], "end_turn");

    let seen = client.provider.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[2].messages, [Message::user("новый")]);
    client.finish().await;
}

/// `session/load`: история проигрывается клиенту и уходит модели.
#[tokio::test]
async fn load_replays_the_session_and_continues_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut client = Client::start(
        vec![text("первый ответ"), text("продолжаю")],
        PermissionPolicy::Yolo,
    );
    let session = client.new_session(dir.path()).await;
    let (response, _) = client
        .call(
            "session/prompt",
            json!({"sessionId": session, "prompt": [{"type": "text", "text": "первый"}]}),
        )
        .await;
    assert_eq!(response["result"]["stopReason"], "end_turn");

    let (response, before) = client
        .call(
            "session/load",
            json!({"sessionId": session, "cwd": dir.path(), "mcpServers": []}),
        )
        .await;
    assert!(response["result"].is_null(), "{response}");
    assert_eq!(streamed_text(&before, "user_message_chunk"), "первый");
    assert_eq!(
        streamed_text(&before, "agent_message_chunk"),
        "первый ответ"
    );

    let (response, _) = client
        .call(
            "session/prompt",
            json!({"sessionId": session, "prompt": [{"type": "text", "text": "дальше"}]}),
        )
        .await;
    assert_eq!(response["result"]["stopReason"], "end_turn");
    let seen = client.provider.seen.lock().unwrap().clone();
    let history: Vec<String> = seen[1].messages.iter().map(Message::text).collect();
    assert_eq!(history, ["первый", "первый ответ", "дальше"]);

    let (missing, _) = client
        .call(
            "session/load",
            json!({"sessionId": "00000000-0000-4000-8000-000000000000", "cwd": dir.path()}),
        )
        .await;
    assert_eq!(missing["error"]["code"], INVALID_PARAMS);
    client.finish().await;
}
