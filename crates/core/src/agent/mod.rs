//! Agent loop — то, что связывает провайдера, тулы, политику доступа и запись
//! сессии в один работающий агент.
//!
//! Снаружи модуль выглядит как канал: [`Agent::spawn`] отдаёт [`AgentHandle`]
//! (в него кладут [`Op`]) и `UnboundedReceiver<Event>` (из него читают
//! [`Event`]). Никакого UI ядро не знает: CLI — лишь первый потребитель этого
//! канала, TUI и ACP придут к нему же.
//!
//! # Ход
//!
//! [`Op::UserInput`] запускает ход: `TurnStarted` → цикл сэмплинга. Каждая
//! итерация — запрос к провайдеру, трансляция дельт в события и, если модель
//! попросила тулы, их последовательное выполнение:
//!
//! ```text
//! Op::UserInput ─┐
//!                ▼
//!         Event::TurnStarted
//!                ▼
//!   ┌──► provider.stream() ──► TextDelta / ThinkingDelta ──► MessageComplete + Usage
//!   │            │
//!   │            ├─ нет tool_use ──► TurnFinished{Completed}
//!   │            │
//!   │            └─ есть tool_use ──► гейт политики ──► ApprovalRequired ⇄ Op::Approve
//!   │                                       │
//!   │                                       ▼
//!   │                          ToolCallStarted ──► ToolCallFinished
//!   └───────── tool results одним сообщением в историю ◄────┘
//! ```
//!
//! Предохранители три:
//!
//! * `max_turns` итераций сэмплинга на ход (`TurnFinished{MaxTurns}`);
//! * **детектор зацикливания** (`loop_detection`): N-й подряд идентичный
//!   тул-колл (то же имя, тот же сериализованный `input`) не исполняется —
//!   модель получает `is_error`-результат «не повторяй, ответь текстом» и
//!   [`Event::Nudge`] наружу. Ход детектор не останавливает: жёсткий стоп
//!   на 2×N снят по сигналу из `docs/decisions.md` (ноль срабатываний в
//!   полных прогонах матрицы) — упрямый повтор кончается `max_turns`, но
//!   каждый следующий вызов дёшев: он не исполняется;
//! * **сенсор write-churn** (`write_churn`): N-я подряд успешная запись
//!   (`write`/`edit`, в любой смеси) в один и тот же путь без единого
//!   исполненного `bash` между записями исполняется как обычно, но к её
//!   результату приложена подсказка «запусти и прочитай реальную ошибку,
//!   прежде чем переписывать»; с 2×N-й подсказка жёсткая («смени стратегию»).
//!   Ход не останавливается никогда: переписать файл — законная работа. Так
//!   «мечутся» модели на проектных задачах: файл переписывается целиком раз
//!   за разом с чуть другим содержимым и ни разу не запускается — вызовы не
//!   идентичны, детектор зацикливания их не видит.
//!
//! Счётчики у детектора и сенсора свои и друг друга не трогают. Срабатывание
//! любого из них видно наружу как [`Event::Nudge`] (CLI печатает его в stderr
//! маркером `[agent] <guard>`) сразу после `ToolCallFinished` того вызова, к
//! которому относится подсказка.
//!
//! **Post-edit сенсор** ([`crate::post_edit`], `post_edit`; по умолчанию
//! выключен) — не предохранитель, а контур верификации: после каждого
//! успешного `write`/`edit` цикл сам запускает настроенную команду проверки
//! (под тем же токеном хода — `Op::Interrupt` её убивает). Прошла — тишина;
//! не прошла — её вывод дописывается к результату той же записи (тот остаётся
//! успешным), а наружу уходит `Nudge` с [`Guard::PostEdit`](crate::event::Guard::PostEdit) (`[agent]
//! post_edit: exit N`). Проваленная проверка — это запуск, вывод которого
//! модель увидела, поэтому серия write-churn на ней обрывается, а подсказка
//! write-churn к этой записи не прикладывается.
//!
//! # Инварианты
//!
//! * **История append-only.** Сообщения только дописываются, никогда не
//!   переписываются: префикс промпта обязан быть стабильным, иначе KV-кэш
//!   локального сервера инвалидируется на каждом запросе. Фильтр сборки
//!   запроса — `agent_visible`; компакция ничего не удаляет, а лишь снимает
//!   этот флаг (см. [`crate::compact`]).
//! * **У каждого `tool_use` есть парный `tool_result`.** Даже если ход прерван
//!   или тул запрещён политикой: строгие OpenAI-совместимые сервера отвергают
//!   запрос с «висящим» тул-коллом.
//! * **Отказ и ошибка — это данные для модели.** Запрет политики, отказ
//!   пользователя, невалидные аргументы — всё возвращается как tool result с
//!   `is_error = true` и текстом «что не так и что делать»; модель чинится сама
//!   (retry-with-error).
//! * **Отмена — один примитив.** [`CancellationToken`]: у хода свой дочерний
//!   токен, у каждого тул-колла — дочерний от него. [`AgentHandle::cancel_token`]
//!   отдаёт корневой: его отмена гасит и текущий ход, и все следующие.
//!
//! # Компакция
//!
//! Четыре входа в [`crate::compact::compact`]:
//!
//! * **перед ходом**, до того как ввод пользователя попадёт в историю: если
//!   оценка занятости перевалила `threshold × context_limit`
//!   ([`crate::compact::CompactionConfig`]). Порядок важен — свежая просьба
//!   пользователя обязана пережить сжатие видимой;
//! * **между итерациями** хода — тот же порог перед каждой итерацией, кроме
//!   первой, когда результаты прошлого раунда тулов уже в истории. Без этой
//!   точки порог не видели бы однократный `-p` и сервера, которые на
//!   переполнение не отказывают, а молча режут промпт (ollama);
//! * **реактивно**, на [`ProviderError::ContextLengthExceeded`](crate::provider::ProviderError::ContextLengthExceeded) — как до
//!   стрима, так и error-фреймом внутри него: сжать и повторить запрос
//!   **ровно один раз**. Компакция в итерации одна: переполнение после неё
//!   (реактивной или проактивной) и переполнение на самой суммаризации
//!   завершают ход `Error`;
//! * **вручную**, по [`Op::Compact`] вне хода.
//!
//! Шторм-защита порога: после любой компакции он молчит, пока провайдер не
//! пришлёт свежий [`Usage`](crate::message::Usage). Оценка без него — грубая байтовая, и даже если
//! сразу после сжатия она выше порога, цикл идёт сэмплить, а не пересжимает
//! саммари; страхует реактивная ветка.
//!
//! Наружу это видно как [`Event::Compacted`], в сессию — как
//! [`SessionItem::Compacted`](crate::session::SessionItem::Compacted), скрытые копии сообщений и саммари.
//!
//! # Что ядро НЕ делает в MVP
//!
//! `StreamChunk::ToolCallDelta` наружу не транслируется (аргументы всё равно
//! показываются целиком в `ToolCallStarted`), а тул-коллы исполняются строго
//! последовательно.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

