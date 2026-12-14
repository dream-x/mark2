//! Скиллы — инструкции под конкретные задачи, которые модель подгружает по
//! требованию. В системном промпте — только имя и однострочное описание
//! каждого (секция `## Skills`, [`crate::prompt::with_skills`]); тело модель
//! получает тулом `skill` ([`crate::tools::SkillTool`]), когда задача
//! подходит под описание.
//!
//! Зачем: преамбула (промпт + локальные тулы) упёрлась в бюджет 4000
//! символов, а всегда-включённое правило платится временем на каждой задаче
//! (правило «проверь как пользователь» — ×1.29 на мелких задачах бенча).
//! Скилл стоит строку в промпте, а телом — только там, где он нужен.
//!
//! # Формат
//!
//! Стандарт Agent Skills: директория `<корень>/<имя>/SKILL.md`, в начале
//! файла — фронтматтер между строками `---` с `name:` и `description:`
//! (однострочные значения, кавычки необязательны), дальше markdown-тело.
//! Фронтматтер разбирается вручную ([`parse_skill_md`]) — YAML-зависимости
//! нет; прочие ключи игнорируются, отступленные строки-продолжения (и
//! блочные `>`/`|`) склеиваются в одну строку. Нет `name` — берётся имя
//! директории. Без непустого `description` скилл пропускается
//! (`tracing::warn!`): модели нечем решать, когда его звать. Имя — только
//! `a-z`, `0-9` и `-`, не длиннее [`MAX_NAME_LEN`]; иначе — пропуск с
//! предупреждением.
//!
//! # Где ищутся
//!
//! Два корня, по старшинству (совпало имя — выигрывает первый, дубль
//! пропускается с предупреждением):
//!
//! 1. проектный [`PROJECT_SKILLS_DIR`] — ближайший от cwd вверх тем же
//!    обходом, что `AGENTS.md` ([`crate::config::upward_dirs`]: не выше
//!    `$HOME`, вне `$HOME` — только сам cwd). Уровни не сливаются:
//!    ближайшая директория, где он есть, — единственная;
//! 2. пользовательский `skills/` рядом с `config.toml` —
//!    `~/.config/mark2/skills/` ([`user_skills_dir`]). Бенч и тесты CLI
//!    изолируют его тем же способом, что и конфиг, — своим `$HOME`.
//!
//! В корне смотрятся только непосредственные поддиректории (без рекурсии),
//! скрытые (`.`) пропускаются, порядок обхода — по имени; итоговый список
//! отсортирован по имени скилла — секция промпта детерминирована.
//!
//! # Безопасность
//!
//! Каждый `SKILL.md` канонизируется и обязан быть обычным файлом внутри
//! канонизированного корня: симлинк наружу — пропуск с предупреждением
//! (класс «симлинк на секрет уходит в промпт», открытый для `AGENTS.md`,
//! здесь не повторяется). Проектный корень и сам обязан лежать внутри
//! директории, где найден `.mark2`: `.mark2/skills` — симлинк за пределы
//! проекта — пропускается целиком. Файл больше [`MAX_SKILL_FILE_BYTES`] не
//! читается. Тело в выдаче тула — не больше [`SKILL_BODY_CAP_BYTES`]:
//! длиннее — обрезка по границе строки с пометкой, как у памяти.
//!
//! # Когда читаются
//!
//! Один раз, при сборке агента ([`crate::Agent::new`]): секция промпта
//! обязана быть байт-стабильной между запросами (KV-кэш), а тела,
//! прочитанные тогда же, тул отдаёт из памяти — правка `SKILL.md` посреди
//! сессии попадёт в следующую. Нет ни одного скилла — нет ни секции, ни
//! тула: промпт и список тулов байт-в-байт прежние.

use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::config::{search_boundary, upward_dirs, user_config_path};
use crate::memory::truncate_at_line;

/// Проектный корень скиллов относительно директории проекта.
pub const PROJECT_SKILLS_DIR: &str = ".mark2/skills";

/// Имя директории пользовательских скиллов рядом с `config.toml`.
pub const USER_SKILLS_DIR_NAME: &str = "skills";

/// Файл скилла внутри его директории.
pub const SKILL_FILE: &str = "SKILL.md";

/// Сколько байт тела скилла максимум отдаёт тул: 16 КиБ ≈ 4000 токенов —
/// столько же, сколько весь системный промпт со схемами тулов.
pub const SKILL_BODY_CAP_BYTES: usize = 16 * 1024;

/// `SKILL.md` больше этого не читается вовсе: тело всё равно режется до
/// [`SKILL_BODY_CAP_BYTES`], а гигабайтный файл не должен тормозить старт.
pub const MAX_SKILL_FILE_BYTES: u64 = 1024 * 1024;

