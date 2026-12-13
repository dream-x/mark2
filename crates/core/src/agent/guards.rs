//! Предохранители хода: детектор зацикливания и сенсор write-churn.

use std::path::{Component, Path, PathBuf};

use serde_json::Value;

/// Что делать с очередным тул-коллом по мнению детектора зацикливания.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LoopVerdict {
    /// Исполнять как обычно.
    Run,
    /// Не исполнять: это `repeats`-й идентичный вызов подряд.
    Block { repeats: usize },
}

/// Детектор подряд идущих идентичных тул-коллов.
///
/// Живёт один ход. Ключ вызова — имя плюс `input`, сериализованный в JSON
/// (порядок ключей сохраняет `preserve_order`). Любой другой вызов между
/// повторами — другой тул или другие аргументы — сбрасывает счётчик.
#[derive(Debug)]
pub(super) struct LoopDetector {
    /// Порог блокировки; `0` — детектор выключен.
    pub(super) threshold: usize,
    pub(super) last: Option<String>,
    pub(super) repeats: usize,
}

impl LoopDetector {
    pub(super) fn new(threshold: usize) -> Self {
        Self {
            // Порог 1 блокировал бы любой первый вызов — минимум два.
            threshold: if threshold == 0 { 0 } else { threshold.max(2) },
            last: None,
            repeats: 0,
        }
    }

    /// Учесть вызов и вынести вердикт.
    pub(super) fn observe(&mut self, name: &str, input: &Value) -> LoopVerdict {
        if self.threshold == 0 {
            return LoopVerdict::Run;
        }
        let key = format!(
            "{name}\u{0}{}",
            serde_json::to_string(input).unwrap_or_default()
        );
        if self.last.as_deref() == Some(key.as_str()) {
            self.repeats += 1;
        } else {
            self.last = Some(key);
            self.repeats = 1;
        }

        let repeats = self.repeats;
        if repeats >= self.threshold {
            LoopVerdict::Block { repeats }
        } else {
            LoopVerdict::Run
        }
    }
}

/// Tool result вместо исполнения зациклившегося вызова. Читает модель —
/// поэтому по-английски и с прямой инструкцией, что делать вместо повтора.
pub(super) fn repeated_call_result(previous: usize) -> String {
    format!(
        "You have already made this exact tool call {previous} times in a row with the same \
         result. Do not repeat it. If you have the answer, reply with plain text instead of \
         calling tools."
    )
}

/// Текст [`Event::Nudge`] детектора зацикливания — для человека.
pub(super) fn loop_nudge_message(name: &str, repeats: usize) -> String {
    format!("{repeats}-й подряд одинаковый вызов `{name}` не исполнен")
}

/// Что приложить к результату исполненного вызова по мнению сенсора
/// write-churn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ChurnVerdict {
    /// Ничего.
    Quiet,
    /// Мягкая подсказка: `writes`-я подряд запись в путь без запуска.
    Soft { writes: usize },
    /// Жёсткая подсказка: записей подряд уже не меньше удвоенного порога.
    Hard { writes: usize },
}

/// Сенсор «переписывает, не запуская»: подряд идущие записи в один и тот же
/// файл без единого `bash` между ними.
///
/// Живёт один ход. В отличие от [`LoopDetector`] ничего не блокирует —
/// переписать файл законно, да и вызовы не идентичны: содержимое каждый раз
/// чуть другое (его сенсор не сравнивает — важен сам факт «пишет, не
/// запуская»). Видит только **исполненные** вызовы, цикл сообщает о них после
/// исполнения:
///
/// * успешный `write`/`edit` — запись: тот же путь — счётчик растёт, другой —
///   отсчёт заново, уже для нового пути;
/// * `bash` — сброс: что бы ни запустили и чем бы оно ни кончилось, модель
///   увидела настоящий вывод;
/// * остальное нейтрально: `read` — не проверка (перечитать свой файл — не
///   то же, что запустить), упавшая запись — не перезапись.
///
/// Вызовы, заблокированные детектором зацикливания или политикой доступа, не
/// исполнялись и до сенсора не доходят. Ключ пути — [`write_target`]: `a.py`,
/// `./a.py` и абсолютный путь к тому же файлу — одна и та же запись.
#[derive(Debug)]
pub(super) struct WriteChurnDetector {
    /// Порог мягкой подсказки; `0` — сенсор выключен.
    pub(super) threshold: usize,
    pub(super) path: Option<PathBuf>,
    pub(super) writes: usize,
}

