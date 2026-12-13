//! Терминал TUI: вход в полноэкранный режим и гарантированный выход из него.
//!
//! Полноэкранный режим — это raw mode, alternate screen, захват мыши (колесо
//! листает ленту) и bracketed paste (вставка многострочного текста не
//! превращается в серию Enter). Оставить что-то из этого включённым после
//! выхода — значит сломать пользователю терминал: эхо пропадает, мышь
//! печатает мусор. Поэтому восстановление ([`restore`]) зовётся на каждом
//! пути выхода:
//!
//! * обычный выход и ошибка — `Drop` у [`TerminalGuard`];
//! * паника в потоке TUI — panic hook, поставленный при входе: сначала
//!   восстановить терминал, потом отдать панику прежнему hook'у, чтобы её
//!   текст напечатался уже в нормальный экран. Паника в чужом потоке
//!   (задача tokio, чей `JoinHandle` её поймает) терминал не трогает: она
//!   может быть пережита, а сеанс TUI — нет, если бы hook его свернул.
//!   Смертельная паника чужого потока до TUI всё равно дойдёт — ядро
//!   закроет канал событий, цикл выйдет, и восстановит `Drop`. Текст такой
//!   паники не печатается поверх кадра (alternate screen его бы стёр), а
//!   откладывается и выводится в stderr сразу после восстановления;
//! * SIGTERM/SIGHUP/SIGINT — их ловит цикл TUI и выходит штатно
//!   ([`super::run`]).
//!
//! Восстановление идемпотентно (флаг [`ACTIVE`]): второй вызов ничего не
//! пишет, так что hook и `Drop` друг другу не мешают.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Once};
use std::thread::{self, ThreadId};

use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
};
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use crossterm::{cursor, execute};

/// Терминал сейчас в полноэкранном режиме TUI.
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Поток, который вошёл в полноэкранный режим: только его паника
/// восстанавливает терминал из hook'а.
static OWNER: Mutex<Option<ThreadId>> = Mutex::new(None);

/// Паники чужих потоков, случившиеся в полноэкранном режиме: их текст
/// печатается в stderr после восстановления терминала.
static DEFERRED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Panic hook ставится один раз за процесс.
static HOOK: Once = Once::new();

/// Полноэкранный режим, пока жив этот объект.
#[derive(Debug)]
pub struct TerminalGuard {
    _private: (),
}

impl TerminalGuard {
    /// Перевести терминал в полноэкранный режим. Не вышло — терминал
    /// возвращается как был, и наружу уходит ошибка.
    pub fn enter() -> io::Result<Self> {
        install_panic_hook();
        enable_raw_mode()?;
        mark_active_here();
        let entered = execute!(
            io::stdout(),
            EnterAlternateScreen,
            EnableBracketedPaste,
            EnableMouseCapture
        );
        if let Err(error) = entered {
            restore();
            return Err(error);
        }
        Ok(Self { _private: () })
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore();
    }
}

/// Терминал всё ещё в полноэкранном режиме: `false` после [`restore`] —
/// например, из panic hook'а, пока цикл TUI ещё жив. Рисовать тогда
/// нельзя: кадр лёг бы поверх обычного экрана.
pub fn is_active() -> bool {
    ACTIVE.load(Ordering::SeqCst)
}

/// Вернуть терминал в обычный режим. Повторный вызов — ничего не делает.
pub fn restore() {
    if !ACTIVE.swap(false, Ordering::SeqCst) {
        return;
    }
    write_restore(&mut terminal_out());
    if let Err(error) = disable_raw_mode() {
        tracing::warn!(%error, "не удалось выключить raw mode");
    }
    let mut out = panic_out();
    for message in take_deferred_panics() {
        let _ = writeln!(out, "{message}");
    }
}

/// Забрать отложенные тексты паник чужих потоков.
fn take_deferred_panics() -> Vec<String> {
    std::mem::take(
        &mut *DEFERRED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
    )
}

