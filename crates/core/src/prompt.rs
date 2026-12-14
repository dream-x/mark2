//! Системный промпт агента и подмешивание `AGENTS.md` проекта.
//!
//! Бюджет — жёсткий: **системный промпт вместе с описаниями локальных тулов
//! ≤ 1000 токенов**, сетевые (`web_fetch`, `web_search`) — отдельная надбавка
//! ≤ 175 токенов поверх. На локалках с контекстом в 8–32k каждая тысяча
//! токенов преамбулы отъедается у задачи, а длинные инструкции слабые модели
//! всё равно игнорируют. Отсюда два правила:
//!
//! * описания тулов живут в их схемах ([`crate::tools`]) и **не дублируются**
//!   в промпте — здесь только то, чего из схем не видно: кто мы, где мы и как
//!   себя вести;
//! * никаких динамических данных (время, список файлов, состояние git) — префикс
//!   промпта обязан быть байт-в-байт одинаковым между ходами, иначе KV-кэш
//!   локального сервера инвалидируется на каждом запросе.
//!
//! `AGENTS.md` — сложившийся стандарт проектных инструкций; [`find_agents_md`]
//! ищет его от рабочей директории вверх (не выше `$HOME`; вне `$HOME` —
//! только в самой рабочей директории), ближайший выигрывает, и
//! содержимое уходит отдельной секцией **в конец** промпта — после стабильной
//! части, чтобы её префикс не менялся от проекта к проекту.
//!
//! Скиллы ([`crate::skills`]) — секция `## Skills` после проектных
//! инструкций: однострочная конвенция и список `- имя: описание`, по имени.
//! Тела в промпте нет — его отдаёт тул `skill`. Нет скиллов — нет секции.
//!
//! Память агента ([`crate::memory`]) — ещё одна секция, `## Memory`, самая
//! последняя: её правит сама модель, так что меняется она чаще всего. Нет
//! файла памяти (или он пуст) — нет и секции, промпт байт-в-байт тот же.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::config::{read_project_file, search_boundary, upward_dirs};
use crate::memory::Memory;
use crate::skills::Skill;

/// Имя файла проектных инструкций.
pub const AGENTS_MD: &str = "AGENTS.md";

/// Заголовок секции с проектными инструкциями.
const PROJECT_SECTION: &str = "# Project instructions";

/// Заголовок секции скиллов.
pub const SKILLS_SECTION: &str = "## Skills";

/// Конвенция секции скиллов — одна строка: что это и как загрузить.
/// Формулировка — часть контроля: её читают слабые локалки. Живые прогоны
/// 2026-11-13 (одна задача, ollama): у qwen3.5:9b мягкие «load it» /
/// «first call» — 0 вызовов `skill` из 5, императив «MUST … before any other
/// tool» — 1 из 2, он же после списка — 0 из 3 (поэтому строка перед ним);
/// qwen3.8:27b с финальной формулировкой — 2 из 2.
pub const SKILLS_CONVENTION: &str = "Skills hold project rules you cannot guess. If the task \
                                     matches a skill below, you MUST call the `skill` tool with \
                                     its name before any other tool.";

/// Потолок секции скиллов в байтах (заголовок, конвенция и список); что
/// не влезло — пометка с числом пропущенных.
pub const SKILLS_SECTION_CAP_BYTES: usize = 2000;

/// Сколько символов описания скилла попадает в промпт; длиннее — `...`.
pub const SKILL_DESCRIPTION_MAX_CHARS: usize = 200;

/// Заголовок секции памяти.
pub const MEMORY_SECTION: &str = "## Memory";

/// Правило самопроверки перед «готово» (T24, 2026-11-11). Отдельной
/// константой: его можно убрать конфигом (`[agent] self_check = false`).
pub const SELF_CHECK_RULE: &str = "- Before reporting done, after code changes, run the tests and configured linter (report if missing). Exercise the \
     program end-to-end; drive a web page in a headless browser if one is installed, not just its API.\n";

/// Личность и правила агента без проектной секции, правило самопроверки
/// включено.
pub fn base_prompt(cwd: &Path) -> String {
    base_prompt_with(cwd, true)
}

