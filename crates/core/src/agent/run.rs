//! Цикл агента внутри tokio-задачи: ходы, сэмплинг, тулы, компакция.

use std::sync::Arc;

use futures::StreamExt;
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;
use uuid::Uuid;

use crate::compact::{self, CompactionError};
use crate::event::{Event, Guard, Op, StopReason};
use crate::message::{ContentBlock, Message, Usage};
use crate::permission::{self, PermissionCheck};
use crate::post_edit::{self};
use crate::provider::{Provider, ProviderError, ProviderRequest, StreamChunk, ToolDef};
use crate::session::{SessionItem, SessionRecorder};
use crate::tools::{ToolCtx, ToolRegistry};

use super::AgentConfig;
use super::guards::{
    LoopDetector, LoopVerdict, WriteChurnDetector, churn_nudge, loop_nudge_message,
    repeated_call_result,
};
use super::ops::{Approval, OpChannel, Raced, race_ops, race_ops_awaiting, wait_for_approval};

/// Запрошенный моделью тул-колл, вынутый из ответа.
#[derive(Debug, Clone)]
pub(super) struct PendingCall {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) input: Value,
}

/// Исход исполнения тул-коллов одного ответа модели.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ToolRound {
    /// Все результаты в истории — идём к модели снова.
    Continue,
    /// Ход прерван пользователем.
    Interrupted,
}

/// Состояние запущенного агента: всё, что живёт внутри tokio-задачи.
pub(super) struct AgentLoop {
    pub(super) provider: Arc<dyn Provider>,
    pub(super) registry: ToolRegistry,
    pub(super) config: AgentConfig,
    pub(super) recorder: Option<SessionRecorder>,
    pub(super) system: String,
    pub(super) tool_defs: Vec<ToolDef>,
    pub(super) history: Vec<Message>,
    /// Счётчики последнего ответа провайдера — основной сигнал занятости
    /// контекста. Сбрасывается компакцией: старый `usage` описывает промпт,
    /// которого больше нет.
    pub(super) last_usage: Option<Usage>,
    /// Шторм-защита порога: история уже сжата, а свежего `Usage` с тех пор
    /// провайдер не присылал. Пока флаг поднят, проактивная компакция молчит:
    /// оценка без `Usage` — грубая байтовая, и сжимать по ней саммари снова и
    /// снова — шторм суммаризаций вместо работы.
    pub(super) compacted_since_usage: bool,
    pub(super) events: UnboundedSender<Event>,
    pub(super) ops: OpChannel,
    pub(super) cancel: CancellationToken,
}

/// Исход проверки порога компакции.
pub(super) enum Threshold {
    /// История не тронута: порог не пройден, сжатие ждёт свежего `Usage` или
    /// не удалось (ошибка уже отдана наружу).
    Kept,
    /// История сжата.
    Compacted,
    /// Компакция прервана ([`Op::Interrupt`] или отмена снаружи).
    Interrupted,
}

/// Исход компакции внутри цикла.
pub(super) enum Compaction {
    /// История сжата; событие и записи сессии уже отданы.
    Done,
    /// Компакция прервана ([`Op::Interrupt`] или отмена снаружи).
    Interrupted,
    /// Сжать не удалось.
    Failed(CompactionError),
}

impl AgentLoop {
    /// Разбор команд, пока канал жив.
    pub(super) async fn run(mut self) {
        while let Some(op) = self.ops.next().await {
            match op {
                Op::UserInput { text } => self.run_turn(text, Uuid::new_v4().to_string()).await,
                Op::Interrupt => tracing::debug!("Interrupt вне хода — нечего прерывать"),
                Op::Approve { id, .. } => {
                    tracing::debug!(%id, "Approve без ожидающего тул-колла — игнорируем");
                }
                Op::Compact => self.run_manual_compaction().await,
                Op::Clear => self.clear_history(),
            }
        }

        if let Some(recorder) = self.recorder.take() {
            recorder.close().await;
        }
    }