use crate::compact::CompactionConfig;
use crate::event::{Event, Op};
use crate::memory::{self, Memory};
use crate::message::Message;
use crate::permission::PermissionPolicy;
use crate::post_edit::PostEditCheck;
use crate::prompt;
use crate::provider::{Provider, ToolDef};
use crate::session::SessionRecorder;
use crate::skills::{self, Skill};
use crate::tools::ToolRegistry;

mod guards;
mod ops;
mod run;
#[cfg(test)]
mod tests;

use ops::OpChannel;
use run::AgentLoop;

/// Сколько раз за один ход агент готов сходить к модели, если не задано иное.
pub const DEFAULT_MAX_TURNS: usize = 50;

/// Порог детектора зацикливания по умолчанию: третий подряд идентичный
/// тул-колл не исполняется.
pub const DEFAULT_LOOP_DETECTION: usize = 3;

/// Порог сенсора write-churn по умолчанию: третья подряд запись в один файл
/// без запуска между записями получает мягкую подсказку, шестая — жёсткую.
pub const DEFAULT_WRITE_CHURN: usize = 3;

/// Настройки агента.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentConfig {
    /// Идентификатор модели в терминах сервера.
    pub model: String,
    /// Предохранитель: максимум итераций сэмплинга на один ход.
    pub max_turns: usize,
    /// Верхняя граница генерации, если задана.
    pub max_tokens: Option<u32>,
    /// Температура сэмплинга, если задана.
    pub temperature: Option<f32>,
    /// Политика доступа к тулам.
    pub policy: PermissionPolicy,
    /// Рабочая директория: от неё резолвятся пути тулов и от неё вверх ищутся
    /// `AGENTS.md`, `.mark2.memory.md` и `.mark2/skills/`.
    pub cwd: PathBuf,
    /// Когда и как сжимать историю.
    pub compaction: CompactionConfig,
    /// Детектор зацикливания: с какого подряд идентичного тул-колла перестать
    /// его исполнять (ход при этом не останавливается). `0` — детектор
    /// выключен; `1` равносилен `2` (иначе блокировался бы любой
    /// первый вызов).
    pub loop_detection: usize,
    /// Сенсор write-churn: с какой подряд записи (`write`/`edit`) в один и тот
    /// же путь без единого `bash` между ними прикладывать к результату записи
    /// подсказку «запусти, прежде чем переписывать»; с удвоенного порога она
    /// жёсткая. Запись не блокируется никогда. `0` — сенсор выключен (в TOML
    /// это `write_churn = false`, `true` — порог по умолчанию); `1` равносилен
    /// `2` (иначе подсказку получала бы любая первая запись).
    pub write_churn: usize,
    /// Файл памяти вместо ближайшего `.mark2.memory.md` от `cwd`
    /// ([`crate::memory`]); относительный — от `cwd`. Файла нет — памяти нет.
    pub memory_file: Option<PathBuf>,
    /// Post-edit сенсор ([`crate::post_edit`]): проверка после каждого
    /// успешного `write`/`edit`. `None` (по умолчанию) — сенсора нет вовсе.
    pub post_edit: Option<PostEditCheck>,
    /// Искать ли скиллы ([`crate::skills`]) при сборке агента (по
    /// умолчанию да). `false` — ни поиска, ни секции промпта, ни тула
    /// `skill` (`[agent] skills = false` — абляция бенча).
    pub skills: bool,
    /// Пользовательский корень скиллов (`~/.config/mark2/skills/`,
    /// [`crate::skills::user_skills_dir`]) — второй после проектного
    /// `.mark2/skills/`. По умолчанию `None`: ядро само `$HOME` не читает,
    /// корень передаёт фронтенд (CLI), — так тесты ядра не видят скиллов
    /// разработчика.
    pub user_skills_dir: Option<PathBuf>,
    /// Правило самопроверки в системном промпте («перед "готово" проверь как
    /// пользователь», [`prompt::SELF_CHECK_RULE`]). По умолчанию включено;
    /// `false` убирает строку целиком — для задач без UI, где она стоит
    /// времени без выигрыша (`docs/decisions.md`).
    pub self_check: bool,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            model: String::new(),
            max_turns: DEFAULT_MAX_TURNS,
            max_tokens: None,
            temperature: None,
            policy: PermissionPolicy::default(),
            cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            compaction: CompactionConfig::default(),
            loop_detection: DEFAULT_LOOP_DETECTION,
            write_churn: DEFAULT_WRITE_CHURN,
            memory_file: None,
            post_edit: None,
            skills: true,
            user_skills_dir: None,
            self_check: true,
        }
    }
}

