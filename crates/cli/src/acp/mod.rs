//! ACP — Agent Client Protocol: mark2 как агент для редакторов (Zed и др.).
//!
//! Запуск — `mark2 --acp`: JSON-RPC 2.0 по stdio, по сообщению на строку.
//! stdout — только протокол; логи `tracing` идут в stderr. Третий
//! потребитель канала `Op`/`Event` после CLI и TUI: ядро для него не знает
//! ничего нового.
//!
//! Методы клиента:
//!
//! * `initialize` — версия протокола (1) и возможности: `loadSession`
//!   (если сессии пишутся), в промпте — текст и вложенный контекст;
//! * `session/new` — агент на `cwd` клиента: конфиг этой директории плюс
//!   флаги запуска, своя JSONL-сессия (`sessionId` — её uuid);
//! * `session/load` — продолжить записанную сессию: история уходит модели
//!   ([`mark2_core::session::resume_history`]) и клиенту обновлениями;
//! * `session/prompt` — ход; ответ (`stopReason`) — когда ход закончится,
//!   а по пути — `session/update`: текст, рассуждения, карточки тулов с
//!   диффом правок и живым выводом `bash`. `/compact` и `/clear` —
//!   команды ([`Op::Compact`], [`Op::Clear`]);
//! * `session/cancel` — [`Op::Interrupt`]; ответ на промпт — `cancelled`.
//!
//! Подтверждения (`ApprovalRequired`) — запросом агента
//! `session/request_permission`: разрешить раз, разрешить тул до конца
//! сессии, запретить. MCP-серверы клиента не подключаются (возможность не
//! объявлена).

mod convert;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use anyhow::Result;
use mark2_core::session::{SessionMeta, SessionRecorder, find_by_id, load_session, resume_history};
use mark2_core::{Agent, AgentHandle, Event, Op, StopReason};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::render::{self, RenderOptions};

/// Версия протокола, которую говорит агент.
pub const PROTOCOL_VERSION: u64 = 1;

/// Собрать агента для рабочей директории сессии: агент и id модели.
pub type BuildAgent = Arc<dyn Fn(&Path) -> Result<(Agent, String)> + Send + Sync>;

/// С чем работает сервер.
#[derive(Clone)]
pub struct Options {
    /// Сборка агента на сессию.
    pub build: BuildAgent,
    /// Куда писать сессии; `None` (`--no-session`) — не писать и не
    /// объявлять `loadSession`.
    pub sessions_dir: Option<PathBuf>,
    /// Имя провайдера — в шапку сессии.
    pub provider: String,
}

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INTERNAL_ERROR: i64 = -32603;

/// Ошибка JSON-RPC.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RpcError {
    code: i64,
    message: String,
}

impl RpcError {
    fn invalid_params(message: impl Into<String>) -> Self {
        Self {
            code: INVALID_PARAMS,
            message: message.into(),
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        Self {
            code: INTERNAL_ERROR,
            message: message.into(),
        }
    }
}

/// Оформление строк, общих с CLI: без цвета.
fn plain() -> RenderOptions {
    RenderOptions::interactive(false, false)
}

/// Сторона клиента: исходящие сообщения и ожидание ответов на наши запросы.
struct Peer {
    out: UnboundedSender<Value>,
    next_id: AtomicU64,
    pending: Mutex<HashMap<u64, oneshot::Sender<Result<Value, Value>>>>,
}

impl Peer {
    fn send(&self, message: Value) {
        if self.out.send(message).is_err() {
            tracing::debug!("ACP: писатель закрыт, сообщение потеряно");
        }
    }