    /// Один ход: ввод пользователя → цикл сэмплинга → `TurnFinished`.
    #[tracing::instrument(target = "mark2.telemetry", name = "mark2.turn", skip_all, fields(turn.id = %turn_id, outcome = tracing::field::Empty, otel.status_code = tracing::field::Empty))]
    async fn run_turn(&mut self, text: String, turn_id: String) {
        let turn_cancel = self.cancel.child_token();

        self.emit(Event::TurnStarted {
            turn_id: turn_id.clone(),
        });
        self.record(SessionItem::turn_started(turn_id.as_str()));

        // Проактивная компакция — до того, как ввод попадёт в историю: иначе
        // свежая просьба пользователя тут же уехала бы в скрытые.
        if let Threshold::Interrupted = self.compact_on_threshold(&turn_cancel).await {
            let reason = StopReason::Cancelled;
            tracing::Span::current().record("outcome", "Cancelled");
            self.drop_deferred_input();
            self.emit(Event::TurnFinished { reason });
            self.record(SessionItem::turn_finished(turn_id.as_str(), reason));
            return;
        }

        self.push_message(Message::user(text));

        let reason = self.sample_loop(&turn_cancel).await;
        tracing::Span::current().record("outcome", tracing::field::debug(reason));
        if matches!(reason, StopReason::Error | StopReason::MaxTurns) {
            tracing::Span::current().record("otel.status_code", "ERROR");
        }
        if reason == StopReason::Cancelled {
            self.drop_deferred_input();
        }

        self.emit(Event::TurnFinished { reason });
        self.record(SessionItem::turn_finished(turn_id.as_str(), reason));
    }

    /// Прерывание значит «стоп»: ввод, присланный посреди хода и отложенный
    /// в буфер команд, не запускается следующим ходом сам — он сбрасывается,
    /// а фронтенд узнаёт об этом [`Event::Warning`] (решать, отправлять ли
    /// снова, — человеку). Аппрувы прерванного хода тоже больше не нужны.
    pub(super) fn drop_deferred_input(&mut self) {
        let before = self.ops.pending.len();
        let mut dropped_inputs = 0;
        self.ops.pending.retain(|op| match op {
            Op::UserInput { .. } => {
                dropped_inputs += 1;
                false
            }
            Op::Approve { .. } => false,
            Op::Interrupt | Op::Compact | Op::Clear => true,
        });
        if before != self.ops.pending.len() {
            tracing::debug!(
                dropped = before - self.ops.pending.len(),
                "буфер команд прерванного хода сброшен"
            );
        }
        if dropped_inputs > 0 {
            self.emit(Event::Warning {
                message: format!("ход прерван: отложенный ввод ({dropped_inputs}) не отправлен"),
            });
        }
    }

    /// Очистка истории ([`Op::Clear`]): новый разговор в той же сессии.
    /// В журнал — маркер [`SessionItem::Cleared`], по нему resume начинает
    /// историю заново.
    pub(super) fn clear_history(&mut self) {
        self.history.clear();
        self.last_usage = None;
        self.compacted_since_usage = false;
        self.record(SessionItem::Cleared);
        self.emit(Event::Cleared);
    }

    /// Ручная компакция вне хода ([`Op::Compact`]).
    pub(super) async fn run_manual_compaction(&mut self) {
        if !self.history.iter().any(Message::is_agent_visible) {
            tracing::debug!("Op::Compact: в истории нет видимых модели сообщений");
            self.emit(Event::Warning {
                message: "сжимать нечего: история пуста".to_string(),
            });
            return;
        }

        let cancel = self.cancel.child_token();
        match self.compact_history(&cancel).await {
            Compaction::Done => {}
            Compaction::Interrupted => {
                tracing::debug!("ручная компакция прервана");
                self.emit(Event::Warning {
                    message: "компакция прервана, история не тронута".to_string(),
                });
            }
            Compaction::Failed(error) => {
                tracing::warn!(%error, "ручная компакция не удалась");
                self.emit(Event::Error {
                    message: error.to_string(),
                });
            }
        }
    }

    /// Пора ли сжимать по порогу: оценка занятости перевалила порог из конфига,
    /// и после прошлой компакции провайдер уже прислал свежий `Usage`.
    pub(super) fn needs_compaction(&self) -> bool {
        !self.compacted_since_usage
            && self.history.iter().any(Message::is_agent_visible)
            && self
                .config
                .compaction
                .should_compact(compact::estimate_tokens(&self.history, self.last_usage))
    }