impl AgentConfig {
    /// Конфиг для модели; остальное — дефолты.
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            ..Self::default()
        }
    }

    /// Задать рабочую директорию.
    #[must_use]
    pub fn with_cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = cwd.into();
        self
    }

    /// Задать политику доступа.
    #[must_use]
    pub fn with_policy(mut self, policy: PermissionPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Задать предохранитель `max_turns`.
    #[must_use]
    pub fn with_max_turns(mut self, max_turns: usize) -> Self {
        self.max_turns = max_turns;
        self
    }

    /// Задать лимит генерации.
    #[must_use]
    pub fn with_max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = Some(max_tokens);
        self
    }

    /// Задать температуру.
    #[must_use]
    pub fn with_temperature(mut self, temperature: f32) -> Self {
        self.temperature = Some(temperature);
        self
    }

    /// Задать настройки компакции.
    #[must_use]
    pub fn with_compaction(mut self, compaction: CompactionConfig) -> Self {
        self.compaction = compaction;
        self
    }

    /// Задать порог детектора зацикливания (`0` — выключить).
    #[must_use]
    pub fn with_loop_detection(mut self, threshold: usize) -> Self {
        self.loop_detection = threshold;
        self
    }

    /// Включить или убрать правило самопроверки в промпте.
    #[must_use]
    pub fn with_self_check(mut self, enabled: bool) -> Self {
        self.self_check = enabled;
        self
    }

    /// Задать порог сенсора write-churn (`0` — выключить).
    #[must_use]
    pub fn with_write_churn(mut self, threshold: usize) -> Self {
        self.write_churn = threshold;
        self
    }

    /// Задать файл памяти явно, вместо поиска `.mark2.memory.md` от `cwd`.
    #[must_use]
    pub fn with_memory_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.memory_file = Some(path.into());
        self
    }

    /// Включить post-edit сенсор.
    #[must_use]
    pub fn with_post_edit(mut self, check: PostEditCheck) -> Self {
        self.post_edit = Some(check);
        self
    }

    /// Включить или выключить поиск скиллов.
    #[must_use]
    pub fn with_skills(mut self, enabled: bool) -> Self {
        self.skills = enabled;
        self
    }

    /// Задать пользовательский корень скиллов.
    #[must_use]
    pub fn with_user_skills_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.user_skills_dir = Some(dir.into());
        self
    }
}