    fn notify(&self, method: &str, params: Value) {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    fn update(&self, session_id: &str, update: Value) {
        self.notify(
            "session/update",
            json!({ "sessionId": session_id, "update": update }),
        );
    }

    fn respond(&self, id: Value, result: Result<Value, RpcError>) {
        let message = match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(error) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": error.code, "message": error.message },
            }),
        };
        self.send(message);
    }

    /// Запрос клиенту; ответ — `result` или `error` клиента. Закрытый
    /// сервер — ошибка.
    async fn request(&self, method: &str, params: Value) -> Result<Value, Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        rx.await
            .unwrap_or_else(|_| Err(json!({ "message": "соединение закрыто" })))
    }

    /// Ответ клиента на наш запрос.
    fn resolve(&self, message: &Value) {
        let Some(id) = message.get("id").and_then(Value::as_u64) else {
            tracing::warn!(%message, "ACP: ответ с чужим id");
            return;
        };
        let Some(tx) = self.pending.lock().unwrap().remove(&id) else {
            tracing::warn!(id, "ACP: ответ на неизвестный запрос");
            return;
        };
        let outcome = match message.get("error") {
            Some(error) => Err(error.clone()),
            None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
        };
        let _ = tx.send(outcome);
    }
}

/// Что ждёт ответа в сессии.
#[derive(Debug, Default)]
struct Turns {
    /// Id запросов `session/prompt`, по порядку ходов.
    prompts: VecDeque<Value>,
    /// Идёт команда (`/compact`, `/clear`) — id её запроса.
    command: Option<Value>,
    /// Клиент прислал `session/cancel` для текущего хода.
    cancelling: bool,
    /// Ошибка текущего хода — текст ответа, если ход кончится `Error`.
    error: Option<String>,
}

impl Turns {
    fn idle(&self) -> bool {
        self.prompts.is_empty() && self.command.is_none()
    }
}

/// Запущенная сессия.
struct Session {
    handle: Arc<AgentHandle>,
    turns: Arc<Mutex<Turns>>,
    cwd: PathBuf,
    /// События ядра до старта насоса: он запускается после ответа на
    /// `session/new`/`session/load`, чтобы клиент не получил обновление
    /// сессии раньше её id.
    events: Option<UnboundedReceiver<Event>>,
    pump: Option<JoinHandle<()>>,
}

struct Server {
    options: Options,
    peer: Arc<Peer>,
    sessions: HashMap<String, Session>,
}

/// Ответ на запрос: сразу или позже (ход ответит сам).
enum Reply {
    Now(Result<Value, RpcError>),
    Later,
}

/// Прогнать сервер до EOF на `reader`.
pub async fn serve<R, W>(reader: R, writer: W, options: Options) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (out, mut outgoing) = mpsc::unbounded_channel::<Value>();
    let writer_task = tokio::spawn(async move {
        let mut writer = writer;
        while let Some(message) = outgoing.recv().await {
            let mut line = message.to_string();
            line.push('\n');
            if let Err(error) = writer.write_all(line.as_bytes()).await {
                tracing::error!(%error, "ACP: не удалось писать в stdout");
                break;
            }
            let _ = writer.flush().await;
        }
    });

    let peer = Arc::new(Peer {
        out,
        next_id: AtomicU64::new(0),
        pending: Mutex::new(HashMap::new()),
    });
    let mut server = Server {
        options,
        peer: Arc::clone(&peer),
        sessions: HashMap::new(),
    };

    let mut lines = BufReader::new(reader).lines();
    let result = loop {
        match lines.next_line().await {
            Ok(Some(line)) if line.trim().is_empty() => {}
            Ok(Some(line)) => match serde_json::from_str::<Value>(&line) {
                Ok(message) => server.dispatch(message).await,
                Err(error) => peer.respond(
                    Value::Null,
                    Err(RpcError {
                        code: PARSE_ERROR,
                        message: format!("не JSON: {error}"),
                    }),
                ),
            },
            Ok(None) => break Ok(()),
            Err(error) => break Err(error.into()),
        }
    };

    server.shutdown().await;
    drop(server);
    drop(peer);
    if tokio::time::timeout(Duration::from_secs(5), writer_task)
        .await
        .is_err()
    {
        tracing::warn!("ACP: писатель не закрылся за 5 с");
    }
    result
}