    /// Проактивная компакция по порогу — перед ходом и между итерациями.
    ///
    /// Неудача хода не валит: оценка могла ошибаться, а настоящее переполнение
    /// поймает реактивная ветка. Наружу она уходит [`Event::Error`].
    pub(super) async fn compact_on_threshold(
        &mut self,
        turn_cancel: &CancellationToken,
    ) -> Threshold {
        if !self.needs_compaction() {
            return Threshold::Kept;
        }
        match self.compact_history(turn_cancel).await {
            Compaction::Done => Threshold::Compacted,
            Compaction::Interrupted => Threshold::Interrupted,
            Compaction::Failed(error) => {
                tracing::warn!(%error, "компакция по порогу не удалась");
                self.emit(Event::Error {
                    message: error.to_string(),
                });
                Threshold::Kept
            }
        }
    }

    /// Сжать историю: суммаризация через провайдера, скрытие старых сообщений,
    /// событие наружу и записи в сессию.
    ///
    /// Сессия остаётся append-only: маркер [`SessionItem::Compacted`], затем
    /// скрытые копии сообщений и саммари **дописываются** в JSONL — уже
    /// записанные строки не переписываются.
    pub(super) async fn compact_history(&mut self, turn_cancel: &CancellationToken) -> Compaction {
        let provider = Arc::clone(&self.provider);
        let model = self.config.model.clone();
        let last_usage = self.last_usage;
        let summarize = compact::compact(
            provider.as_ref(),
            &model,
            compact::SUMMARY_SYSTEM_PROMPT,
            &mut self.history,
            last_usage,
        );

        let outcome = match race_ops(summarize, &mut self.ops, turn_cancel).await {
            Raced::Interrupted => return Compaction::Interrupted,
            Raced::Done(Ok(outcome)) => outcome,
            Raced::Done(Err(error)) => return Compaction::Failed(error),
        };

        self.last_usage = None;
        self.compacted_since_usage = true;
        self.emit(Event::Compacted {
            tokens_before: outcome.tokens_before,
            tokens_after: outcome.tokens_after,
        });
        self.record(SessionItem::Compacted {
            tokens_before: outcome.tokens_before,
            tokens_after: outcome.tokens_after,
        });
        for message in outcome.hidden {
            self.record(SessionItem::message(message));
        }
        self.record(SessionItem::message(outcome.summary));

        Compaction::Done
    }