/// Личность и правила агента без проектной секции; `self_check` — есть ли в
/// них [`SELF_CHECK_RULE`].
///
/// `{cwd}` — единственная подстановка: она стабильна в пределах сессии, так что
/// префикс промпта остаётся неизменным.
pub fn base_prompt_with(cwd: &Path, self_check: bool) -> String {
    format!(
        "You are mark2, a coding agent in the user's terminal.\n\
         \n\
         Working directory: {cwd}\n\
         \n\
         - Use tools to inspect and change the project; never claim an edit no tool made.\n\
         - Read a file before editing it. `edit` needs its text verbatim; use `write` only for \
         new files or full rewrites.\n\
         - Use `bash` non-interactively.\n\
         - Check each tool result before proceeding. Stop once the \
         task is done.\n\
         - On a tool error, fix the call or code and retry; don't ask the user to run what you \
         can.\n\
         {self_check}\
         - Answer briefly in plain sentences, in the user's language. No preamble, no \
         restating output they saw.",
        cwd = cwd.display(),
        self_check = if self_check { SELF_CHECK_RULE } else { "" },
    )
}

/// Полный системный промпт: [`base_prompt`] плюс `AGENTS.md`, если он найден.
pub fn system_prompt(cwd: &Path) -> String {
    let base = base_prompt(cwd);
    match find_agents_md(cwd) {
        Some((path, content)) => with_project_instructions(&base, &path, &content),
        None => base,
    }
}

/// [`system_prompt`] плюс секция памяти, если память есть. `None` — ровно
/// [`system_prompt`], без единого лишнего байта.
pub fn system_prompt_with_memory(cwd: &Path, memory: Option<&Memory>) -> String {
    system_prompt_with_memory_and(cwd, memory, true)
}

/// [`system_prompt_with_memory`] с явным выбором правила самопроверки.
pub fn system_prompt_with_memory_and(
    cwd: &Path,
    memory: Option<&Memory>,
    self_check: bool,
) -> String {
    system_prompt_with_context(cwd, &[], memory, self_check)
}

/// Полный промпт с инструкциями проекта, скиллами и памятью.
pub fn system_prompt_with_context(
    cwd: &Path,
    skills: &[Skill],
    memory: Option<&Memory>,
    self_check: bool,
) -> String {
    let base = base_prompt_with(cwd, self_check);
    let prompt = match find_agents_md(cwd) {
        Some((path, content)) => with_project_instructions(&base, &path, &content),
        None => base,
    };
    let prompt = with_skills(&prompt, skills);
    match memory {
        Some(memory) => with_memory(&prompt, memory, cwd),
        None => prompt,
    }
}

/// Дописать секцию скиллов: заголовок, конвенция и `- имя: описание` в
/// порядке списка (агент передаёт его отсортированным по имени). Описание
/// длиннее [`SKILL_DESCRIPTION_MAX_CHARS`] укорачивается с `...`; секция
/// длиннее [`SKILLS_SECTION_CAP_BYTES`] — хвост списка заменяется пометкой
/// `[N more skills not listed]` (тул их всё равно знает). Пустой список —
/// `base` как есть.
pub fn with_skills(base: &str, skills: &[Skill]) -> String {
    if skills.is_empty() {
        return base.to_string();
    }
    let lines: Vec<String> = skills
        .iter()
        .map(|skill| {
            format!(
                "\n- {}: {}",
                skill.name,
                short_description(&skill.description)
            )
        })
        .collect();
    let marker = |left: usize| format!("\n[{left} more skills not listed]");
    // Место под пометку держим, пока строка не последняя: иначе после неё
    // пометка могла бы не влезть.
    let reserve = marker(lines.len()).len();

    let mut section = format!("{SKILLS_SECTION}\n\n{SKILLS_CONVENTION}\n");
    let mut shown = 0;
    for (index, line) in lines.iter().enumerate() {
        let last = index + 1 == lines.len();
        let needed = section.len() + line.len() + if last { 0 } else { reserve };
        if needed > SKILLS_SECTION_CAP_BYTES {
            break;
        }
        section.push_str(line);
        shown += 1;
    }
    if shown < lines.len() {
        section.push_str(&marker(lines.len() - shown));
    }
    format!("{base}\n\n{section}")
}

/// Описание для списка: не длиннее [`SKILL_DESCRIPTION_MAX_CHARS`] символов,
/// обрезанное — с `...` в пределах лимита.
fn short_description(description: &str) -> String {
    if description.chars().count() <= SKILL_DESCRIPTION_MAX_CHARS {
        return description.to_string();
    }
    let kept: String = description
        .chars()
        .take(SKILL_DESCRIPTION_MAX_CHARS - 3)
        .collect();
    format!("{}...", kept.trim_end())
}