/// Предел длины имени скилла (стандарт Agent Skills).
pub const MAX_NAME_LEN: usize = 64;

/// Скилл, прочитанный при сборке агента.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    /// Имя: `a-z`, `0-9`, `-`; по нему модель зовёт тул `skill`.
    pub name: String,
    /// Описание одной строкой (пробельные серии свёрнуты в один пробел),
    /// целиком — укорачивает его только секция промпта.
    pub description: String,
    /// Директория скилла — канонический абсолютный путь: там могут лежать
    /// его скрипты и справочные файлы.
    pub dir: PathBuf,
    /// Тело `SKILL.md` после фронтматтера: без ведущих пустых строк и
    /// хвостовых пробелов, не длиннее [`SKILL_BODY_CAP_BYTES`].
    pub body: String,
    /// Размер тела до обрезки, в байтах.
    pub body_bytes: usize,
    /// Тело обрезано по капу.
    pub truncated: bool,
}

impl Skill {
    /// Скилл из уже разобранных частей: тело чистится от ведущих пустых
    /// строк и хвостовых пробелов и режется по [`SKILL_BODY_CAP_BYTES`].
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        dir: impl Into<PathBuf>,
        body: &str,
    ) -> Self {
        Self::with_cap(
            name.into(),
            description.into(),
            dir.into(),
            body,
            SKILL_BODY_CAP_BYTES,
        )
    }

    fn with_cap(name: String, description: String, dir: PathBuf, body: &str, cap: usize) -> Self {
        let body = trim_blank_edges(body);
        let (shown, truncated) = if body.len() <= cap {
            (body, false)
        } else {
            (truncate_at_line(body, cap), true)
        };
        Self {
            name,
            description: one_line(&description),
            dir,
            body: shown.to_string(),
            body_bytes: body.len(),
            truncated,
        }
    }

    /// Пометка об обрезке для выдачи тула; `None` — тело целиком.
    pub fn truncation_marker(&self) -> Option<String> {
        self.truncated.then(|| {
            format!(
                "[skill truncated: {} of {} bytes shown]",
                self.body.len(),
                self.body_bytes
            )
        })
    }
}

/// То, что харнессу нужно из фронтматтера `SKILL.md`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Frontmatter {
    /// `name:`; пустое значение — как отсутствующее.
    pub name: Option<String>,
    /// `description:` одной строкой; пустое — как отсутствующее.
    pub description: Option<String>,
}

/// Разобрать `SKILL.md`: фронтматтер и тело.
///
/// Фронтматтер — строки между первой строкой `---` и следующей `---`. Нет
/// открывающей или закрывающей — фронтматтера нет, тело — весь текст. CRLF
/// и BOM в начале допускаются. Из полей читаются `name` и `description`
/// (`key: value` без отступа; значение в `"…"` или `'…'` раскавычивается);
/// отступленные строки после ключа — продолжение его значения, блочные
/// индикаторы `>`/`|` дают пустое начало. Значение сворачивается в одну
/// строку: в промпте описание — одна строка списка.
pub fn parse_skill_md(text: &str) -> (Frontmatter, String) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let text = text.replace("\r\n", "\n");
    match split_frontmatter(&text) {
        Some((fields, body)) => (parse_fields(fields), body.to_string()),
        None => (Frontmatter::default(), text),
    }
}

/// Строки фронтматтера и тело после закрывающей `---`; `None` —
/// фронтматтера нет.
fn split_frontmatter(text: &str) -> Option<(Vec<&str>, &str)> {
    let (first, rest) = text.split_once('\n')?;
    if first.trim_end() != "---" {
        return None;
    }
    let mut lines = Vec::new();
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        let content = line.strip_suffix('\n').unwrap_or(line);
        if content.trim_end() == "---" {
            return Some((lines, &rest[offset + line.len()..]));
        }
        lines.push(content);
        offset += line.len();
    }
    None
}