    /// Цикл сэмплинга: запрос → дельты → тулы → снова запрос.
    pub(super) async fn sample_loop(&mut self, turn_cancel: &CancellationToken) -> StopReason {
        let mut loops = LoopDetector::new(self.config.loop_detection);
        let mut churn = WriteChurnDetector::new(self.config.write_churn);
        for iteration in 0..self.config.max_turns {
            if turn_cancel.is_cancelled() {
                return StopReason::Cancelled;
            }

            // Компакция в итерации — одна: проактивная здесь или реактивная
            // ниже. Переполнение после неё валит ход, иначе цикл «сжали, снова
            // не влезло» не кончился бы никогда.
            let mut compacted = false;

            // Проактивная компакция между итерациями, до сборки запроса. Без неё
            // ход видел порог только на входе: в `-p` ход ровно один и история на
            // старте пуста, а ollama на переполнение не отказывает, а молча режет
            // начало промпта. Сжимать здесь безопасно: результаты прошлого раунда
            // уже в истории одним сообщением — у каждого `tool_use` есть пара, и
            // обе уходят в скрытые. Первую итерацию уже проверил `run_turn` — до
            // ввода пользователя, который сжимать рано: модель его ещё не видела.
            if iteration > 0 {
                match self.compact_on_threshold(turn_cancel).await {
                    Threshold::Kept => {}
                    Threshold::Compacted => compacted = true,
                    Threshold::Interrupted => return StopReason::Cancelled,
                }
            }

            // Один ответ модели. Переполнение контекста — что до стрима, что
            // внутри него (llama-server отдаёт его error-фреймом уже в SSE) —
            // лечится компакцией и ровно одним повтором.
            let (message, usage) = 'request: loop {
                let span = tracing::info_span!(target: "mark2.telemetry", "mark2.model", gen_ai.usage.input_tokens = tracing::field::Empty, gen_ai.usage.output_tokens = tracing::field::Empty, otel.status_code = tracing::field::Empty);
                let provider = Arc::clone(&self.provider);
                let request = self.build_request();
                let raced = race_ops(provider.stream(request), &mut self.ops, turn_cancel).await;
                let mut stream = match raced {
                    Raced::Interrupted => return StopReason::Cancelled,
                    Raced::Done(Ok(stream)) => stream,
                    Raced::Done(Err(ProviderError::ContextLengthExceeded)) if !compacted => {
                        span.record("otel.status_code", "ERROR");
                        drop(span);
                        compacted = true;
                        match self.compact_history(turn_cancel).await {
                            Compaction::Done => continue 'request,
                            Compaction::Interrupted => return StopReason::Cancelled,
                            Compaction::Failed(error) => return self.fail(error),
                        }
                    }
                    Raced::Done(Err(error)) => {
                        span.record("otel.status_code", "ERROR");
                        return self.fail(error);
                    }
                };

                let mut complete: Option<(Message, Usage)> = None;
                loop {
                    let raced = race_ops(stream.next(), &mut self.ops, turn_cancel).await;
                    match raced {
                        Raced::Interrupted => return StopReason::Cancelled,
                        Raced::Done(None) => break,
                        Raced::Done(Some(Err(ProviderError::ContextLengthExceeded)))
                            if !compacted =>
                        {
                            span.record("otel.status_code", "ERROR");
                            drop(span);
                            compacted = true;
                            match self.compact_history(turn_cancel).await {
                                // Повтор после уже отданных дельт может
                                // повторить кусок текста в UI — это дешевле
                                // мёртвого хода.
                                Compaction::Done => continue 'request,
                                Compaction::Interrupted => return StopReason::Cancelled,
                                Compaction::Failed(error) => return self.fail(error),
                            }
                        }
                        Raced::Done(Some(Err(error))) => {
                            span.record("otel.status_code", "ERROR");
                            return self.fail(error);
                        }
                        Raced::Done(Some(Ok(chunk))) => match chunk {
                            StreamChunk::TextDelta(text) => self.emit(Event::TextDelta { text }),
                            StreamChunk::ThinkingDelta(text) => {
                                self.emit(Event::ThinkingDelta { text })
                            }
                            // В MVP наружу не транслируется: аргументы всё
                            // равно уедут целиком в ToolCallStarted.
                            StreamChunk::ToolCallDelta { .. } => {}
                            StreamChunk::Complete { message, usage } => {
                                complete = Some((message, usage))
                            }
                        },
                    }
                }

                let Some(complete) = complete else {
                    span.record("otel.status_code", "ERROR");
                    self.emit(Event::Error {
                        message: "провайдер закрыл поток, не отдав готовое сообщение".to_string(),
                    });
                    return StopReason::Error;
                };
                span.record("gen_ai.usage.input_tokens", complete.1.input_tokens);
                span.record("gen_ai.usage.output_tokens", complete.1.output_tokens);
                break 'request complete;
            };

            // Типы аргументов — к схемам тулов (`"60"` → `60`), до истории,
            // событий, сессии и детектора зацикливания: везде лежат ровно те
            // аргументы, которые получит тул. Сообщение в историю ещё не
            // попало — append-only не нарушается.
            // Каждое приведение — `ArgumentsCoerced` наружу: по счётчику видно,
            // востребована ли фича (её выключатель — `[agent] arg_coercion`).
            let mut message = message;
            for block in &mut message.content {
                if let ContentBlock::ToolUse { id, name, input } = block {
                    let fields = self.registry.coerce_input(name, input);
                    if !fields.is_empty() {
                        self.emit(Event::ArgumentsCoerced {
                            id: id.clone(),
                            name: name.clone(),
                            fields,
                        });
                    }
                }
            }

            let calls: Vec<PendingCall> = message
                .tool_uses()
                .map(|(id, name, input)| PendingCall {
                    id: id.to_string(),
                    name: name.to_string(),
                    input: input.clone(),
                })
                .collect();

            // Свежий замер занятости — порог снова вправе сработать.
            self.last_usage = Some(usage);
            self.compacted_since_usage = false;
            self.push_message(message.clone());
            self.emit(Event::MessageComplete { message });
            self.emit(Event::Usage { usage });

            if calls.is_empty() {
                return StopReason::Completed;
            }
            match self
                .run_tool_calls(calls, &mut loops, &mut churn, turn_cancel)
                .await
            {
                ToolRound::Continue => {}
                ToolRound::Interrupted => return StopReason::Cancelled,
            }
        }