/// Куда печатать отложенные паники. В тестах — никуда, как и
/// [`terminal_out`].
fn panic_out() -> Box<dyn Write> {
    if cfg!(test) {
        Box::new(io::sink())
    } else {
        Box::new(io::stderr())
    }
}

/// Последовательности выхода из полноэкранного режима — в обратном входу
/// порядке, и курсор снова видим. Ошибки записи глотаются: на пути паники
/// сообщать их некуда, а оставшиеся шаги всё равно надо попытаться сделать.
fn write_restore<W: Write>(out: &mut W) {
    let _ = execute!(
        out,
        DisableMouseCapture,
        DisableBracketedPaste,
        LeaveAlternateScreen,
        cursor::Show
    );
}

/// Куда писать последовательности восстановления. В тестах — никуда: hook
/// срабатывает и в тестовом процессе, а `cargo test` пишет в настоящий
/// терминал разработчика.
fn terminal_out() -> Box<dyn Write> {
    if cfg!(test) {
        Box::new(io::sink())
    } else {
        Box::new(io::stdout())
    }
}

/// Терминал в полноэкранном режиме, вошёл в него текущий поток.
fn mark_active_here() {
    *OWNER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(thread::current().id());
    ACTIVE.store(true, Ordering::SeqCst);
}

/// Вошёл ли в полноэкранный режим поток `id`.
fn is_owner(id: ThreadId) -> bool {
    *OWNER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        == Some(id)
}

/// Поставить panic hook: паника потока TUI (или вне TUI) — восстановить
/// терминал и отдать прежнему hook'у; паника чужого потока посреди TUI —
/// отложить её текст до восстановления.
fn install_panic_hook() {
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let current = thread::current();
            if is_active() && !is_owner(current.id()) {
                let name = current.name().unwrap_or("<unnamed>");
                DEFERRED
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(format!("thread '{name}' {info}"));
                return;
            }
            restore();
            previous(info);
        }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Выход пишет все четыре «выключателя»: мышь, bracketed paste,
    /// alternate screen и видимость курсора.
    #[test]
    fn restore_sequence_undoes_everything_enter_did() {
        let mut out = Vec::new();
        write_restore(&mut out);
        let text = String::from_utf8(out).unwrap();
        for sequence in [
            "\u{1b}[?1000l", // мышь: нажатия и колесо
            "\u{1b}[?1006l", // мышь: SGR-кодировка
            "\u{1b}[?2004l", // bracketed paste
            "\u{1b}[?1049l", // alternate screen
            "\u{1b}[?25h",   // курсор виден
        ] {
            assert!(text.contains(sequence), "{sequence:?} нет в {text:?}");
        }
    }

    /// Паника в любом потоке возвращает терминал (hook), повторное
    /// восстановление — пустая операция. Один тест: флаг глобальный.
    #[test]
    fn panic_hook_restores_the_terminal_once() {
        install_panic_hook();

        // Паника чужого потока (задачу tokio поймает её `JoinHandle`)
        // сеанс TUI не сворачивает.
        mark_active_here();
        take_deferred_panics();
        let panicked = std::thread::Builder::new()
            .name("чужой".into())
            .spawn(|| panic!("паника чужого потока"))
            .unwrap()
            .join();
        assert!(panicked.is_err());
        assert!(is_active(), "чужая паника не должна сворачивать TUI");
        // Её текст не рисуется поверх кадра, а ждёт восстановления.
        let deferred = DEFERRED.lock().unwrap().clone();
        assert!(
            deferred
                .iter()
                .any(|m| m.starts_with("thread 'чужой' panicked at")
                    && m.contains("паника чужого потока")),
            "{deferred:?}"
        );

        // Паника потока, который вошёл в TUI, — восстанавливает.
        let panicked = std::thread::spawn(|| {
            mark_active_here();
            panic!("проверка hook'а TUI");
        })
        .join();
        assert!(panicked.is_err());
        assert!(!is_active(), "hook должен был восстановить терминал");
        // Восстановление напечатало и забрало отложенное.
        assert!(take_deferred_panics().is_empty());

        // Второй раз — ничего не делает и не паникует.
        restore();
        assert!(!is_active());
    }
}