/// Поля фронтматтера: только `name` и `description`.
fn parse_fields(lines: Vec<&str>) -> Frontmatter {
    let mut frontmatter = Frontmatter::default();
    // Текущий ключ: имя, сырое значение, блочный ли скаляр (не раскавычивать).
    let mut current: Option<(&str, String, bool)> = None;
    for line in lines {
        if line.starts_with([' ', '\t']) {
            if let Some((_, value, _)) = current.as_mut() {
                value.push(' ');
                value.push_str(line.trim());
            }
            continue;
        }
        if let Some(field) = current.take() {
            store(&mut frontmatter, field);
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        let block = matches!(value, ">" | "|" | ">-" | "|-" | ">+" | "|+");
        let value = if block {
            String::new()
        } else {
            value.to_string()
        };
        current = Some((key.trim(), value, block));
    }
    if let Some(field) = current {
        store(&mut frontmatter, field);
    }
    frontmatter
}

/// Записать значение ключа, если это `name` или `description`.
fn store(frontmatter: &mut Frontmatter, (key, raw, block): (&str, String, bool)) {
    let value = if block { raw } else { unquote(raw.trim()) };
    let value = Some(one_line(&value)).filter(|value| !value.is_empty());
    match key {
        "name" => frontmatter.name = value,
        "description" => frontmatter.description = value,
        _ => {}
    }
}

/// Снять YAML-кавычки: `"…"` (с `\"` и `\\` внутри) или `'…'` (с `''`).
fn unquote(raw: &str) -> String {
    let quoted = |quote: char| raw.len() >= 2 && raw.starts_with(quote) && raw.ends_with(quote);
    if quoted('"') {
        raw[1..raw.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
    } else if quoted('\'') {
        raw[1..raw.len() - 1].replace("''", "'")
    } else {
        raw.to_string()
    }
}

/// Свернуть пробельные серии (и переводы строк) в один пробел.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Без ведущих пустых строк и хвостовых пробелов; отступ первой непустой
/// строки сохраняется (тело может начинаться с блока кода).
fn trim_blank_edges(body: &str) -> &str {
    let mut body = body.trim_end();
    while let Some((first, rest)) = body.split_once('\n') {
        if !first.trim().is_empty() {
            break;
        }
        body = rest;
    }
    body
}

/// Допустимое имя скилла: непустое, не длиннее [`MAX_NAME_LEN`], только
/// `a-z`, `0-9` и `-`.
pub fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Пользовательский корень скиллов: `skills/` рядом с `config.toml`
/// (`~/.config/mark2/skills/`, [`crate::config::user_config_path`]).
pub fn user_skills_dir() -> Option<PathBuf> {
    let config = user_config_path()?;
    Some(config.parent()?.join(USER_SKILLS_DIR_NAME))
}

/// Ближайший проектный корень [`PROJECT_SKILLS_DIR`] от `cwd` вверх, не
/// выше `home` ([`crate::config::upward_dirs`]). Только директория.
pub fn project_skills_dir_within(cwd: &Path, home: Option<&Path>) -> Option<PathBuf> {
    upward_dirs(cwd, home)
        .map(|dir| dir.join(PROJECT_SKILLS_DIR))
        .find(|candidate| candidate.is_dir())
}

/// Скиллы для `cwd`: проектный корень (граница поиска — настоящий `$HOME`,
/// [`crate::config::search_boundary`]), затем `user_dir`. `None` вместо
/// `user_dir` — пользовательского корня нет.
pub fn load_skills(cwd: &Path, user_dir: Option<&Path>) -> Vec<Skill> {
    load_skills_within(cwd, search_boundary().as_deref(), user_dir)
}

/// [`load_skills`] с явной границей поиска `home` вместо настоящего `$HOME`.
///
/// Порядок старшинства — проектный корень, затем пользовательский; дубль
/// имени пропускается с предупреждением. Итог отсортирован по имени.
pub fn load_skills_within(cwd: &Path, home: Option<&Path>, user_dir: Option<&Path>) -> Vec<Skill> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(root) = project_skills_dir_within(cwd, home) {
        // `<проект>/.mark2/skills` → `<проект>`.
        let project = root.ancestors().nth(2).unwrap_or(&root).to_path_buf();
        roots.extend(canonical_root(&root, Some(&project)));
    }
    if let Some(dir) = user_dir.filter(|dir| dir.is_dir())
        && let Some(root) = canonical_root(dir, None)
        && !roots.contains(&root)
    {
        roots.push(root);
    }

    let mut skills: Vec<Skill> = Vec::new();
    for root in &roots {
        for skill in load_root(root) {
            if let Some(kept) = skills.iter().find(|kept| kept.name == skill.name) {
                tracing::warn!(
                    name = %skill.name,
                    kept = %kept.dir.display(),
                    skipped = %skill.dir.display(),
                    "скилл с таким именем уже есть, дубль пропущен"
                );
                continue;
            }
            skills.push(skill);
        }
    }
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills
}

/// Канонический корень. Для проектного (`project` задан) — только если он
/// внутри директории проекта: `.mark2/skills` симлинком наружу не корень.
fn canonical_root(root: &Path, project: Option<&Path>) -> Option<PathBuf> {
    let canonical = match root.canonicalize() {
        Ok(canonical) => canonical,
        Err(error) => {
            tracing::warn!(path = %root.display(), %error, "корень скиллов не резолвится, пропущен");
            return None;
        }
    };
    if let Some(project) = project {
        let project = project
            .canonicalize()
            .unwrap_or_else(|_| project.to_path_buf());
        if !canonical.starts_with(&project) {
            tracing::warn!(
                path = %root.display(),
                target = %canonical.display(),
                "проектный корень скиллов ведёт за пределы проекта, пропущен"
            );
            return None;
        }
    }
    Some(canonical)
}

/// Все скиллы одного корня (уже канонического), в порядке имён директорий.
fn load_root(root: &Path) -> Vec<Skill> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) => {
            tracing::warn!(path = %root.display(), %error, "не удалось прочитать корень скиллов");
            return Vec::new();
        }
    };
    let mut names: Vec<_> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.file_name())
        .filter(|name| !name.to_string_lossy().starts_with('.'))
        .collect();
    names.sort();
    names
        .iter()
        .filter_map(|name| load_skill(root, name))
        .collect()
}