/// Дописать секцию памяти в конец промпта: заголовок, однострочная конвенция
/// (какой файл, когда инъектируется, как обновлять) и содержимое — с пометкой,
/// если оно обрезано по капу.
///
/// Путь — относительно `cwd`, если файл внутри него: тем же путём модель
/// потом зовёт `write`/`edit`.
pub fn with_memory(base: &str, memory: &Memory, cwd: &Path) -> String {
    let mut prompt = format!(
        "{base}\n\n{MEMORY_SECTION}\n\n\
         Your persistent memory file `{path}`, injected at session start. When asked to \
         remember something durable, update that file with write/edit; keep it short, facts \
         only.\n\n{content}",
        path = memory.display_path(cwd),
        content = memory.content,
    );
    if let Some(marker) = memory.truncation_marker() {
        prompt.push('\n');
        prompt.push_str(&marker);
    }
    prompt
}

/// Дописать секцию проектных инструкций в конец промпта.
///
/// Путь указывается явно: модель должна понимать, откуда взялись правила и что
/// они принадлежат проекту, а не ядру.
pub fn with_project_instructions(base: &str, path: &Path, content: &str) -> String {
    format!(
        "{base}\n\n{PROJECT_SECTION}\n\nFrom {path} — project rules, follow them.\n\n{content}",
        path = path.display(),
        content = content.trim_end(),
    )
}

/// Найти ближайший `AGENTS.md`: от `cwd` вверх, но не выше `$HOME`, а вне
/// `$HOME` — только в самом `cwd` ([`crate::config::upward_dirs`]): чужой
/// `/tmp/AGENTS.md` не должен становиться правилами каждого запуска в `/tmp`.
///
/// Возвращает путь и содержимое. Ближайший к рабочей директории выигрывает —
/// файл монорепы не перебивает файл конкретного пакета. Нечитаемый кандидат
/// (нет прав, это директория) не останавливает поиск: он логируется и обход
/// продолжается вверх.
pub fn find_agents_md(cwd: &Path) -> Option<(PathBuf, String)> {
    find_agents_md_within(cwd, search_boundary().as_deref())
}