/// Агент: провайдер + тулы + конфиг, ещё не запущенный.
///
/// Собирается синхронно (в том числе читает `AGENTS.md` и память),
/// запускается [`Agent::spawn`].
pub struct Agent {
    provider: Arc<dyn Provider>,
    registry: ToolRegistry,
    config: AgentConfig,
    recorder: Option<SessionRecorder>,
    system: String,
    /// Память, инъектированная в `system`; `None` — её там нет.
    memory: Option<Memory>,
    /// Скиллы, найденные при сборке: их список — в `system`, тела — у тула
    /// `skill` в реестре. Пусто — нет ни секции, ни тула.
    skills: Vec<Skill>,
    tool_defs: Vec<ToolDef>,
    history: Vec<Message>,
}

impl std::fmt::Debug for Agent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Agent")
            .field("provider", &self.provider.name())
            .field("config", &self.config)
            .field("tools", &self.registry.names())
            .field("recorded", &self.recorder.is_some())
            .field("memory", &self.memory.as_ref().map(|memory| &memory.path))
            .field(
                "skills",
                &self
                    .skills
                    .iter()
                    .map(|skill| skill.name.as_str())
                    .collect::<Vec<_>>(),
            )
            .field("history_len", &self.history.len())
            .finish()
    }
}

impl Agent {
    /// Собрать агента. Системный промпт строится здесь один раз
    /// ([`prompt::system_prompt_with_context`]: `AGENTS.md` рядом с `cwd`,
    /// список скиллов, [`crate::skills`], и память агента,
    /// [`crate::memory`]), список тулов фиксируется в порядке регистрации —
    /// оба обязаны быть стабильными между запросами. Поэтому и память, и
    /// скиллы читаются один раз: их правки по ходу сессии попадут в промпт
    /// следующей. Найден хоть один скилл — в конец реестра добавляется тул
    /// `skill` ([`ToolRegistry::with_skills`]) над тем же списком.
    pub fn new(provider: Arc<dyn Provider>, registry: ToolRegistry, config: AgentConfig) -> Self {
        let memory = memory::load_memory(&config.cwd, config.memory_file.as_deref());
        let skills = if config.skills {
            skills::load_skills(&config.cwd, config.user_skills_dir.as_deref())
        } else {
            Vec::new()
        };
        let system = prompt::system_prompt_with_context(
            &config.cwd,
            &skills,
            memory.as_ref(),
            config.self_check,
        );
        let registry = registry.with_skills(&skills);
        let tool_defs = registry.defs();
        Self {
            provider,
            registry,
            config,
            recorder: None,
            system,
            memory,
            skills,
            tool_defs,
            history: Vec::new(),
        }
    }

    /// Писать ход в JSONL-сессию. Писатель закрывается сам, когда агент
    /// останавливается (канал [`Op`] закрыт).
    #[must_use]
    pub fn with_recorder(mut self, recorder: SessionRecorder) -> Self {
        self.recorder = Some(recorder);
        self
    }

    /// Заменить системный промпт целиком (тесты, эвалы, `--system` в CLI).
    /// Память в нём уже не инъектирована — [`Agent::memory`] становится `None`.
    /// Секции скиллов в новом промпте тоже нет, но тул `skill` остаётся в
    /// реестре (список тулов уже зафиксирован): имён модель не видит, а
    /// неизвестное имя тул отбивает списком всех.
    #[must_use]
    pub fn with_system_prompt(mut self, system: impl Into<String>) -> Self {
        self.system = system.into();
        self.memory = None;
        self
    }

