//! Тул `skill`: отдать модели тело скилла по имени ([`crate::skills`]).
//!
//! Существует, только если при сборке агента найден хоть один скилл
//! ([`super::ToolRegistry::with_skills`]): без скиллов тула нет вовсе, и
//! список тулов байт-в-байт прежний. Тела прочитаны тогда же и отдаются из
//! памяти — диск тул не трогает, поэтому он в allowlist
//! [`crate::permission::READ_ONLY_TOOLS`] и работает под `read_only` без
//! подтверждения.
//!
//! Описание тула называет скиллы по имени (до [`DESCRIPTION_NAMES_CAP_BYTES`]
//! байт имён): локалки выбирают тул по его описанию, а имя в нём — прямая
//! связка «задача → тул». Замер слабый: qwen3.5:9b с именами звал `skill` в
//! 1 прогоне из 7 (без них — в 1 из 2), qwen3.8:27b — в 2 из 2. Список
//! скиллов фиксирован при сборке агента — описание байт-стабильно.
//!
//! Выход: первая строка `Skill <имя> (directory: <абсолютный путь>)` —
//! рядом со `SKILL.md` могут лежать скрипты и справочные файлы, и модель
//! зовёт их по этому пути через `bash`. Директория вне cwd (пользовательский
//! скилл) — отдельной строкой сказано, что `read`/`grep` туда не достанут
//! (замок cwd), только `bash`. Дальше пустая строка и тело, при обрезке — с
//! пометкой. Имя сверяется без учёта регистра и пробелов по краям; неизвестное
//! — ошибка со списком всех имён (в промпте их может быть не все — кап секции).

use std::path::Path;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use super::{Tool, ToolCtx, ToolOutput, input_schema_for};
use crate::skills::Skill;

/// Имя тула.
pub const SKILL_TOOL: &str = "skill";

/// Аргументы тула `skill`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct SkillInput {
    /// Skill name from the Skills list.
    pub name: String,
}

/// Сколько байт имён скиллов попадает в описание тула; не влезшие —
/// `, ...` (полный список — в ошибке на неизвестное имя).
pub const DESCRIPTION_NAMES_CAP_BYTES: usize = 200;

/// Тул загрузки скилла.
#[derive(Debug, Clone)]
pub struct SkillTool {
    skills: Vec<Skill>,
    /// Описание с именами скиллов, собранное один раз: определение тула
    /// обязано быть байт-стабильным между запросами.
    description: String,
}

impl SkillTool {
    /// Тул над найденными скиллами (порядок не важен, поиск — по имени;
    /// имена в описании — отсортированы).
    pub fn new(skills: Vec<Skill>) -> Self {
        let mut names: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
        names.sort_unstable();
        let description = format!(
            "Load a skill: project rules you cannot guess. Call it before any other tool when \
             the task matches one of: {}.",
            capped_names(&names)
        );
        Self {
            skills,
            description,
        }
    }

