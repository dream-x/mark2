//! Тесты agent loop: `MockProvider` со скриптованными ответами и обвязка
//! `Harness`; сами тесты — по разделам в подмодулях.

use super::*;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;

use futures::StreamExt;
use serde_json::Value;

use super::guards::*;
use crate::compact::{self, CompactionConfig};
use crate::event::{Event, Guard, Op, StopReason};
use crate::memory;
use crate::message::Role;
use crate::message::{ContentBlock, Message, Usage};
use crate::permission::{self, PermissionPolicy};
use crate::post_edit::PostEditCheck;
use crate::provider::MessageStream;
use crate::provider::{Provider, ProviderError, ProviderRequest, StreamChunk};
use crate::session::SessionItem;
use crate::session::{SessionMeta, SessionRecorder, load_session};
use crate::tools::EditStrategy;
use crate::tools::ToolCtx;
use async_trait::async_trait;
use serde_json::json;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

/// Тесты не должны висеть, если цикл сломан.
const EVENT_TIMEOUT: Duration = Duration::from_secs(10);

// ─────────────────────────── MockProvider ───────────────────────────

/// Сценарий одного обращения к модели.
#[derive(Debug, Clone)]
enum Script {
    /// Отдать чанки и закрыть поток.
    Chunks(Vec<StreamChunk>),
    /// Отдать чанки и зависнуть — «модель думает» бесконечно.
    Hang(Vec<StreamChunk>),
    /// Провалиться до начала стрима.
    Fail(String),
    /// Отказать переполнением контекста — вход в реактивную компакцию.
    ContextOverflow,
    /// Отдать чанки и оборвать поток переполнением: так ведёт себя
    /// llama-server, который шлёт ошибку error-фреймом уже внутри SSE.
    StreamOverflow(Vec<StreamChunk>),
}

/// Провайдер со скриптованными ответами. Последний сценарий повторяется,
/// пока его просят: так тестируется `max_turns`.
struct MockProvider {
    scripts: Mutex<VecDeque<Script>>,
    requests: Mutex<Vec<ProviderRequest>>,
}

impl MockProvider {
    fn new(scripts: Vec<Script>) -> Arc<Self> {
        Arc::new(Self {
            scripts: Mutex::new(scripts.into()),
            requests: Mutex::new(Vec::new()),
        })
    }

    fn requests(&self) -> Vec<ProviderRequest> {
        self.requests.lock().unwrap().clone()
    }