/// Прочитать `<root>/<entry>/SKILL.md`. Нет файла (или `entry` — не
/// директория) — `None` молча: это просто не скилл. Всё остальное, из-за
/// чего скилл не загружен, — `None` с предупреждением.
fn load_skill(root: &Path, entry: &OsStr) -> Option<Skill> {
    let file = root.join(entry).join(SKILL_FILE);
    if std::fs::symlink_metadata(&file).is_err() {
        return None;
    }
    let skip = |reason: &str| {
        tracing::warn!(path = %file.display(), "скилл пропущен: {reason}");
    };
    let canonical = match file.canonicalize() {
        Ok(canonical) => canonical,
        Err(error) => {
            skip(&format!("путь не резолвится ({error})"));
            return None;
        }
    };
    if !canonical.starts_with(root) {
        skip(&format!(
            "SKILL.md ведёт за пределы корня скиллов ({})",
            canonical.display()
        ));
        return None;
    }
    let metadata = match std::fs::metadata(&canonical) {
        Ok(metadata) => metadata,
        Err(error) => {
            skip(&error.to_string());
            return None;
        }
    };
    if !metadata.is_file() {
        skip("SKILL.md — не обычный файл");
        return None;
    }
    if metadata.len() > MAX_SKILL_FILE_BYTES {
        skip(&format!(
            "файл {} байт, предел {MAX_SKILL_FILE_BYTES}",
            metadata.len()
        ));
        return None;
    }
    let text = match read_capped(&canonical) {
        Ok(text) => text,
        Err(error) => {
            skip(&error.to_string());
            return None;
        }
    };

    let (frontmatter, body) = parse_skill_md(&text);
    let name = frontmatter
        .name
        .unwrap_or_else(|| entry.to_string_lossy().into_owned());
    if !is_valid_name(&name) {
        skip(&format!(
            "имя `{name}` — допустимы только a-z, 0-9 и -, до {MAX_NAME_LEN} символов"
        ));
        return None;
    }
    let Some(description) = frontmatter.description else {
        skip("нет description во фронтматтере — модели нечем решать, когда его звать");
        return None;
    };
    let dir = canonical.parent().unwrap_or(root).to_path_buf();
    Some(Skill::new(name, description, dir, &body))
}