    /// Имена скиллов через запятую — для ошибки на неизвестное имя.
    fn names(&self) -> String {
        self.skills
            .iter()
            .map(|skill| skill.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[async_trait]
impl Tool for SkillTool {
    fn name(&self) -> &str {
        SKILL_TOOL
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn input_schema(&self) -> Value {
        input_schema_for::<SkillInput>()
    }

    async fn execute(&self, input: Value, ctx: &ToolCtx) -> ToolOutput {
        let input: SkillInput = match serde_json::from_value(input) {
            Ok(input) => input,
            Err(error) => {
                return ToolOutput::err(format!(
                    "Invalid arguments for tool `skill`: {error}. Expected {{\"name\": \"...\"}}."
                ));
            }
        };
        let wanted = input.name.trim().to_ascii_lowercase();
        let Some(skill) = self.skills.iter().find(|skill| skill.name == wanted) else {
            return ToolOutput::err(format!(
                "Unknown skill `{}`. Available skills: {}.",
                input.name.trim(),
                self.names()
            ));
        };
        // cwd у CLI уже канонический, у тестов и библиотеки — не обязательно
        // (macOS: `/var` → `/private/var`); директория скилла — каноническая.
        let cwd = tokio::fs::canonicalize(&ctx.cwd)
            .await
            .unwrap_or_else(|_| ctx.cwd.clone());
        ToolOutput::ok(render(skill, &cwd))
    }
}

/// Имена через запятую, не длиннее [`DESCRIPTION_NAMES_CAP_BYTES`]; не
/// влезшие — `, ...`.
fn capped_names(names: &[&str]) -> String {
    let mut out = String::new();
    for (index, name) in names.iter().enumerate() {
        let separator = if index == 0 { "" } else { ", " };
        if out.len() + separator.len() + name.len() > DESCRIPTION_NAMES_CAP_BYTES {
            out.push_str(", ...");
            break;
        }
        out.push_str(separator);
        out.push_str(name);
    }
    out
}

/// Выдача тула: заголовок с директорией, при необходимости — строка про
/// `bash`, пустая строка, тело и пометка об обрезке.
fn render(skill: &Skill, cwd: &Path) -> String {
    let mut out = format!(
        "Skill {} (directory: {})\n",
        skill.name,
        skill.dir.display()
    );
    if !skill.dir.starts_with(cwd) {
        out.push_str(
            "This directory is outside the working directory: use `bash` for its files, \
             `read` and `grep` cannot reach them.\n",
        );
    }
    out.push('\n');
    out.push_str(&skill.body);
    if let Some(marker) = skill.truncation_marker() {
        out.push('\n');
        out.push_str(&marker);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::SKILL_BODY_CAP_BYTES;
    use serde_json::json;

    fn tool(dir: &Path) -> SkillTool {
        SkillTool::new(vec![
            Skill::new(
                "release-notes",
                "Write release notes.",
                dir.join("release-notes"),
                "Tags look like rel-YYYY.WW-kiwi.\n",
            ),
            Skill::new("deploy", "Deploy.", dir.join("deploy"), "Run ./deploy.sh."),
        ])
    }

    #[tokio::test]
    async fn the_output_starts_with_the_name_and_the_directory_then_the_body() {
        let cwd = tempfile::tempdir().unwrap();
        let cwd = cwd.path().canonicalize().unwrap();
        let skills = cwd.join(".mark2").join("skills");
        let out = tool(&skills)
            .execute(json!({"name": "release-notes"}), &ToolCtx::new(&cwd))
            .await;
        assert!(!out.is_error, "{}", out.content);
        assert_eq!(
            out.content,
            format!(
                "Skill release-notes (directory: {})\n\nTags look like rel-YYYY.WW-kiwi.",
                skills.join("release-notes").display()
            )
        );
    }

    /// Пользовательский скилл (вне cwd): отдельная строка — его файлы только
    /// через `bash`.
    #[tokio::test]
    async fn a_skill_outside_the_cwd_says_to_use_bash_for_its_files() {
        let cwd = tempfile::tempdir().unwrap();
        let user = tempfile::tempdir().unwrap();
        let user = user.path().canonicalize().unwrap();
        let out = tool(&user)
            .execute(json!({"name": "deploy"}), &ToolCtx::new(cwd.path()))
            .await;
        assert!(!out.is_error, "{}", out.content);
        let lines: Vec<&str> = out.content.lines().collect();
        assert_eq!(
            lines[0],
            format!(
                "Skill deploy (directory: {})",
                user.join("deploy").display()
            )
        );
        assert_eq!(
            lines[1],
            "This directory is outside the working directory: use `bash` for its files, \
             `read` and `grep` cannot reach them."
        );
        assert_eq!(lines[2], "");
        assert_eq!(lines[3], "Run ./deploy.sh.");
    }

    /// cwd не канонический (симлинк, `/var` на macOS) — скилл внутри него
    /// всё равно «внутри».
    #[tokio::test]
    async fn a_non_canonical_cwd_still_contains_its_project_skills() {
        let cwd = tempfile::tempdir().unwrap();
        let canonical = cwd.path().canonicalize().unwrap();
        let out = tool(&canonical.join(".mark2/skills"))
            .execute(json!({"name": "deploy"}), &ToolCtx::new(cwd.path()))
            .await;
        assert!(!out.content.contains("outside"), "{}", out.content);
    }

    #[tokio::test]
    async fn an_unknown_name_is_an_error_listing_the_available_skills() {
        let out = tool(Path::new("/s"))
            .execute(json!({"name": " pdf "}), &ToolCtx::new("/w"))
            .await;
        assert!(out.is_error);
        assert_eq!(
            out.content,
            "Unknown skill `pdf`. Available skills: release-notes, deploy."
        );
    }

    /// Слабые модели путают регистр и пробелы — имя сверяется без них.
    #[tokio::test]
    async fn the_name_is_matched_ignoring_case_and_surrounding_spaces() {
        let out = tool(Path::new("/s"))
            .execute(json!({"name": "  Release-Notes\n"}), &ToolCtx::new("/w"))
            .await;
        assert!(!out.is_error, "{}", out.content);
        assert!(
            out.content.starts_with("Skill release-notes "),
            "{}",
            out.content
        );
    }

    #[tokio::test]
    async fn a_truncated_body_ends_with_the_marker() {
        let body = "- line of a long skill body\n".repeat(1000);
        let skill = Skill::new("long", "Long.", "/s/long", &body);
        let marker = skill.truncation_marker().unwrap();
        let out = SkillTool::new(vec![skill])
            .execute(json!({"name": "long"}), &ToolCtx::new("/s"))
            .await;
        assert!(
            out.content.ends_with(&format!("\n{marker}")),
            "{}",
            out.content
        );
        assert!(out.content.len() < SKILL_BODY_CAP_BYTES + 200);
    }

    #[tokio::test]
    async fn garbage_arguments_are_an_error_with_the_expected_shape() {
        let out = tool(Path::new("/s"))
            .execute(json!({"skill": "deploy"}), &ToolCtx::new("/w"))
            .await;
        assert!(out.is_error);
        assert!(
            out.content.contains(r#"{"name": "..."}"#),
            "{}",
            out.content
        );
    }

    /// Описание называет скиллы по имени (по алфавиту, при любом порядке
    /// на входе): слабая модель выбирает тул по его описанию.
    #[test]
    fn the_description_names_the_skills_in_sorted_order() {
        assert_eq!(
            tool(Path::new("/s")).description(),
            "Load a skill: project rules you cannot guess. Call it before any other tool when \
             the task matches one of: deploy, release-notes."
        );
    }

    /// Имён много — в описание идут первые в пределах капа, дальше `, ...`.
    #[test]
    fn the_names_in_the_description_are_capped() {
        let skills: Vec<Skill> = (0..40)
            .map(|index| Skill::new(format!("skill-number-{index:02}"), "D.", "/s", "b"))
            .collect();
        let tool = SkillTool::new(skills);
        let description = tool.description();
        let names = description
            .split_once("one of: ")
            .unwrap()
            .1
            .strip_suffix('.')
            .unwrap();
        assert!(names.ends_with(", ..."), "{names}");
        let listed = names.strip_suffix(", ...").unwrap();
        assert!(
            listed.len() <= DESCRIPTION_NAMES_CAP_BYTES,
            "{}",
            listed.len()
        );
        assert!(listed.starts_with("skill-number-00, skill-number-01"));
        // Ровно на капе — без пометки.
        let names = ["a".repeat(100), "b".repeat(98)];
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        assert_eq!(capped_names(&refs).len(), DESCRIPTION_NAMES_CAP_BYTES);
        assert!(!capped_names(&refs).ends_with("..."));
    }

    #[test]
    fn the_schema_has_one_required_name() {
        let schema = tool(Path::new("/s")).input_schema();
        assert_eq!(schema["required"], json!(["name"]));
        assert_eq!(schema["properties"]["name"]["type"], json!("string"));
        assert_eq!(
            schema["properties"].as_object().unwrap().len(),
            1,
            "{schema}"
        );
    }
}
