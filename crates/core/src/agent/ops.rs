//! Канал команд хода: буфер отложенных [`Op`], гонка будущего с
//! прерыванием и ожидание решения по подтверждению.

use std::collections::VecDeque;
use std::future::Future;

use tokio::sync::mpsc::UnboundedReceiver;
use tokio_util::sync::CancellationToken;

use crate::event::{ApprovalDecision, Op};

/// Канал команд плюс буфер того, что пришло не вовремя.
pub(super) struct OpChannel {
    pub(super) rx: UnboundedReceiver<Op>,
    /// Команды, полученные во время хода и к нему не относящиеся.
    pub(super) pending: VecDeque<Op>,
    /// Отправитель закрыт — ждать больше нечего.
    pub(super) closed: bool,
}

impl OpChannel {
    /// Следующая команда: сперва отложенные, потом из канала.
    pub(super) async fn next(&mut self) -> Option<Op> {
        if let Some(op) = self.pending.pop_front() {
            return Some(op);
        }
        if self.closed {
            return None;
        }
        match self.rx.recv().await {
            Some(op) => Some(op),
            None => {
                self.closed = true;
                None
            }
        }
    }

    /// Достать отложенный аппрув для конкретного тул-колла, если он пришёл
    /// раньше, чем мы начали его ждать.
    pub(super) fn take_pending_approval(&mut self, id: &str) -> Option<ApprovalDecision> {
        let position = self
            .pending
            .iter()
            .position(|op| matches!(op, Op::Approve { id: candidate, .. } if candidate == id))?;
        match self.pending.remove(position) {
            Some(Op::Approve { decision, .. }) => Some(decision),
            _ => None,
        }
    }
}

/// Исход гонки «полезная работа против входящих команд».
pub(super) enum Raced<T> {
    /// Работа доведена до конца.
    Done(T),
    /// Пришёл [`Op::Interrupt`] (или сработал токен отмены).
    Interrupted,
}

/// Дождаться `fut`, параллельно разбирая входящие команды.
///
/// [`Op::Interrupt`] отменяет токен хода и **бросает** `fut` — так рвётся
/// зависший стрим провайдера, который иначе не остановить. Прочие команды
/// откладываются в буфер.
pub(super) async fn race_ops<F: Future>(
    fut: F,
    ops: &mut OpChannel,
    turn_cancel: &CancellationToken,
) -> Raced<F::Output> {
    tokio::pin!(fut);
    loop {
        if ops.closed {
            return tokio::select! {
                output = &mut fut => Raced::Done(output),
                () = turn_cancel.cancelled() => Raced::Interrupted,
            };
        }
        tokio::select! {
            output = &mut fut => return Raced::Done(output),
            () = turn_cancel.cancelled() => return Raced::Interrupted,
            op = ops.rx.recv() => match op {
                Some(Op::Interrupt) => {
                    turn_cancel.cancel();
                    return Raced::Interrupted;
                }
                Some(other) => ops.pending.push_back(other),
                None => ops.closed = true,
            },
        }
    }
}

/// То же, но `fut` не бросается: на прерывании токен отменяется, а работа
/// дожидается.
///
/// Так исполняются тулы: `bash` по отмене успевает убить процесс-группу и
/// вернуть внятный результат, а брошенная посреди работы задача оставила бы
/// сиротой всё дерево процессов. Возвращается ещё и флаг «ход прерван».
pub(super) async fn race_ops_awaiting<F: Future>(
    fut: F,
    ops: &mut OpChannel,
    turn_cancel: &CancellationToken,
) -> (F::Output, bool) {
    tokio::pin!(fut);
    let mut interrupted = turn_cancel.is_cancelled();
    loop {
        if interrupted {
            return ((&mut fut).await, true);
        }
        if ops.closed {
            tokio::select! {
                output = &mut fut => return (output, false),
                () = turn_cancel.cancelled() => interrupted = true,
            }
            continue;
        }
        tokio::select! {
            output = &mut fut => return (output, false),
            () = turn_cancel.cancelled() => interrupted = true,
            op = ops.rx.recv() => match op {
                Some(Op::Interrupt) => {
                    turn_cancel.cancel();
                    interrupted = true;
                }
                Some(other) => ops.pending.push_back(other),
                None => ops.closed = true,
            },
        }
    }
}

/// Решение по запросу доступа.
pub(super) enum Approval {
    Allow,
    Deny,
    Interrupted,
}

/// Дождаться [`Op::Approve`] с нужным `id`.
///
/// Аппрувы для других тул-коллов и прочие команды откладываются; закрытие
/// канала означает, что отвечать некому — ход прерывается.
pub(super) async fn wait_for_approval(
    id: &str,
    ops: &mut OpChannel,
    turn_cancel: &CancellationToken,
) -> Approval {
    if let Some(decision) = ops.take_pending_approval(id) {
        return decision.into();
    }
    loop {
        if turn_cancel.is_cancelled() {
            return Approval::Interrupted;
        }
        if ops.closed {
            tracing::warn!(%id, "канал команд закрыт, аппрув не придёт");
            return Approval::Interrupted;
        }
        tokio::select! {
            () = turn_cancel.cancelled() => return Approval::Interrupted,
            op = ops.rx.recv() => match op {
                Some(Op::Interrupt) => {
                    turn_cancel.cancel();
                    return Approval::Interrupted;
                }
                Some(Op::Approve { id: candidate, decision }) if candidate == id => {
                    return decision.into();
                }
                Some(other) => {
                    tracing::debug!(?other, %id, "команда отложена: ждём аппрув");
                    ops.pending.push_back(other);
                }
                None => ops.closed = true,
            },
        }
    }
}

impl From<ApprovalDecision> for Approval {
    fn from(decision: ApprovalDecision) -> Self {
        if decision.is_allowed() {
            Self::Allow
        } else {
            Self::Deny
        }
    }
}