    fn calls(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

#[async_trait]
impl Provider for MockProvider {
    fn name(&self) -> &str {
        "mock"
    }

    async fn stream(&self, req: ProviderRequest) -> Result<MessageStream, ProviderError> {
        self.requests.lock().unwrap().push(req);
        let script = {
            let mut scripts = self.scripts.lock().unwrap();
            if scripts.len() > 1 {
                scripts.pop_front().expect("очередь непуста")
            } else {
                scripts.front().cloned().expect("сценарий не задан")
            }
        };
        match script {
            Script::Chunks(chunks) => {
                Ok(Box::pin(futures::stream::iter(chunks.into_iter().map(Ok))))
            }
            Script::Hang(chunks) => Ok(Box::pin(
                futures::stream::iter(chunks.into_iter().map(Ok)).chain(futures::stream::pending()),
            )),
            Script::Fail(message) => Err(ProviderError::Network(message)),
            Script::ContextOverflow => Err(ProviderError::ContextLengthExceeded),
            Script::StreamOverflow(chunks) => Ok(Box::pin(
                futures::stream::iter(chunks.into_iter().map(Ok)).chain(futures::stream::once(
                    async { Err(ProviderError::ContextLengthExceeded) },
                )),
            )),
        }
    }
}

/// Ответ одним текстом, без тулов.
fn text_script(text: &str) -> Script {
    text_script_with_usage(text, Usage::new(10, 5))
}

/// То же, но с заданным расходом токенов: им управляется оценка занятости
/// контекста, то есть порог компакции.
fn text_script_with_usage(text: &str, usage: Usage) -> Script {
    Script::Chunks(vec![
        StreamChunk::TextDelta(text.to_string()),
        StreamChunk::Complete {
            message: Message::assistant(text),
            usage,
        },
    ])
}

/// Ответ с тул-коллами (и, возможно, текстом перед ними).
fn tools_script(text: &str, calls: &[(&str, &str, Value)]) -> Script {
    tools_script_with_usage(text, calls, Usage::new(20, 8))
}

/// То же, но с заданным расходом токенов — порог компакции между итерациями.
fn tools_script_with_usage(text: &str, calls: &[(&str, &str, Value)], usage: Usage) -> Script {
    let mut blocks = Vec::new();
    let mut chunks = Vec::new();
    if !text.is_empty() {
        blocks.push(ContentBlock::text(text));
        chunks.push(StreamChunk::TextDelta(text.to_string()));
    }
    for (id, name, input) in calls {
        blocks.push(ContentBlock::tool_use(*id, *name, input.clone()));
    }
    chunks.push(StreamChunk::Complete {
        message: Message::new(Role::Assistant, blocks),
        usage,
    });
    Script::Chunks(chunks)
}

// ──────────────────────────── обвязка ────────────────────────────

/// Запущенный агент со скриптованным провайдером и записью сессии.
struct Harness {
    handle: AgentHandle,
    events: UnboundedReceiver<Event>,
    provider: Arc<MockProvider>,
    dir: tempfile::TempDir,
    session: PathBuf,
}

impl Harness {
    async fn new(scripts: Vec<Script>, policy: PermissionPolicy, max_turns: usize) -> Self {
        Self::with_compaction(scripts, policy, max_turns, CompactionConfig::default()).await
    }

    async fn with_compaction(
        scripts: Vec<Script>,
        policy: PermissionPolicy,
        max_turns: usize,
        compaction: CompactionConfig,
    ) -> Self {
        let config = AgentConfig::new("mock-model")
            .with_policy(policy)
            .with_max_turns(max_turns)
            .with_compaction(compaction);
        Self::with_config(scripts, config).await
    }

    /// Агент с произвольным конфигом; `cwd` всегда — временная директория.
    async fn with_config(scripts: Vec<Script>, config: AgentConfig) -> Self {
        Self::build(scripts, config, |agent| agent).await
    }

    /// Как [`Self::new`], но агента можно донастроить до запуска.
    async fn new_with(
        scripts: Vec<Script>,
        policy: PermissionPolicy,
        max_turns: usize,
        customize: impl FnOnce(Agent) -> Agent,
    ) -> Self {
        let config = AgentConfig::new("mock-model")
            .with_policy(policy)
            .with_max_turns(max_turns);
        Self::build(scripts, config, customize).await
    }

    async fn build(
        scripts: Vec<Script>,
        config: AgentConfig,
        customize: impl FnOnce(Agent) -> Agent,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let provider = MockProvider::new(scripts);
        let recorder = SessionRecorder::create(
            &dir.path().join("sessions"),
            SessionMeta::new(dir.path().to_string_lossy(), "mock-model", "mock"),
        )
        .await
        .unwrap();
        let session = recorder.path().to_path_buf();

        let config = config.with_cwd(dir.path());
        let agent = Agent::new(
            provider.clone(),
            ToolRegistry::with_defaults(EditStrategy::SearchReplace),
            config,
        )
        // Промпт фиксируем: тесты не должны зависеть от AGENTS.md выше по дереву.
        .with_system_prompt("тестовый системный промпт")
        .with_recorder(recorder);
        let (handle, events) = customize(agent).spawn();

        Self {
            handle,
            events,
            provider,
            dir,
            session,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn submit(&self, op: Op) {
        self.handle.submit(op);
    }

    async fn next_event(&mut self) -> Event {
        tokio::time::timeout(EVENT_TIMEOUT, self.events.recv())
            .await
            .expect("таймаут ожидания события")
            .expect("канал событий закрыт")
    }

    /// Собрать события до конца хода включительно.
    async fn drain_turn(&mut self) -> Vec<Event> {
        let mut collected = Vec::new();
        loop {
            let event = self.next_event().await;
            let finished = matches!(event, Event::TurnFinished { .. });
            collected.push(event);
            if finished {
                return collected;
            }
        }
    }

    /// Прогнать ход целиком: отправить ввод и дождаться `TurnFinished`.
    async fn turn(&mut self, text: &str) -> Vec<Event> {
        self.submit(Op::user_input(text));
        self.drain_turn().await
    }

    /// Остановить агента и прочитать записанную сессию.
    async fn finish(self) -> Vec<SessionItem> {
        let Self {
            handle,
            session,
            dir,
            ..
        } = self;
        handle.shutdown().await;
        let loaded = load_session(&session).await.unwrap();
        assert_eq!(loaded.skipped, 0, "сессия повреждена");
        drop(dir);
        loaded.lines.into_iter().map(|line| line.item).collect()
    }
}

fn tags(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .map(|event| {
            serde_json::to_value(event).unwrap()["type"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect()
}

fn stop_reason(events: &[Event]) -> StopReason {
    events
        .iter()
        .find_map(|event| match event {
            Event::TurnFinished { reason } => Some(*reason),
            _ => None,
        })
        .expect("ход не завершился")
}

/// Все `ToolCallFinished` как `(id, content, is_error)`.
fn tool_results(events: &[Event]) -> Vec<(String, String, bool)> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::ToolCallFinished {
                id,
                content,
                is_error,
            } => Some((id.clone(), content.clone(), *is_error)),
            _ => None,
        })
        .collect()
}

/// Сообщения истории в порядке записи.
fn messages(items: &[SessionItem]) -> Vec<Message> {
    items
        .iter()
        .filter_map(|item| match item {
            SessionItem::Message { message } => Some(message.clone()),
            _ => None,
        })
        .collect()
}

/// `(tokens_before, tokens_after)` единственной компакции в потоке.
fn compaction(events: &[Event]) -> (u64, u64) {
    events
        .iter()
        .find_map(|event| match event {
            Event::Compacted {
                tokens_before,
                tokens_after,
            } => Some((*tokens_before, *tokens_after)),
            _ => None,
        })
        .expect("компакция не выполнялась")
}

/// Текст саммари в сообщении, если это оно.
fn is_summary(message: &Message) -> bool {
    message.text().starts_with(compact::SUMMARY_PREFIX)
}

/// Сколько компакций в потоке событий.
fn compactions(events: &[Event]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, Event::Compacted { .. }))
        .count()
}

/// У каждого `tool_use` среди сообщений есть парный `tool_result`.
fn assert_tool_calls_paired(messages: &[Message]) {
    let results: Vec<&str> = messages
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|block| match block {
            ContentBlock::ToolResult { tool_use_id, .. } => Some(tool_use_id.as_str()),
            _ => None,
        })
        .collect();
    for (id, name, _) in messages.iter().flat_map(Message::tool_uses) {
        assert!(results.contains(&id), "висящий tool_use `{name}` ({id})");
    }
}

/// Контекст 5000 токенов: порог — 4000.
fn small_context() -> CompactionConfig {
    CompactionConfig::new().with_context_limit(5000)
}

/// Расход выше порога [`small_context`]: 4096 токенов.
fn usage_over_threshold() -> Usage {
    Usage::new(4000, 96)
}

fn approval_id(events: &[Event]) -> String {
    events
        .iter()
        .find_map(|event| match event {
            Event::ApprovalRequired { id, .. } => Some(id.clone()),
            _ => None,
        })
        .expect("аппрув не запрашивался")
}

// ─────────────── общие помощники разделов ───────────────

fn started_count(events: &[Event]) -> usize {
    tags(events)
        .iter()
        .filter(|tag| *tag == "tool_call_started")
        .count()
}

/// `write` файла `path` одним ответом модели.
fn write_script(id: &str, path: &str, content: &str) -> Script {
    tools_script(
        "",
        &[(id, "write", json!({"path": path, "content": content}))],
    )
}

/// `edit` (search/replace) одним ответом модели.
fn edit_script(id: &str, path: &str, old: &str, new: &str) -> Script {
    tools_script(
        "",
        &[(
            id,
            "edit",
            json!({"path": path, "old_string": old, "new_string": new}),
        )],
    )
}

fn bash_script(id: &str, command: &str) -> Script {
    tools_script("", &[(id, "bash", json!({"command": command}))])
}

/// `n` подряд записей `a.py` с разным содержимым (`call_1`…`call_n`).
fn churning_writes(n: usize) -> Vec<Script> {
    (1..=n)
        .map(|i| write_script(&format!("call_{i}"), "a.py", &format!("v{i}")))
        .collect()
}

/// Все `Nudge` как `(id, guard, message)`.
fn nudges(events: &[Event]) -> Vec<(String, Guard, String)> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Nudge { id, guard, message } => Some((id.clone(), *guard, message.clone())),
            _ => None,
        })
        .collect()
}

/// Id вызовов, получивших подсказку write-churn.
fn churn_ids(events: &[Event]) -> Vec<String> {
    nudges(events)
        .into_iter()
        .filter(|(_, guard, _)| *guard == Guard::WriteChurn)
        .map(|(id, ..)| id)
        .collect()
}

/// Каждый `Nudge` идёт сразу за `ToolCallFinished` своего вызова.
fn assert_nudge_follows_its_result(events: &[Event]) {
    for (index, event) in events.iter().enumerate() {
        if let Event::Nudge { id, .. } = event {
            assert!(
                matches!(
                    index.checked_sub(1).map(|prev| &events[prev]),
                    Some(Event::ToolCallFinished { id: finished, .. }) if finished == id
                ),
                "Nudge {id} не следует за своим результатом: {events:?}"
            );
        }
    }
}

mod compaction;
mod loop_detection;
mod memory_prompt;
mod post_edit_sensor;
mod turn;
mod write_churn;