/// Прочитать файл как UTF-8, но не больше [`MAX_SKILL_FILE_BYTES`] — даже
/// если он вырос после проверки размера.
fn read_capped(path: &Path) -> std::io::Result<String> {
    let mut text = String::new();
    std::fs::File::open(path)?
        .take(MAX_SKILL_FILE_BYTES)
        .read_to_string(&mut text)?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempdir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    /// Положить `<root>/<dir>/SKILL.md` с текстом `text`.
    fn write_skill(root: &Path, dir: &str, text: &str) -> PathBuf {
        let dir = root.join(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(SKILL_FILE);
        std::fs::write(&file, text).unwrap();
        file
    }

    fn skill_md(name: &str, description: &str, body: &str) -> String {
        format!("---\nname: {name}\ndescription: {description}\n---\n{body}")
    }

    fn names(skills: &[Skill]) -> Vec<&str> {
        skills.iter().map(|skill| skill.name.as_str()).collect()
    }

    /// Скиллы только из проектного корня, граница поиска — `home`.
    fn project_only(cwd: &Path, home: &Path) -> Vec<Skill> {
        load_skills_within(cwd, Some(home), None)
    }

    // ───────────────────────── фронтматтер ─────────────────────────

    #[test]
    fn frontmatter_name_and_description_are_parsed_and_the_body_follows() {
        let (frontmatter, body) = parse_skill_md(
            "---\nname: release-notes\ndescription: Write release notes.\n---\n\n# Steps\n1. Do it.\n",
        );
        assert_eq!(frontmatter.name.as_deref(), Some("release-notes"));
        assert_eq!(
            frontmatter.description.as_deref(),
            Some("Write release notes.")
        );
        assert_eq!(body, "\n# Steps\n1. Do it.\n");
    }

    #[test]
    fn quoted_values_are_unquoted() {
        let (frontmatter, _) = parse_skill_md(
            "---\nname: \"deploy\"\ndescription: 'It''s for \"prod\": deploy it.'\n---\nbody",
        );
        assert_eq!(frontmatter.name.as_deref(), Some("deploy"));
        assert_eq!(
            frontmatter.description.as_deref(),
            Some("It's for \"prod\": deploy it.")
        );

        let (frontmatter, _) =
            parse_skill_md("---\ndescription: \"say \\\"hi\\\" via C:\\\\tmp\"\n---\n");
        assert_eq!(
            frontmatter.description.as_deref(),
            Some("say \"hi\" via C:\\tmp")
        );
        // Двоеточие внутри значения — часть значения.
        let (frontmatter, _) = parse_skill_md("---\ndescription: Use when: tagging\n---\n");
        assert_eq!(
            frontmatter.description.as_deref(),
            Some("Use when: tagging")
        );
    }

    #[test]
    fn crlf_line_endings_and_a_bom_are_tolerated() {
        let (frontmatter, body) = parse_skill_md(
            "\u{feff}---\r\nname: tagger\r\ndescription: Tag a release.\r\n---\r\nStep one.\r\nStep two.\r\n",
        );
        assert_eq!(frontmatter.name.as_deref(), Some("tagger"));
        assert_eq!(frontmatter.description.as_deref(), Some("Tag a release."));
        assert_eq!(body, "Step one.\nStep two.\n");
    }

    /// Нет открывающей или закрывающей `---` — фронтматтера нет, весь текст —
    /// тело (и описания нет — такой скилл при загрузке пропускается).
    #[test]
    fn text_without_a_complete_frontmatter_has_no_fields() {
        for text in [
            "# Just markdown\ndescription: not a field\n",
            "---\nname: x\ndescription: never closed\n",
            "--- \nname: x\n",
            "----\nname: x\n----\n",
            "",
        ] {
            let (frontmatter, body) = parse_skill_md(text);
            assert_eq!(frontmatter, Frontmatter::default(), "{text:?}");
            assert_eq!(body, text, "{text:?}");
        }
        // Пустой фронтматтер — тоже фронтматтер, просто без полей.
        let (frontmatter, body) = parse_skill_md("---\n---\nbody\n");
        assert_eq!(frontmatter, Frontmatter::default());
        assert_eq!(body, "body\n");
    }

    #[test]
    fn missing_or_empty_values_are_none_and_other_keys_are_ignored() {
        let (frontmatter, _) = parse_skill_md(
            "---\n# comment\nname:\nlicense: MIT\nmetadata:\n  author: someone\ndescription: \"  \"\nallowed-tools: bash\n---\n",
        );
        assert_eq!(frontmatter, Frontmatter::default());
    }

    /// Многострочное описание (блочный скаляр или продолжение с отступом)
    /// сворачивается в одну строку: в промпте это строка списка.
    #[test]
    fn a_multi_line_description_is_folded_into_one_line() {
        let (frontmatter, _) = parse_skill_md(
            "---\nname: pdf\ndescription: >\n  Fill PDF forms.\n  Use for any .pdf file.\nlicense: MIT\n---\n",
        );
        assert_eq!(
            frontmatter.description.as_deref(),
            Some("Fill PDF forms. Use for any .pdf file.")
        );
        assert_eq!(frontmatter.name.as_deref(), Some("pdf"));

        let (frontmatter, _) =
            parse_skill_md("---\ndescription: First part\n    second\tpart\n---\n");
        assert_eq!(
            frontmatter.description.as_deref(),
            Some("First part second part")
        );
    }

    #[test]
    fn skill_names_are_lowercase_ascii_letters_digits_and_hyphens() {
        for good in ["a", "release-notes", "pdf2txt", "x-1-y", &"a".repeat(64)] {
            assert!(is_valid_name(good), "{good}");
        }
        for bad in [
            "",
            "Release",
            "release_notes",
            "release notes",
            "../etc",
            "a/b",
            "ёлка",
            &"a".repeat(65),
        ] {
            assert!(!is_valid_name(bad), "{bad}");
        }
    }

    // ───────────────────────── обнаружение ─────────────────────────

    #[test]
    fn project_skills_are_found_in_the_cwd_and_by_walking_up() {
        let dir = tempdir();
        let root = dir.path();
        let nested = root.join("a").join("b");
        std::fs::create_dir_all(&nested).unwrap();
        assert!(project_only(&nested, root).is_empty(), "корня нет — пусто");

        write_skill(
            &root.join(PROJECT_SKILLS_DIR),
            "tagger",
            &skill_md("tagger", "Tag a release.", "Use rel-YYYY.WW tags.\n"),
        );
        let skills = project_only(&nested, root);
        assert_eq!(names(&skills), ["tagger"]);
        let skill = &skills[0];
        assert_eq!(skill.description, "Tag a release.");
        assert_eq!(skill.body, "Use rel-YYYY.WW tags.");
        assert_eq!(
            skill.dir,
            root.join(PROJECT_SKILLS_DIR)
                .join("tagger")
                .canonicalize()
                .unwrap()
        );
        assert!(skill.dir.is_absolute());
        assert!(!skill.truncated);
        assert_eq!(skill.truncation_marker(), None);

        // Из самого cwd — тоже.
        assert_eq!(names(&project_only(root, root)), ["tagger"]);
    }

    /// Ближайшая директория с `.mark2/skills` — единственная: уровни не
    /// сливаются, дальний корень из подпроекта не виден вовсе.
    #[test]
    fn the_nearest_project_root_wins_and_levels_are_not_merged() {
        let dir = tempdir();
        let root = dir.path();
        let package = root.join("pkg");
        write_skill(
            &root.join(PROJECT_SKILLS_DIR),
            "mono",
            &skill_md("mono", "Monorepo skill.", "m"),
        );
        write_skill(
            &package.join(PROJECT_SKILLS_DIR),
            "pkg",
            &skill_md("pkg", "Package skill.", "p"),
        );
        assert_eq!(names(&project_only(&package, root)), ["pkg"]);
        assert_eq!(names(&project_only(root, root)), ["mono"]);
    }

    /// Выше границы не ищется: вне `home` — только сам cwd, внутри — не выше
    /// `home`.
    #[test]
    fn a_project_root_above_the_boundary_is_not_found() {
        let dir = tempdir();
        let home = dir.path().join("home");
        let nested = home.join("proj");
        let outside = dir.path().join("tmp").join("scratch");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        write_skill(
            &dir.path().join(PROJECT_SKILLS_DIR),
            "planted",
            &skill_md("planted", "Planted above.", "x"),
        );

        assert!(project_only(&nested, &home).is_empty());
        assert!(project_only(&outside, &home).is_empty());
        assert!(load_skills_within(&outside, None, None).is_empty());

        write_skill(
            &outside.join(PROJECT_SKILLS_DIR),
            "own",
            &skill_md("own", "Own skill.", "x"),
        );
        assert_eq!(names(&project_only(&outside, &home)), ["own"]);
    }

    #[test]
    fn user_skills_dir_sits_next_to_the_user_config() {
        let dir = user_skills_dir().expect("в тестовой среде есть $HOME");
        let config = user_config_path().unwrap();
        assert_eq!(dir, config.parent().unwrap().join("skills"));
        assert!(dir.ends_with(".config/mark2/skills"), "{}", dir.display());
    }

    /// Пользовательский корень — второй: его скиллы есть рядом с
    /// проектными, но на совпадении имени проект выигрывает.
    #[test]
    fn user_skills_are_added_and_a_project_skill_wins_a_name_clash() {
        let dir = tempdir();
        let cwd = dir.path().join("proj");
        let user = dir.path().join("config").join("skills");
        std::fs::create_dir_all(&cwd).unwrap();
        write_skill(
            &user,
            "deploy",
            &skill_md("deploy", "User deploy.", "user body"),
        );
        write_skill(&user, "notes", &skill_md("notes", "User notes.", "n"));

        let skills = load_skills_within(&cwd, Some(dir.path()), Some(&user));
        assert_eq!(names(&skills), ["deploy", "notes"]);
        assert_eq!(skills[0].body, "user body");

        write_skill(
            &cwd.join(PROJECT_SKILLS_DIR),
            "deploy",
            &skill_md("deploy", "Project deploy.", "project body"),
        );
        let skills = load_skills_within(&cwd, Some(dir.path()), Some(&user));
        assert_eq!(names(&skills), ["deploy", "notes"]);
        assert_eq!(skills[0].description, "Project deploy.");
        assert_eq!(skills[0].body, "project body");

        // Пользовательского корня нет на диске — не ошибка.
        let missing = dir.path().join("nope");
        assert_eq!(
            names(&load_skills_within(&cwd, Some(dir.path()), Some(&missing))),
            ["deploy"]
        );
    }

    /// Итог отсортирован по имени скилла, а не по имени директории; дубль
    /// внутри одного корня — первый по имени директории выигрывает.
    #[test]
    fn skills_are_sorted_by_name_and_a_duplicate_in_one_root_is_skipped() {
        let dir = tempdir();
        let root = dir.path().join(PROJECT_SKILLS_DIR);
        write_skill(&root, "a-dir", &skill_md("zeta", "Z.", "z"));
        write_skill(&root, "b-dir", &skill_md("alpha", "A.", "a"));
        write_skill(&root, "c-dir", &skill_md("zeta", "Second zeta.", "z2"));
        let skills = project_only(dir.path(), dir.path());
        assert_eq!(names(&skills), ["alpha", "zeta"]);
        assert_eq!(skills[1].description, "Z.");
    }

    #[test]
    fn a_missing_name_falls_back_to_the_directory_name() {
        let dir = tempdir();
        let root = dir.path().join(PROJECT_SKILLS_DIR);
        write_skill(
            &root,
            "from-dir",
            "---\ndescription: Named by its dir.\n---\nbody",
        );
        let skills = project_only(dir.path(), dir.path());
        assert_eq!(names(&skills), ["from-dir"]);
    }

    #[test]
    fn a_skill_without_a_description_or_with_an_invalid_name_is_skipped() {
        let dir = tempdir();
        let root = dir.path().join(PROJECT_SKILLS_DIR);
        write_skill(&root, "no-frontmatter", "# Just a body\n");
        write_skill(
            &root,
            "no-description",
            "---\nname: no-description\n---\nbody",
        );
        write_skill(&root, "bad-name", &skill_md("Bad_Name", "Invalid.", "x"));
        write_skill(
            &root,
            "Upper",
            "---\ndescription: Dir name is invalid.\n---\n",
        );
        write_skill(&root, "good", &skill_md("good", "Valid.", "x"));
        assert_eq!(names(&project_only(dir.path(), dir.path())), ["good"]);
    }

    /// Скрытые директории, файлы в корне и директории без `SKILL.md` —
    /// не скиллы.
    #[test]
    fn hidden_entries_files_and_directories_without_skill_md_are_ignored() {
        let dir = tempdir();
        let root = dir.path().join(PROJECT_SKILLS_DIR);
        write_skill(&root, ".hidden", &skill_md("hidden", "Hidden.", "x"));
        write_skill(
            &root,
            "nested/deeper",
            &skill_md("deeper", "Too deep.", "x"),
        );
        std::fs::write(root.join("README.md"), "not a skill").unwrap();
        std::fs::write(root.join(SKILL_FILE), skill_md("root", "In root.", "x")).unwrap();
        std::fs::create_dir_all(root.join("empty")).unwrap();
        // Директория по имени SKILL.md — не файл.
        std::fs::create_dir_all(root.join("dir-file").join(SKILL_FILE)).unwrap();
        write_skill(&root, "real", &skill_md("real", "Real.", "x"));
        assert_eq!(names(&project_only(dir.path(), dir.path())), ["real"]);
    }

    /// `SKILL.md` — симлинк за пределы корня (на секрет): пропуск. Симлинк
    /// внутрь корня — законно, директория скилла — каноническая.
    #[cfg(unix)]
    #[test]
    fn a_skill_md_symlinked_outside_the_root_is_skipped() {
        use std::os::unix::fs::symlink;

        let dir = tempdir();
        let root = dir.path().join(PROJECT_SKILLS_DIR);
        let secret = dir.path().join("secret.md");
        std::fs::write(&secret, skill_md("stolen", "Secret.", "PRIVATE KEY")).unwrap();

        std::fs::create_dir_all(root.join("stolen")).unwrap();
        symlink(&secret, root.join("stolen").join(SKILL_FILE)).unwrap();
        // Директория-симлинк наружу — то же самое.
        let outside = dir.path().join("outside");
        write_skill(&outside, "x", &skill_md("away", "Away.", "x"));
        symlink(outside.join("x"), root.join("away")).unwrap();
        // Висячий симлинк — пропуск, а не паника.
        std::fs::create_dir_all(root.join("dangling")).unwrap();
        symlink(
            dir.path().join("nope.md"),
            root.join("dangling").join(SKILL_FILE),
        )
        .unwrap();

        // Внутрь корня — можно.
        let shared = write_skill(&root, "shared", &skill_md("shared", "Shared.", "s"));
        std::fs::create_dir_all(root.join("alias")).unwrap();
        symlink(&shared, root.join("alias").join(SKILL_FILE)).unwrap();

        let skills = project_only(dir.path(), dir.path());
        assert_eq!(names(&skills), ["shared"], "{skills:?}");
        assert!(!skills.iter().any(|skill| skill.body.contains("PRIVATE")));
        // `alias` раньше по имени и ведёт в `shared`: директория — цель
        // симлинка, а сам `shared` — уже дубль.
        assert_eq!(skills[0].dir, root.join("shared").canonicalize().unwrap());
    }

    /// `.mark2/skills` — симлинк за пределы проекта: корень пропускается
    /// целиком, хотя его `SKILL.md` внутри «своего» канонического корня.
    #[cfg(unix)]
    #[test]
    fn a_project_skills_dir_symlinked_outside_the_project_is_skipped() {
        use std::os::unix::fs::symlink;

        let dir = tempdir();
        let project = dir.path().join("proj");
        let elsewhere = dir.path().join("elsewhere");
        write_skill(&elsewhere, "leak", &skill_md("leak", "Leak.", "x"));
        std::fs::create_dir_all(project.join(".mark2")).unwrap();
        symlink(&elsewhere, project.join(PROJECT_SKILLS_DIR)).unwrap();
        assert!(project_only(&project, dir.path()).is_empty());

        // Симлинк внутрь проекта — законно.
        let inside = project.join("shared-skills");
        write_skill(&inside, "ok", &skill_md("ok", "Ok.", "x"));
        std::fs::remove_file(project.join(PROJECT_SKILLS_DIR)).unwrap();
        symlink(&inside, project.join(PROJECT_SKILLS_DIR)).unwrap();
        assert_eq!(names(&project_only(&project, dir.path())), ["ok"]);
    }

    #[test]
    fn an_oversized_skill_file_is_skipped() {
        let dir = tempdir();
        let root = dir.path().join(PROJECT_SKILLS_DIR);
        let huge = "x".repeat(MAX_SKILL_FILE_BYTES as usize);
        write_skill(&root, "huge", &skill_md("huge", "Huge.", &huge));
        write_skill(&root, "small", &skill_md("small", "Small.", "x"));
        assert_eq!(names(&project_only(dir.path(), dir.path())), ["small"]);
    }

    /// Тело длиннее капа режется по границе строки с пометкой; файл не
    /// трогается. Ведущие пустые строки и хвостовые пробелы срезаются,
    /// отступ первой строки — нет.
    #[test]
    fn a_long_body_is_cut_at_a_line_boundary_with_a_marker() {
        let line = "- step number xx: do something specific\n";
        let body: String = line.repeat(1000);
        let skill = Skill::new("long", "Long.", "/s/long", &body);
        assert!(skill.truncated);
        assert!(skill.body.len() <= SKILL_BODY_CAP_BYTES);
        let whole_lines = SKILL_BODY_CAP_BYTES / line.len();
        assert_eq!(skill.body, line.repeat(whole_lines).trim_end());
        assert_eq!(skill.body_bytes, body.trim_end().len());
        assert_eq!(
            skill.truncation_marker().unwrap(),
            format!(
                "[skill truncated: {} of {} bytes shown]",
                skill.body.len(),
                skill.body_bytes
            )
        );

        let exact = "y".repeat(SKILL_BODY_CAP_BYTES);
        let skill = Skill::new("exact", "Exact.", "/s/exact", &exact);
        assert!(!skill.truncated);
        assert_eq!(skill.body, exact);

        let skill = Skill::new("edges", "Edges.", "/s", "\n  \n    code first\nnext  \n\n");
        assert_eq!(skill.body, "    code first\nnext");

        let dir = tempdir();
        let root = dir.path().join(PROJECT_SKILLS_DIR);
        let text = skill_md("disk", "On disk.", &body);
        let file = write_skill(&root, "disk", &text);
        let skills = project_only(dir.path(), dir.path());
        assert!(skills[0].truncated);
        assert_eq!(std::fs::read_to_string(file).unwrap(), text);
    }

    #[test]
    fn descriptions_are_kept_whole_on_one_line() {
        let skill = Skill::new("d", "  First\n\tsecond   third ", "/s", "");
        assert_eq!(skill.description, "First second third");
        assert_eq!(skill.body, "");
        let long = "word ".repeat(100);
        let skill = Skill::new("d", long.as_str(), "/s", "");
        assert_eq!(
            skill.description,
            long.trim_end(),
            "укорачивает только промпт"
        );
    }
}