    /// Начать с готовой историей — resume сессии
    /// ([`crate::session::resume_history`]). Флаги видимости сообщений
    /// соблюдаются как есть: скрытое компакцией модели не уйдёт.
    #[must_use]
    pub fn with_history(mut self, history: Vec<Message>) -> Self {
        self.history = history;
        self
    }

    /// Системный промпт, с которым агент пойдёт к модели.
    pub fn system_prompt(&self) -> &str {
        &self.system
    }

    /// Память, инъектированная в системный промпт (для шапки сессии и
    /// отладки); `None` — памяти нет или промпт заменён целиком.
    pub fn memory(&self) -> Option<&Memory> {
        self.memory.as_ref()
    }

    /// Скиллы, найденные при сборке (по имени); пусто — нет ни секции
    /// промпта, ни тула `skill`.
    pub fn skills(&self) -> &[Skill] {
        &self.skills
    }

    /// Настройки агента.
    pub fn config(&self) -> &AgentConfig {
        &self.config
    }

    /// Запустить agent loop в отдельной tokio-задаче.
    ///
    /// Возвращает ручку для [`Op`] и приёмник [`Event`]. Задача живёт, пока жив
    /// хотя бы один [`AgentHandle`]: когда последний уходит, цикл дочитывает
    /// очередь, закрывает сессию и завершается.
    ///
    /// Если память обрезана по капу, первым событием стрима — ещё до хода —
    /// идёт [`Event::Warning`]: промпт собран, и человек должен узнать, что
    /// модель видит память не целиком.
    pub fn spawn(self) -> (AgentHandle, UnboundedReceiver<Event>) {
        let (op_tx, op_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();

        if let Some(message) = self
            .memory
            .as_ref()
            .and_then(|memory| memory.truncation_warning(&self.config.cwd))
        {
            // Приёмник ещё у нас в руках — отправка не может не пройти.
            let _ = event_tx.send(Event::Warning { message });
        }

        let agent_loop = AgentLoop {
            provider: self.provider,
            registry: self.registry,
            config: self.config,
            recorder: self.recorder,
            system: self.system,
            tool_defs: self.tool_defs,
            history: self.history,
            last_usage: None,
            compacted_since_usage: false,
            events: event_tx,
            ops: OpChannel {
                rx: op_rx,
                pending: VecDeque::new(),
                closed: false,
            },
            cancel: cancel.clone(),
        };

        let task = tokio::spawn(agent_loop.run().in_current_span());
        (
            AgentHandle {
                ops: op_tx,
                cancel,
                task,
            },
            event_rx,
        )
    }
}

/// Ручка запущенного агента: сюда кладут [`Op`].
#[derive(Debug)]
pub struct AgentHandle {
    ops: UnboundedSender<Op>,
    cancel: CancellationToken,
    task: JoinHandle<()>,
}

impl AgentHandle {
    /// Отправить команду агенту.
    ///
    /// Не блокирует и не паникует: если цикл уже остановлен, потеря команды
    /// логируется. Команды, пришедшие посреди чужого хода (новый ввод,
    /// аппрув не того тула), буферизуются и разбираются после его завершения —
    /// на этом вырастет steering из фазы 3.
    pub fn submit(&self, op: Op) {
        if let Err(error) = self.ops.send(op) {
            tracing::error!(%error, "agent loop остановлен, команда потеряна");
        }
    }

    /// Прервать текущий ход — то же, что [`Op::Interrupt`].
    pub fn interrupt(&self) {
        self.submit(Op::Interrupt);
    }

    /// Корневой токен отмены.
    ///
    /// Токены ходов — его дети, поэтому отмена корневого гасит текущий ход и
    /// все последующие. Для «прервать только этот ход» есть [`Op::Interrupt`].
    pub fn cancel_token(&self) -> CancellationToken {
        self.cancel.clone()
    }

    /// Остановить агента и дождаться, пока он закроет сессию.
    pub async fn shutdown(self) {
        let Self { ops, task, .. } = self;
        drop(ops);
        if let Err(error) = task.await {
            tracing::error!(%error, "задача agent loop завершилась аварийно");
        }
    }
}