impl WriteChurnDetector {
    pub(super) fn new(threshold: usize) -> Self {
        Self {
            // Порог 1 подсказывал бы на любой первой записи — минимум два.
            threshold: if threshold == 0 { 0 } else { threshold.max(2) },
            path: None,
            writes: 0,
        }
    }

    /// Учесть исполненный тул-колл и вынести вердикт.
    pub(super) fn observe(
        &mut self,
        name: &str,
        input: &Value,
        is_error: bool,
        cwd: &Path,
    ) -> ChurnVerdict {
        if self.threshold == 0 {
            return ChurnVerdict::Quiet;
        }
        // Имена — из реестра по умолчанию (`tools/`), как и в `permission`.
        match name {
            "bash" => {
                self.observe_run();
                ChurnVerdict::Quiet
            }
            "write" | "edit" if !is_error => {
                let Some(path) = write_target(input, cwd) else {
                    return ChurnVerdict::Quiet;
                };
                if self.path.as_ref() == Some(&path) {
                    self.writes += 1;
                } else {
                    self.path = Some(path);
                    self.writes = 1;
                }

                let writes = self.writes;
                if writes >= 2 * self.threshold {
                    ChurnVerdict::Hard { writes }
                } else if writes >= self.threshold {
                    ChurnVerdict::Soft { writes }
                } else {
                    ChurnVerdict::Quiet
                }
            }
            _ => ChurnVerdict::Quiet,
        }
    }

    /// Модель увидела настоящий вывод запуска — серия записей окончена: так
    /// действует исполненный `bash` и проваленная post-edit проверка, чей
    /// вывод пришит к результату записи.
    pub(super) fn observe_run(&mut self) {
        self.path = None;
        self.writes = 0;
    }
}

/// Файл, в который пишет `write`/`edit`: поле `path`, относительный — от
/// `cwd`, `.` и `..` свёрнуты лексически. Файловую систему сенсор не трогает
/// (симлинки не разворачиваются): CLI и так канонизирует `cwd`.
fn write_target(input: &Value, cwd: &Path) -> Option<PathBuf> {
    let raw = input.get("path")?.as_str()?;
    let mut target = PathBuf::new();
    for component in cwd.join(raw).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                target.pop();
            }
            other => target.push(other),
        }
    }
    Some(target)
}

/// Подсказка сенсора write-churn в двух адресах.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ChurnNudge {
    /// Модели: дописывается к результату записи.
    pub(super) note: String,
    /// Человеку: текст [`Event::Nudge`].
    pub(super) message: String,
}

/// Подсказка по вердикту сенсора; `None` — подсказывать нечего.
///
/// Модель читает текст по-английски и с путём в её же написании; человеку —
/// путь относительно `cwd`, если файл внутри него (в бенче `cwd` — длинный
/// временный путь, который ничего не говорит).
pub(super) fn churn_nudge(verdict: ChurnVerdict, input: &Value, cwd: &Path) -> Option<ChurnNudge> {
    let (writes, hard) = match verdict {
        ChurnVerdict::Quiet => return None,
        ChurnVerdict::Soft { writes } => (writes, false),
        ChurnVerdict::Hard { writes } => (writes, true),
    };
    let path = input
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or("this file");
    let target = write_target(input, cwd).unwrap_or_else(|| PathBuf::from(path));
    let shown = target.strip_prefix(cwd).unwrap_or(&target).display();

    Some(if hard {
        ChurnNudge {
            note: format!(
                "Warning: {writes} writes to {path} in a row without a single run in between. \
                 Rewriting without running is not converging. Change strategy: run it now with \
                 bash and fix only the error it actually reports; make the file smaller and \
                 check fewer things at a time."
            ),
            message: format!(
                "{writes}-я запись подряд в {shown} без запуска между ними — жёсткая подсказка \
                 сменить стратегию"
            ),
        }
    } else {
        ChurnNudge {
            note: format!(
                "Note: this is write #{writes} to {path} in a row, and nothing has been run in \
                 between. Before rewriting it again, run it (or its test) with bash and read the \
                 actual error, or simplify the approach."
            ),
            message: format!(
                "{writes}-я запись подряд в {shown} без запуска между ними — подсказка запустить"
            ),
        }
    })
}