fn params<T: DeserializeOwned>(params: Value) -> Result<T, RpcError> {
    serde_json::from_value(params).map_err(|error| RpcError::invalid_params(error.to_string()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InitializeParams {
    #[serde(default)]
    protocol_version: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewSessionParams {
    cwd: PathBuf,
    #[serde(default)]
    mcp_servers: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoadSessionParams {
    session_id: String,
    cwd: PathBuf,
    #[serde(default)]
    mcp_servers: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PromptParams {
    session_id: String,
    prompt: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CancelParams {
    session_id: String,
}

/// Рабочая директория клиента: абсолютная и существующая.
fn check_cwd(cwd: &Path) -> Result<PathBuf, RpcError> {
    if !cwd.is_absolute() {
        return Err(RpcError::invalid_params(format!(
            "cwd должен быть абсолютным: {}",
            cwd.display()
        )));
    }
    let cwd = cwd.canonicalize().map_err(|error| {
        RpcError::invalid_params(format!("cwd {} недоступен: {error}", cwd.display()))
    })?;
    if !cwd.is_dir() {
        return Err(RpcError::invalid_params(format!(
            "{} — не директория",
            cwd.display()
        )));
    }
    Ok(cwd)
}

fn warn_mcp(servers: &[Value]) {
    if !servers.is_empty() {
        tracing::warn!(
            count = servers.len(),
            "ACP: MCP-серверы клиента не поддерживаются и не подключены"
        );
    }
}

/// Слэш-команда в промпте.
fn command(text: &str) -> Option<Op> {
    match text.trim() {
        "/compact" => Some(Op::Compact),
        "/clear" => Some(Op::Clear),
        _ => None,
    }
}

impl Server {
    async fn dispatch(&mut self, message: Value) {
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id").cloned();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match (method, id) {
            (Some(method), Some(id)) => {
                match self.request(method, params, id.clone()).await {
                    Reply::Now(result) => self.peer.respond(id, result),
                    Reply::Later => {}
                }
                self.start_pumps();
            }
            (Some(method), None) => self.notification(method, params),
            (None, Some(_)) => self.peer.resolve(&message),
            (None, None) => self.peer.respond(
                Value::Null,
                Err(RpcError {
                    code: INVALID_REQUEST,
                    message: "ни method, ни id".to_string(),
                }),
            ),
        }
    }

    async fn request(&mut self, method: &str, params: Value, id: Value) -> Reply {
        let result = match method {
            "initialize" => self.initialize(params),
            "authenticate" => Ok(Value::Null),
            "session/new" => self.new_session(params).await,
            "session/load" => self.load_session(params).await,
            "session/prompt" => match self.prompt(params, id) {
                Ok(()) => return Reply::Later,
                Err(error) => Err(error),
            },
            "session/cancel" => {
                self.notification(method, params);
                Ok(Value::Null)
            }
            other => Err(RpcError {
                code: METHOD_NOT_FOUND,
                message: format!("метод {other} не поддерживается"),
            }),
        };
        Reply::Now(result)
    }

    fn notification(&mut self, method: &str, params: Value) {
        match method {
            "session/cancel" => match self::params::<CancelParams>(params) {
                Ok(cancel) => self.cancel(&cancel.session_id),
                Err(error) => tracing::warn!(?error, "ACP: session/cancel с плохими параметрами"),
            },
            other => tracing::debug!(%other, "ACP: уведомление пропущено"),
        }
    }

    fn initialize(&self, params: Value) -> Result<Value, RpcError> {
        let init: InitializeParams = self::params(params)?;
        let version = init
            .protocol_version
            .unwrap_or(PROTOCOL_VERSION)
            .min(PROTOCOL_VERSION);
        Ok(json!({
            "protocolVersion": version,
            "agentCapabilities": {
                "loadSession": self.options.sessions_dir.is_some(),
                "promptCapabilities": { "image": false, "audio": false, "embeddedContext": true },
                "mcpCapabilities": { "http": false, "sse": false },
            },
            "authMethods": [],
            "agentInfo": { "name": "mark2", "title": "mark2", "version": env!("CARGO_PKG_VERSION") },
        }))
    }

    fn build(&self, cwd: &Path) -> Result<(Agent, String), RpcError> {
        (self.options.build)(cwd).map_err(|error| RpcError::internal(format!("{error:#}")))
    }

    async fn new_session(&mut self, params: Value) -> Result<Value, RpcError> {
        let new: NewSessionParams = self::params(params)?;
        let cwd = check_cwd(&new.cwd)?;
        warn_mcp(&new.mcp_servers);
        let (mut agent, model) = self.build(&cwd)?;
        let mut meta = SessionMeta::new(cwd.display().to_string(), model, &self.options.provider);
        if let Some(memory) = agent.memory() {
            meta = meta.with_memory(
                memory.path.display().to_string(),
                memory.injected_bytes() as u64,
            );
        }
        let id = meta.id.clone();
        if let Some(dir) = &self.options.sessions_dir {
            match SessionRecorder::create(dir, meta).await {
                Ok(recorder) => agent = agent.with_recorder(recorder),
                Err(error) => tracing::warn!(%error, "ACP: сессия не пишется"),
            }
        }
        self.start(id.clone(), agent, cwd);
        Ok(json!({ "sessionId": id }))
    }

    async fn load_session(&mut self, params: Value) -> Result<Value, RpcError> {
        let load: LoadSessionParams = self::params(params)?;
        let cwd = check_cwd(&load.cwd)?;
        warn_mcp(&load.mcp_servers);
        let Some(dir) = self.options.sessions_dir.clone() else {
            return Err(RpcError::invalid_params(
                "сессии не пишутся (--no-session): загружать нечего",
            ));
        };
        let path = find_by_id(&dir, &load.session_id).ok_or_else(|| {
            RpcError::invalid_params(format!("сессия {} не найдена", load.session_id))
        })?;
        let loaded = load_session(&path)
            .await
            .map_err(|error| RpcError::internal(error.to_string()))?;
        let history = resume_history(&loaded);
        if let Some(old) = self.sessions.remove(&load.session_id) {
            Self::stop(old).await;
        }
        let (agent, _model) = self.build(&cwd)?;
        let mut agent = agent.with_history(history.clone());
        match SessionRecorder::append(&path).await {
            Ok(recorder) => agent = agent.with_recorder(recorder),
            Err(error) => tracing::warn!(%error, "ACP: продолжение сессии не пишется"),
        }
        for update in convert::replay(&history, &cwd) {
            self.peer.update(&load.session_id, update);
        }
        self.start(load.session_id, agent, cwd);
        Ok(Value::Null)
    }

    fn start(&mut self, id: String, agent: Agent, cwd: PathBuf) {
        let (handle, events) =
            crate::telemetry::session_span(&id, &agent.config().model).in_scope(|| agent.spawn());
        self.sessions.insert(
            id,
            Session {
                handle: Arc::new(handle),
                turns: Arc::new(Mutex::new(Turns::default())),
                cwd,
                events: Some(events),
                pump: None,
            },
        );
    }

    /// Запустить насосы событий сессий, на создание которых уже ответили.
    fn start_pumps(&mut self) {
        for (id, session) in &mut self.sessions {
            let Some(events) = session.events.take() else {
                continue;
            };
            self.peer.update(
                id,
                json!({
                    "sessionUpdate": "available_commands_update",
                    "availableCommands": [
                        { "name": "compact", "description": "сжать историю разговора сейчас", "input": null },
                        { "name": "clear", "description": "начать разговор с чистого листа", "input": null },
                    ],
                }),
            );
            let pump = Pump {
                session_id: id.clone(),
                cwd: session.cwd.clone(),
                peer: Arc::clone(&self.peer),
                turns: Arc::clone(&session.turns),
                handle: Arc::downgrade(&session.handle),
                ids: convert::ToolIds::default(),
                outputs: HashMap::new(),
                always: Arc::new(Mutex::new(HashSet::new())),
            };
            session.pump = Some(tokio::spawn(pump.run(events)));
        }
    }

    fn prompt(&mut self, params: Value, id: Value) -> Result<(), RpcError> {
        let prompt: PromptParams = self::params(params)?;
        let session = self
            .sessions
            .get(&prompt.session_id)
            .ok_or_else(|| RpcError::invalid_params(format!("нет сессии {}", prompt.session_id)))?;
        let text = convert::prompt_text(&prompt.prompt).map_err(RpcError::invalid_params)?;
        let mut turns = session.turns.lock().unwrap();
        let busy = RpcError::internal(
            "ход уже идёт: дождись ответа на прошлый промпт или отмени его (session/cancel)",
        );
        if let Some(op) = command(&text) {
            if !turns.idle() {
                return Err(busy);
            }
            turns.command = Some(id);
            session.handle.submit(op);
            return Ok(());
        }
        // После `session/cancel` следующий промпт может прийти раньше, чем
        // ядро закроет прерванный ход: ядро разберёт Interrupt, а затем
        // новый ввод — ответы уйдут по порядку.
        if !turns.idle() && !turns.cancelling {
            return Err(busy);
        }
        turns.prompts.push_back(id);
        session.handle.submit(Op::user_input(text));
        Ok(())
    }

    fn cancel(&mut self, session_id: &str) {
        let Some(session) = self.sessions.get(session_id) else {
            tracing::warn!(%session_id, "ACP: cancel для неизвестной сессии");
            return;
        };
        let mut turns = session.turns.lock().unwrap();
        if turns.idle() {
            return;
        }
        turns.cancelling = true;
        session.handle.submit(Op::Interrupt);
    }

    async fn stop(session: Session) {
        session.handle.cancel_token().cancel();
        match Arc::try_unwrap(session.handle) {
            Ok(handle) => handle.shutdown().await,
            Err(handle) => drop(handle),
        }
        if let Some(pump) = session.pump {
            let _ = tokio::time::timeout(Duration::from_secs(5), pump).await;
        }
    }

    async fn shutdown(&mut self) {
        // Ждущие ответа клиента подтверждения больше не дождутся.
        self.peer.pending.lock().unwrap().clear();
        for (_, session) in self.sessions.drain() {
            Self::stop(session).await;
        }
    }
}

/// Перевод событий ядра одной сессии в обновления и ответы клиенту.
struct Pump {
    session_id: String,
    cwd: PathBuf,
    peer: Arc<Peer>,
    turns: Arc<Mutex<Turns>>,
    handle: Weak<AgentHandle>,
    ids: convert::ToolIds,
    /// Накопленный живой вывод тулов (по id клиента).
    outputs: HashMap<String, String>,
    /// Тулы, разрешённые «до конца сессии».
    always: Arc<Mutex<HashSet<String>>>,
}

impl Pump {
    async fn run(mut self, mut events: UnboundedReceiver<Event>) {
        while let Some(event) = events.recv().await {
            self.on_event(event);
        }
    }

    fn update(&self, update: Value) {
        self.peer.update(&self.session_id, update);
    }

    fn thought(&self, text: &str) {
        self.update(convert::chunk(
            "agent_thought_chunk",
            &format!("\n{text}\n"),
        ));
    }

    fn on_event(&mut self, event: Event) {
        match event {
            Event::TurnStarted { .. } | Event::ArgumentsCoerced { .. } | Event::Usage { .. } => {}
            Event::TextDelta { text } => self.update(convert::chunk("agent_message_chunk", &text)),
            Event::ThinkingDelta { text } => {
                self.update(convert::chunk("agent_thought_chunk", &text));
            }
            Event::MessageComplete { message } => {
                if let Some(answer) = render::thinking_only_answer(&message) {
                    self.update(convert::chunk("agent_message_chunk", &answer));
                }
                self.ids.reset();
                for (id, name, input) in message.tool_uses() {
                    let acp_id = self.ids.assign(id);
                    self.update(convert::tool_call(&acp_id, name, input, &self.cwd));
                }
            }
            Event::ToolCallStarted { id, .. } => self.update(json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": self.ids.get(&id),
                "status": "in_progress",
            })),
            Event::ToolCallOutput { id, chunk } => {
                let acp_id = self.ids.get(&id);
                let output = self.outputs.entry(acp_id.clone()).or_default();
                output.push_str(&chunk);
                let shown = convert::cap_tail(output, convert::MAX_TOOL_TEXT);
                self.update(json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": acp_id,
                    "content": [convert::text_content(&shown)],
                }));
            }
            Event::ToolCallFinished {
                id,
                content,
                is_error,
            } => {
                let acp_id = self.ids.get(&id);
                self.outputs.remove(&acp_id);
                self.update(convert::tool_result(&acp_id, &content, is_error));
            }
            Event::Nudge { guard, message, .. } => {
                self.thought(&render::nudge_line(guard, &message, plain()));
            }
            Event::ApprovalRequired { id, name, input } => self.ask(id, name, input),
            Event::Compacted {
                tokens_before,
                tokens_after,
            } => {
                self.thought(&render::compaction_line(
                    tokens_before,
                    tokens_after,
                    plain(),
                ));
                self.finish_command(Ok(()));
            }
            Event::Cleared => self.finish_command(Ok(())),
            Event::TurnFinished { reason } => self.finish_turn(reason),
            Event::Error { message } => {
                let mut turns = self.turns.lock().unwrap();
                if turns.prompts.is_empty() && turns.command.is_some() {
                    drop(turns);
                    self.finish_command(Err(message));
                    return;
                }
                // Ход может пережить ошибку (неудачная компакция по порогу) —
                // поэтому она видна сразу; кончится ход `Error` — её же текст
                // уйдёт ответом на промпт.
                if !turns.prompts.is_empty() {
                    turns.error = Some(message.clone());
                }
                drop(turns);
                self.thought(&render::error_line(&message, plain()));
            }
            Event::Warning { message } => {
                self.thought(&render::warning_line(&message, plain()));
                // Вне хода предупреждение — исход `/compact` (сжимать нечего,
                // прервано).
                if self.turns.lock().unwrap().prompts.is_empty() {
                    self.finish_command(Ok(()));
                }
            }
        }
    }

    fn ask(&self, id: String, name: String, input: Value) {
        if self.always.lock().unwrap().contains(&name) {
            Self::submit_to(&self.handle, Op::allow(id));
            return;
        }
        let params = json!({
            "sessionId": self.session_id,
            "toolCall": {
                "toolCallId": self.ids.get(&id),
                "title": convert::tool_title(&name, &input),
                "kind": convert::tool_kind(&name),
                "status": "pending",
                "rawInput": input,
            },
            "options": [
                { "optionId": "allow_once", "name": "Разрешить", "kind": "allow_once" },
                { "optionId": "allow_always", "name": format!("Разрешить {name} до конца сессии"), "kind": "allow_always" },
                { "optionId": "reject_once", "name": "Запретить", "kind": "reject_once" },
            ],
        });
        let peer = Arc::clone(&self.peer);
        let handle = self.handle.clone();
        let always = Arc::clone(&self.always);
        tokio::spawn(async move {
            let choice = match peer.request("session/request_permission", params).await {
                Ok(result) => match result["outcome"]["outcome"].as_str() {
                    Some("selected") => result["outcome"]["optionId"].as_str().map(str::to_string),
                    _ => None,
                },
                Err(error) => {
                    tracing::warn!(%error, "ACP: запрос подтверждения не удался — отказ");
                    None
                }
            };
            let op = match choice.as_deref() {
                Some("allow_once") => Op::allow(id),
                Some("allow_always") => {
                    always.lock().unwrap().insert(name);
                    Op::allow(id)
                }
                _ => Op::deny(id),
            };
            Self::submit_to(&handle, op);
        });
    }

    fn submit_to(handle: &Weak<AgentHandle>, op: Op) {
        if let Some(handle) = handle.upgrade() {
            handle.submit(op);
        }
    }

    fn finish_turn(&mut self, reason: StopReason) {
        self.outputs.clear();
        let (id, error) = {
            let mut turns = self.turns.lock().unwrap();
            turns.cancelling = false;
            (turns.prompts.pop_front(), turns.error.take())
        };
        let Some(id) = id else { return };
        let result = match convert::stop_reason(reason) {
            Some(stop) => Ok(json!({ "stopReason": stop })),
            None => Err(RpcError::internal(
                error.unwrap_or_else(|| "ход завершился ошибкой".to_string()),
            )),
        };
        self.peer.respond(id, result);
    }

    fn finish_command(&self, outcome: Result<(), String>) {
        let (id, cancelled) = {
            let mut turns = self.turns.lock().unwrap();
            let cancelled = std::mem::take(&mut turns.cancelling);
            (turns.command.take(), cancelled)
        };
        let Some(id) = id else { return };
        let result = match outcome {
            Ok(()) => Ok(json!({ "stopReason": if cancelled { "cancelled" } else { "end_turn" } })),
            Err(message) => Err(RpcError::internal(message)),
        };
        self.peer.respond(id, result);
    }
}

#[cfg(test)]
mod tests;