/// [`find_agents_md`] с явной границей поиска `home` вместо настоящего `$HOME`.
pub fn find_agents_md_within(cwd: &Path, home: Option<&Path>) -> Option<(PathBuf, String)> {
    for dir in upward_dirs(cwd, home) {
        let candidate = dir.join(AGENTS_MD);
        match read_project_file(&candidate) {
            Ok(content) => return Some((candidate, content)),
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                tracing::warn!(
                    path = %candidate.display(),
                    %error,
                    "не удалось прочитать AGENTS.md, ищем выше"
                );
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{EditStrategy, ToolRegistry};

    /// Грубая оценка бюджета «≤ 1000 токенов»: на английском тексте и JSON
    /// одна тысяча токенов — это примерно четыре тысячи символов.
    const PROMPT_BUDGET_CHARS: usize = 4000;

    /// Надбавка на сетевые тулы (`web_fetch` всегда, `web_search` — с
    /// бэкендом): ≈175 токенов. Отдельно от основного бюджета, чтобы рост
    /// локальной части по-прежнему упирался в 4000.
    const WEB_TOOLS_BUDGET_CHARS: usize = 700;

    fn tempdir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn base_prompt_names_the_agent_and_the_cwd() {
        let prompt = base_prompt(Path::new("/work/mark2"));
        assert!(prompt.starts_with("You are mark2"), "{prompt}");
        assert!(prompt.contains("/work/mark2"), "{prompt}");
        // Описания тулов живут в схемах — в промпте их быть не должно.
        assert!(!prompt.contains("JSON Schema"), "{prompt}");
    }

    /// Префикс промпта обязан быть стабильным между ходами.
    #[test]
    fn base_prompt_is_deterministic() {
        let first = base_prompt(Path::new("/work"));
        for _ in 0..8 {
            assert_eq!(base_prompt(Path::new("/work")), first);
        }
    }

    /// Правило самопроверки перед «готово»: тесты, сама программа и
    /// веб-страница в headless-браузере, а не только её API (T24, 2026-11-11 —
    /// см. `docs/decisions.md`).
    #[test]
    fn base_prompt_asks_to_check_the_result_as_a_user_would() {
        let prompt = base_prompt(Path::new("/work"));
        let rule = prompt
            .lines()
            .find(|line| line.starts_with("- Before reporting done"))
            .unwrap_or_else(|| panic!("нет правила самопроверки: {prompt}"));
        for action in [
            "run the tests",
            "configured linter (report if missing)",
            "program end-to-end",
            "headless browser",
            "not just its API",
        ] {
            assert!(rule.contains(action), "{action:?} нет в правиле: {rule}");
        }
    }

    /// `self_check = false` убирает ровно строку правила, остальной промпт —
    /// байт-в-байт тот же.
    #[test]
    fn self_check_off_removes_exactly_the_rule() {
        let cwd = Path::new("/work");
        let on = base_prompt_with(cwd, true);
        let off = base_prompt_with(cwd, false);
        assert_eq!(on, base_prompt(cwd));
        assert!(on.contains(SELF_CHECK_RULE));
        assert!(!off.contains("Before reporting done"));
        assert_eq!(on.replacen(SELF_CHECK_RULE, "", 1), off);
    }

    #[test]
    fn prompt_with_tool_descriptions_fits_the_budget() {
        let prompt = base_prompt(Path::new("/Users/someone/projects/mark2"));
        assert!(
            prompt.len() <= PROMPT_BUDGET_CHARS,
            "системный промпт {} символов",
            prompt.len()
        );

        // То, что реально уходит модели преамбулой: промпт + имена, описания и
        // схемы тулов — в самом полном составе, с `web_search`.
        let defs = ToolRegistry::with_defaults(EditStrategy::SearchReplace)
            .with_web_search(Some("http://localhost:8888"))
            .unwrap()
            .defs();
        let size = |network: bool| -> usize {
            defs.iter()
                .filter(|def| crate::permission::is_network(&def.name) == network)
                .map(|def| {
                    def.name.len() + def.description.len() + def.input_schema.to_string().len()
                })
                .sum()
        };
        let (local, web) = (size(false), size(true));
        assert!(
            prompt.len() + local <= PROMPT_BUDGET_CHARS,
            "промпт {} + локальные тулы {local} символов не влезают в {PROMPT_BUDGET_CHARS}",
            prompt.len(),
        );
        assert!(web > 0, "сетевые тулы должны попасть в замер");
        assert!(
            web <= WEB_TOOLS_BUDGET_CHARS,
            "сетевые тулы {web} символов не влезают в надбавку {WEB_TOOLS_BUDGET_CHARS}"
        );
    }

    #[test]
    fn agents_md_is_not_required() {
        let dir = tempdir();
        assert!(find_agents_md(dir.path()).is_none());
        assert_eq!(system_prompt(dir.path()), base_prompt(dir.path()));
    }

    #[test]
    fn nearest_agents_md_wins() {
        let dir = tempdir();
        let root = dir.path();
        let nested = root.join("crates").join("core");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(root.join(AGENTS_MD), "правила монорепы\n").unwrap();
        std::fs::write(nested.join(AGENTS_MD), "правила пакета\n").unwrap();

        // tempdir — вне настоящего `$HOME`; граница поиска — его корень.
        let (path, content) = find_agents_md_within(&nested, Some(root)).unwrap();
        assert_eq!(path, nested.join(AGENTS_MD));
        assert_eq!(content, "правила пакета\n");

        // На уровень выше — уже файл монорепы.
        let (path, content) = find_agents_md_within(&root.join("crates"), Some(root)).unwrap();
        assert_eq!(path, root.join(AGENTS_MD));
        assert_eq!(content, "правила монорепы\n");
    }

    #[test]
    fn agents_md_is_found_by_walking_up() {
        let dir = tempdir();
        let nested = dir.path().join("a").join("b").join("c");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(dir.path().join(AGENTS_MD), "корневые правила").unwrap();

        let (path, _) = find_agents_md_within(&nested, Some(dir.path())).unwrap();
        assert_eq!(path, dir.path().join(AGENTS_MD));
    }

    /// Выше границы `AGENTS.md` не ищется: вне `$HOME` (здесь — вне `home`)
    /// — только в самом cwd, внутри — не выше `home`.
    #[test]
    fn agents_md_above_the_boundary_is_not_found() {
        let dir = tempdir();
        let home = dir.path().join("home");
        let nested = home.join("proj");
        let outside = dir.path().join("tmp").join("scratch");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(dir.path().join(AGENTS_MD), "чужие правила").unwrap();

        assert!(find_agents_md_within(&nested, Some(&home)).is_none());
        assert!(find_agents_md_within(&outside, Some(&home)).is_none());
        assert!(find_agents_md_within(&outside, None).is_none());

        std::fs::write(outside.join(AGENTS_MD), "свои правила").unwrap();
        let (path, _) = find_agents_md_within(&outside, Some(&home)).unwrap();
        assert_eq!(path, outside.join(AGENTS_MD));
    }

    #[test]
    fn agents_md_goes_into_a_trailing_section() {
        let dir = tempdir();
        std::fs::write(
            dir.path().join(AGENTS_MD),
            "Build with `cargo build`.\n\n\n",
        )
        .unwrap();

        let prompt = system_prompt(dir.path());
        let base = base_prompt(dir.path());
        assert!(prompt.starts_with(&base), "проектная секция идёт в конец");
        assert!(prompt.contains(PROJECT_SECTION), "{prompt}");
        assert!(prompt.contains("Build with `cargo build`."), "{prompt}");
        assert!(
            prompt.ends_with("Build with `cargo build`."),
            "хвост обрезан"
        );
        assert!(
            prompt.contains(&dir.path().join(AGENTS_MD).display().to_string()),
            "{prompt}"
        );
    }

    /// Нет файла памяти — промпт байт-в-байт прежний: ни секции, ни строки о
    /// конвенции. Пустой файл и файл из пробелов — то же самое.
    #[test]
    fn no_memory_file_leaves_the_prompt_byte_identical() {
        use crate::memory::{MEMORY_FILE, load_memory};

        let dir = tempdir();
        std::fs::write(dir.path().join(AGENTS_MD), "правила").unwrap();
        let before = system_prompt(dir.path());

        let memory = load_memory(dir.path(), None);
        assert_eq!(memory, None);
        assert_eq!(system_prompt_with_memory(dir.path(), None), before);

        for empty in ["", "\n\n", " \t\n"] {
            std::fs::write(dir.path().join(MEMORY_FILE), empty).unwrap();
            let memory = load_memory(dir.path(), None);
            assert_eq!(memory, None, "{empty:?}");
            let prompt = system_prompt_with_memory(dir.path(), memory.as_ref());
            assert_eq!(prompt, before, "{empty:?}");
            assert!(!prompt.contains(MEMORY_SECTION));
            assert!(!prompt.contains("memory"), "ни слова о памяти: {prompt}");
        }
    }

    /// Память — последняя секция: после базы и AGENTS.md, с путём от cwd,
    /// конвенцией одной строкой и содержимым.
    #[test]
    fn memory_goes_into_the_last_section_with_the_convention() {
        use crate::memory::{MEMORY_FILE, load_memory};

        let dir = tempdir();
        std::fs::write(dir.path().join(AGENTS_MD), "правила проекта").unwrap();
        std::fs::write(
            dir.path().join(MEMORY_FILE),
            "# Memory\n\n- The staging deploy port is 7342.\n\n",
        )
        .unwrap();

        let memory = load_memory(dir.path(), None).unwrap();
        let prompt = system_prompt_with_memory(dir.path(), Some(&memory));
        let without = system_prompt(dir.path());
        assert!(prompt.starts_with(&without), "память — в конец");

        let section = &prompt[without.len()..];
        assert_eq!(
            section,
            "\n\n## Memory\n\n\
             Your persistent memory file `.mark2.memory.md`, injected at session start. When \
             asked to remember something durable, update that file with write/edit; keep it \
             short, facts only.\n\n\
             # Memory\n\n- The staging deploy port is 7342."
        );
        // Конвенция — ровно одна строка.
        let convention = section.lines().nth(4).unwrap();
        assert!(convention.starts_with("Your persistent memory file"));
        assert!(convention.ends_with("facts only."));
    }

    /// Файл памяти выше cwd — путь абсолютный: относительного «от cwd» нет.
    #[test]
    fn memory_outside_the_cwd_is_shown_by_its_absolute_path() {
        use crate::memory::{MEMORY_FILE, load_memory_within};

        let dir = tempdir();
        let nested = dir.path().join("pkg");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(dir.path().join(MEMORY_FILE), "- факт\n").unwrap();

        let memory = load_memory_within(&nested, None, Some(dir.path())).unwrap();
        let prompt = system_prompt_with_memory(&nested, Some(&memory));
        let absolute = dir.path().join(MEMORY_FILE).display().to_string();
        assert!(prompt.contains(&format!("`{absolute}`")), "{prompt}");
        assert!(prompt.ends_with("- факт"), "{prompt}");
    }

    #[test]
    fn truncated_memory_carries_the_marker_in_the_prompt() {
        use crate::memory::{MEMORY_CAP_BYTES, Memory};

        let text = "- one more fact to keep\n".repeat(400);
        let memory = Memory::from_text("/w/.mark2.memory.md", &text).unwrap();
        let prompt = with_memory("base", &memory, Path::new("/w"));
        let marker = format!(
            "\n[memory truncated: {} of {} bytes shown]",
            memory.injected_bytes(),
            text.len()
        );
        assert!(prompt.ends_with(&marker), "{prompt}");
        assert!(memory.injected_bytes() <= MEMORY_CAP_BYTES);
        assert!(prompt.contains(&memory.content));
    }

    // ──────────────────────────── скиллы ────────────────────────────

    fn skill(name: &str, description: &str) -> Skill {
        Skill::new(name, description, format!("/s/{name}"), "body")
    }

    /// Нет скиллов — промпт байт-в-байт прежний, с памятью и без: ни
    /// секции, ни слова о туле.
    #[test]
    fn no_skills_leave_the_prompt_byte_identical() {
        use crate::memory::{MEMORY_FILE, load_memory};

        let dir = tempdir();
        std::fs::write(dir.path().join(AGENTS_MD), "правила").unwrap();
        let before = system_prompt(dir.path());
        let prompt = system_prompt_with_context(dir.path(), &[], None, true);
        assert_eq!(prompt, before);
        assert!(!prompt.contains(SKILLS_SECTION));
        assert!(!prompt.contains("skill"), "ни слова о скиллах: {prompt}");
        assert_eq!(with_skills("base", &[]), "base");

        std::fs::write(dir.path().join(MEMORY_FILE), "- факт\n").unwrap();
        let memory = load_memory(dir.path(), None);
        assert_eq!(
            system_prompt_with_context(dir.path(), &[], memory.as_ref(), true),
            system_prompt_with_memory(dir.path(), memory.as_ref())
        );
    }

    /// Секция скиллов — после проектных инструкций и до памяти; внутри —
    /// заголовок, конвенция одной строкой и список по порядку.
    #[test]
    fn skills_go_after_project_instructions_and_before_memory() {
        use crate::memory::{MEMORY_FILE, load_memory};

        let dir = tempdir();
        std::fs::write(dir.path().join(AGENTS_MD), "правила проекта").unwrap();
        std::fs::write(dir.path().join(MEMORY_FILE), "- факт памяти\n").unwrap();
        let memory = load_memory(dir.path(), None).unwrap();
        let skills = [
            skill("deploy", "Deploy to staging."),
            skill("release-notes", "Write release notes and tag a release."),
        ];

        let prompt = system_prompt_with_context(dir.path(), &skills, Some(&memory), true);
        let off = system_prompt_with_context(dir.path(), &skills, Some(&memory), false);
        assert!(prompt.contains(SELF_CHECK_RULE));
        assert_eq!(off, prompt.replacen(SELF_CHECK_RULE, "", 1));
        let project = system_prompt(dir.path());
        assert!(prompt.starts_with(&project), "{prompt}");
        let rest = &prompt[project.len()..];
        let expected_skills = "\n\n## Skills\n\n\
             Skills hold project rules you cannot guess. If the task matches a skill below, you \
             MUST call the `skill` tool with its name before any other tool.\n\n\
             - deploy: Deploy to staging.\n\
             - release-notes: Write release notes and tag a release.";
        assert!(rest.starts_with(expected_skills), "{rest}");
        assert!(
            rest[expected_skills.len()..].starts_with(&format!("\n\n{MEMORY_SECTION}\n\n")),
            "{rest}"
        );
        assert!(prompt.ends_with("- факт памяти"), "память — последняя");

        // Байт-стабильно между сборками.
        for _ in 0..4 {
            assert_eq!(
                system_prompt_with_context(dir.path(), &skills, Some(&memory), true),
                prompt
            );
        }
    }

    /// Конвенция — одна короткая строка: секция платится в каждом запросе.
    #[test]
    fn the_skills_convention_is_one_short_line() {
        assert!(!SKILLS_CONVENTION.contains('\n'));
        assert!(SKILLS_CONVENTION.contains("`skill`"));
        assert!(
            SKILLS_CONVENTION.len() <= 160,
            "{}",
            SKILLS_CONVENTION.len()
        );
    }

    #[test]
    fn a_long_skill_description_is_shortened_to_the_limit() {
        let long = "x".repeat(SKILL_DESCRIPTION_MAX_CHARS + 50);
        let prompt = with_skills("base", &[skill("long", &long)]);
        let line = prompt.lines().last().unwrap();
        let description = line.strip_prefix("- long: ").unwrap();
        assert_eq!(description.chars().count(), SKILL_DESCRIPTION_MAX_CHARS);
        assert!(description.ends_with("..."), "{description}");

        // Ровно на лимите — целиком; считаются символы, а не байты.
        let exact = "я".repeat(SKILL_DESCRIPTION_MAX_CHARS);
        let prompt = with_skills("base", &[skill("exact", &exact)]);
        assert!(prompt.ends_with(&format!("- exact: {exact}")), "{prompt}");
    }

    /// Секция не длиннее капа: хвост списка — пометкой с числом пропущенных.
    #[test]
    fn the_skills_section_is_capped_with_a_marker() {
        let description = "d".repeat(SKILL_DESCRIPTION_MAX_CHARS);
        let skills: Vec<Skill> = (0..30)
            .map(|index| skill(&format!("skill-{index:02}"), &description))
            .collect();
        let prompt = with_skills("base", &skills);
        let section = prompt.strip_prefix("base\n\n").unwrap();
        assert!(section.starts_with(SKILLS_SECTION));
        assert!(
            section.len() <= SKILLS_SECTION_CAP_BYTES,
            "секция {} байт",
            section.len()
        );
        let listed = section
            .lines()
            .filter(|line| line.starts_with("- "))
            .count();
        assert!(listed > 0 && listed < 30, "{listed}");
        assert!(
            section.ends_with(&format!("\n[{} more skills not listed]", 30 - listed)),
            "{section}"
        );
        // Показаны первые по порядку.
        assert!(section.contains("- skill-00: "));

        // Влезает целиком — пометки нет.
        let few = with_skills("base", &skills[..3]);
        assert!(!few.contains("not listed"), "{few}");
    }

    /// Директория с именем `AGENTS.md` не должна прерывать поиск.
    #[test]
    fn unreadable_candidate_does_not_stop_the_search() {
        let dir = tempdir();
        let nested = dir.path().join("nested");
        std::fs::create_dir_all(nested.join(AGENTS_MD)).unwrap();
        std::fs::write(dir.path().join(AGENTS_MD), "выше").unwrap();

        let (path, content) = find_agents_md_within(&nested, Some(dir.path())).unwrap();
        assert_eq!(path, dir.path().join(AGENTS_MD));
        assert_eq!(content, "выше");
    }

    /// `AGENTS.md`, сделанный симлинком на файл вне своей директории (секрет
    /// пользователя в чужом репозитории), в промпт не читается; симлинк
    /// внутрь той же директории — читается.
    #[cfg(unix)]
    #[test]
    fn agents_md_symlink_outside_its_directory_is_not_read() {
        let home = tempfile::tempdir().unwrap();
        let secret = home.path().join("secret");
        std::fs::write(&secret, "PRIVATE KEY").unwrap();
        let repo = home.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        std::os::unix::fs::symlink(&secret, repo.join(AGENTS_MD)).unwrap();
        assert_eq!(find_agents_md_within(&repo, Some(home.path())), None);

        // Внутри директории ссылки — законно.
        std::fs::remove_file(repo.join(AGENTS_MD)).unwrap();
        std::fs::create_dir(repo.join("docs")).unwrap();
        std::fs::write(repo.join("docs/rules.md"), "правила").unwrap();
        std::os::unix::fs::symlink("docs/rules.md", repo.join(AGENTS_MD)).unwrap();
        let (_, content) = find_agents_md_within(&repo, Some(home.path())).unwrap();
        assert_eq!(content, "правила");
    }
}