        StopReason::MaxTurns
    }

    /// Исполнить тул-коллы одного ответа модели — по порядку, по одному.
    ///
    /// Результаты уходят в историю **одним** сообщением из `ToolResult`-блоков,
    /// по блоку на каждый `tool_use` — включая запрещённые, отклонённые,
    /// заблокированные детектором зацикливания и не дошедшие до исполнения.
    ///
    /// Детектор зацикливания смотрит на вызов **до** исполнения (и может его
    /// не пустить), сенсор write-churn — **после** (и только дописывает
    /// подсказку к результату). Счётчики у них независимы. Post-edit сенсор —
    /// тоже после: запускается за успешной записью и дописывает свой вывод,
    /// если проверка не прошла.
    pub(super) async fn run_tool_calls(
        &mut self,
        calls: Vec<PendingCall>,
        loops: &mut LoopDetector,
        churn: &mut WriteChurnDetector,
        turn_cancel: &CancellationToken,
    ) -> ToolRound {
        let mut results: Vec<ContentBlock> = Vec::with_capacity(calls.len());
        let mut round = ToolRound::Continue;

        for call in &calls {
            // Детектор — до политики: спрашивать пользователя про вызов,
            // который всё равно не будет исполнен, незачем.
            match loops.observe(&call.name, &call.input) {
                LoopVerdict::Run => {}
                LoopVerdict::Block { repeats } => {
                    let result = repeated_call_result(repeats - 1);
                    self.finish_tool_call(&mut results, call, result, true);
                    self.nudge(
                        call,
                        Guard::LoopDetection,
                        loop_nudge_message(&call.name, repeats),
                    );
                    continue;
                }
            }

            // Гейт — для зарегистрированных тулов. Имя не из реестра
            // (галлюцинация модели) исполнить нечего: реестр сам ответит
            // «Unknown tool …» со списком доступных. Без этой развилки
            // запертый по умолчанию незнакомец (`permission::is_gated`)
            // спрашивал бы пользователя о несуществующем туле, а в
            // `read_only` получал бы отказ вместо подсказки.
            let check = if self.registry.get(&call.name).is_some() {
                self.config.policy.check(&call.name)
            } else {
                PermissionCheck::Allowed
            };
            match check {
                PermissionCheck::Allowed => {}
                PermissionCheck::Denied { reason } => {
                    self.finish_tool_call(&mut results, call, reason, true);
                    continue;
                }
                PermissionCheck::NeedsApproval => {
                    self.emit(Event::ApprovalRequired {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        input: call.input.clone(),
                    });
                    let approval = wait_for_approval(&call.id, &mut self.ops, turn_cancel).await;
                    match approval {
                        Approval::Allow => {}
                        Approval::Deny => {
                            let reason = permission::user_denial(&call.name);
                            self.finish_tool_call(&mut results, call, reason, true);
                            continue;
                        }
                        Approval::Interrupted => {
                            round = ToolRound::Interrupted;
                            break;
                        }
                    }
                }
            }

            self.emit(Event::ToolCallStarted {
                id: call.id.clone(),
                name: call.name.clone(),
                input: call.input.clone(),
            });

            // Промежуточный вывод (`bash`) — наружу событиями по мере чтения;
            // в историю и сессию идёт только итоговый результат.
            let events = self.events.clone();
            let output_id = call.id.clone();
            let sink: crate::tools::OutputSink = Arc::new(move |chunk: &str| {
                let _ = events.send(Event::ToolCallOutput {
                    id: output_id.clone(),
                    chunk: chunk.to_string(),
                });
            });
            let ctx = ToolCtx::with_cancel(self.config.cwd.clone(), turn_cancel.child_token())
                .with_output(sink);
            let tool_span = tracing::info_span!(target: "mark2.telemetry", "mark2.tool", tool.name = %call.name, tool.call.id = %call.id, outcome = tracing::field::Empty, otel.status_code = tracing::field::Empty);
            let execution = self.registry.execute(&call.name, call.input.clone(), &ctx);
            let (output, mut cancelled) = race_ops_awaiting(execution, &mut self.ops, turn_cancel)
                .instrument(tool_span.clone())
                .await;
            tool_span.record(
                "outcome",
                if cancelled {
                    "cancelled"
                } else if output.is_error {
                    "failed"
                } else {
                    "passed"
                },
            );
            if output.is_error {
                tool_span.record("otel.status_code", "ERROR");
            }

            // Запись исполнена в любом случае; подсказка лишь дописывается к
            // её результату, и тот остаётся успешным — иначе модель решила бы,
            // что запись не удалась, и переписала бы файл ещё раз.
            let verdict = churn.observe(&call.name, &call.input, output.is_error, &self.config.cwd);
            let mut nudge = churn_nudge(verdict, &call.input, &self.config.cwd);

            // Post-edit сенсор — только после успешной записи и только если
            // настроен: без конфига ни процесса, ни байта в результате.
            // Отмена хода (`Op::Interrupt`) гасит и его: команда убивается, а
            // результат записи остаётся без секции.
            let mut check = None;
            if let Some(post_edit) = &self.config.post_edit
                && post_edit::applies_to(&call.name)
                && !output.is_error
                && !cancelled
            {
                let check_cancel = turn_cancel.child_token();
                let run = post_edit::run(post_edit, &self.config.cwd, &check_cancel);
                let (report, interrupted) = race_ops_awaiting(run, &mut self.ops, turn_cancel)
                    .instrument(tool_span.clone())
                    .await;
                cancelled = interrupted;
                if let Some(report) = report {
                    // Модель только что увидела настоящую ошибку — ровно то,
                    // к чему зовёт подсказка write-churn: серия окончена,
                    // подсказка про «запусти» уже лишняя.
                    churn.observe_run();
                    nudge = None;
                    check = Some(report);
                }
            }

            let mut content = output.content;
            if let Some(nudge) = &nudge {
                content.push_str("\n\n");
                content.push_str(&nudge.note);
            }
            if let Some(report) = &check {
                content.push_str("\n\n");
                content.push_str(&report.note);
            }

            self.finish_tool_call(&mut results, call, content, output.is_error);
            if let Some(nudge) = nudge {
                self.nudge(call, Guard::WriteChurn, nudge.message);
            }
            if let Some(report) = check {
                self.nudge(call, Guard::PostEdit, report.marker);
            }
            if cancelled {
                round = ToolRound::Interrupted;
                break;
            }
        }

        // Тул-коллы, до которых ход не дошёл, всё равно получают результат:
        // без пары `tool_use` ломает следующий запрос.
        let unreached = permission::interrupted_result();
        for call in calls.iter().skip(results.len()) {
            results.push(ContentBlock::tool_error(
                call.id.as_str(),
                unreached.clone(),
            ));
        }
        if !results.is_empty() {
            self.push_message(Message::tool(results));
        }

        round
    }

    /// Событие завершения тул-колла плюс блок результата для истории.
    pub(super) fn finish_tool_call(
        &self,
        results: &mut Vec<ContentBlock>,
        call: &PendingCall,
        content: String,
        is_error: bool,
    ) {
        self.emit(Event::ToolCallFinished {
            id: call.id.clone(),
            content: content.clone(),
            is_error,
        });
        results.push(ContentBlock::ToolResult {
            tool_use_id: call.id.clone(),
            content,
            is_error,
        });
    }

    /// Сработал предохранитель: [`Event::Nudge`] наружу — сразу после
    /// `ToolCallFinished` вызова, к которому относится подсказка.
    pub(super) fn nudge(&self, call: &PendingCall, guard: Guard, message: String) {
        tracing::debug!(id = %call.id, guard = guard.as_str(), %message, "предохранитель");
        self.emit(Event::Nudge {
            id: call.id.clone(),
            guard,
            message,
        });
    }

    /// Запрос к провайдеру из текущего состояния.
    pub(super) fn build_request(&self) -> ProviderRequest {
        ProviderRequest {
            model: self.config.model.clone(),
            system: self.system.clone(),
            messages: self
                .history
                .iter()
                .filter(|message| message.is_agent_visible())
                .cloned()
                .collect(),
            tools: self.tool_defs.clone(),
            max_tokens: self.config.max_tokens,
            temperature: self.config.temperature,
        }
    }

    /// Ход не вытянул: наружу — [`Event::Error`], ход — `TurnFinished{Error}`.
    pub(super) fn fail(&self, error: impl std::fmt::Display) -> StopReason {
        self.emit(Event::Error {
            message: error.to_string(),
        });
        StopReason::Error
    }

    /// Дописать сообщение в историю и в сессию. История append-only: сообщения
    /// только добавляются.
    pub(super) fn push_message(&mut self, message: Message) {
        self.record(SessionItem::message(message.clone()));
        self.history.push(message);
    }

    /// Записать элемент сессии, если запись включена.
    pub(super) fn record(&self, item: SessionItem) {
        if let Some(recorder) = &self.recorder {
            recorder.record(item);
        }
    }

    /// Отдать событие наружу. Закрытый приёмник — не повод ронять ход.
    pub(super) fn emit(&self, event: Event) {
        if self.events.send(event).is_err() {
            tracing::debug!("приёмник событий закрыт, событие потеряно");
        }
    }
}
