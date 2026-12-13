//! Перевод ядра в термины ACP: чистые функции без ввода-вывода (кроме
//! чтения прежнего содержимого файла для диффа `write`).
//!
//! Объекты собираются `json!` по схеме Agent Client Protocol v1: обновления
//! `session/update` (`agent_message_chunk`, `agent_thought_chunk`,
//! `tool_call`, `tool_call_update`, `user_message_chunk`), блоки промпта
//! (`text`, `resource`, `resource_link`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use mark2_core::StopReason;
use mark2_core::message::{ContentBlock, Message, Role};
use serde_json::{Value, json};

/// Сколько текста результата тула уходит клиенту в одном обновлении: модель
/// получает результат целиком, а карточке тула хватает начала (или хвоста
/// живого вывода).
pub const MAX_TOOL_TEXT: usize = 64 * 1024;

/// Длина заголовка карточки тула.
const MAX_TITLE: usize = 120;

/// `stopReason` ответа на `session/prompt`; `None` — ход кончился ошибкой,
/// ответом будет JSON-RPC ошибка с её текстом.
pub fn stop_reason(reason: StopReason) -> Option<&'static str> {
    match reason {
        StopReason::Completed => Some("end_turn"),
        StopReason::Cancelled => Some("cancelled"),
        StopReason::MaxTurns => Some("max_turn_requests"),
        StopReason::Error => None,
    }
}

/// Вид тула для иконки клиента.
pub fn tool_kind(name: &str) -> &'static str {
    match name {
        "bash" => "execute",
        "read" => "read",
        "write" | "edit" => "edit",
        "grep" => "search",
        "web_fetch" | "web_search" => "fetch",
        _ => "other",
    }
}

fn field<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

/// Заголовок карточки: что именно делает вызов.
pub fn tool_title(name: &str, input: &Value) -> String {
    let title = match (name, input) {
        ("bash", input) => field(input, "command").map(str::to_string),
        ("read", input) => field(input, "path").map(|path| format!("Read {path}")),
        ("write", input) => field(input, "path").map(|path| format!("Write {path}")),
        ("edit", input) => field(input, "path").map(|path| format!("Edit {path}")),
        ("grep", input) => field(input, "pattern").map(|pattern| match field(input, "path") {
            Some(path) => format!("grep {pattern} in {path}"),
            None => format!("grep {pattern}"),
        }),
        ("web_fetch", input) => field(input, "url").map(|url| format!("Fetch {url}")),
        ("web_search", input) => field(input, "query").map(|query| format!("Search {query}")),
        _ => None,
    }
    .unwrap_or_else(|| name.to_string());
    let first = title.lines().next().unwrap_or_default();
    let mut short: String = first.chars().take(MAX_TITLE).collect();
    if short.len() < title.len() {
        short.push('…');
    }
    short
}

/// Путь из аргументов тула — абсолютный, от рабочей директории сессии.
fn tool_path(input: &Value, cwd: &Path) -> Option<PathBuf> {
    field(input, "path").map(|path| cwd.join(path))
}

/// Файлы, которые трогает вызов (клиент умеет за ними следовать).
pub fn locations(input: &Value, cwd: &Path) -> Vec<Value> {
    tool_path(input, cwd)
        .map(|path| vec![json!({ "path": path })])
        .unwrap_or_default()
}

/// Дифф правки, если его можно показать до исполнения: `write` и `edit`
/// целым файлом — прежнее содержимое с диска против нового; `edit`
/// поиском-заменой — заменяемый фрагмент против нового.
pub fn tool_diff(name: &str, input: &Value, cwd: &Path) -> Option<Value> {
    if name != "write" && name != "edit" {
        return None;
    }
    let path = tool_path(input, cwd)?;
    let (old, new) = match (field(input, "old_string"), field(input, "new_string")) {
        (Some(old), Some(new)) => (Some(old.to_string()), new.to_string()),
        _ => {
            let new = field(input, "content")?.to_string();
            (std::fs::read_to_string(&path).ok(), new)
        }
    };
    Some(json!({ "type": "diff", "path": path, "oldText": old, "newText": new }))
}

/// Текстовый блок содержимого карточки тула.
pub fn text_content(text: &str) -> Value {
    json!({ "type": "content", "content": { "type": "text", "text": text } })
}

fn floor_boundary(text: &str, mut index: usize) -> usize {
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// Начало текста не длиннее `max` байт с пометкой об обрезке.
pub fn cap_head(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let cut = floor_boundary(text, max);
    format!(
        "{}\n… [ещё {} байт не показано]",
        &text[..cut],
        text.len() - cut
    )
}

/// Хвост текста не длиннее `max` байт с пометкой об обрезке — для живого
/// вывода, где важно последнее.
pub fn cap_tail(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    format!("[… {} байт выше]\n{}", start, &text[start..])
}

/// Обновление с куском текста: `agent_message_chunk`, `agent_thought_chunk`
/// или `user_message_chunk`.
pub fn chunk(kind: &str, text: &str) -> Value {
    json!({ "sessionUpdate": kind, "content": { "type": "text", "text": text } })
}

/// Новая карточка тула (`tool_call`) — в момент, когда модель его попросила.
pub fn tool_call(acp_id: &str, name: &str, input: &Value, cwd: &Path) -> Value {
    let mut update = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": acp_id,
        "title": tool_title(name, input),
        "kind": tool_kind(name),
        "status": "pending",
        "rawInput": input,
        "locations": locations(input, cwd),
    });
    if let Some(diff) = tool_diff(name, input, cwd) {
        update["content"] = json!([diff]);
    }
    update
}

/// Итог тула (`tool_call_update`): статус и начало результата.
pub fn tool_result(acp_id: &str, content: &str, is_error: bool) -> Value {
    let shown = cap_head(content, MAX_TOOL_TEXT);
    json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": acp_id,
        "status": if is_error { "failed" } else { "completed" },
        "content": [text_content(&shown)],
        "rawOutput": { "content": shown, "isError": is_error },
    })
}

/// Идентификаторы тул-коллов для клиента.
///
/// Локальные сервера повторяют id (`call_0`) от сообщения к сообщению, а
/// клиент ведёт карточки по `toolCallId` всю сессию: повтор обновил бы
/// старую карточку. Поэтому каждому вызову — свой номер; события ядра
/// приходят с id из последнего `MessageComplete`.
#[derive(Debug, Default)]
pub struct ToolIds {
    counter: u64,
    current: HashMap<String, String>,
}

impl ToolIds {
    /// Новое сообщение модели: прежние id больше не его.
    pub fn reset(&mut self) {
        self.current.clear();
    }

    /// Выдать id вызову из текущего сообщения.
    pub fn assign(&mut self, id: &str) -> String {
        self.counter += 1;
        let acp_id = format!("{id}#{}", self.counter);
        self.current.insert(id.to_string(), acp_id.clone());
        acp_id
    }

    /// Id для клиента по id ядра.
    pub fn get(&self, id: &str) -> String {
        self.current
            .get(id)
            .cloned()
            .unwrap_or_else(|| id.to_string())
    }
}

/// Промпт клиента одним текстом для модели. Текст — как есть; вложенный
/// ресурс (`resource` с `text`) — блоком `<context uri=…>`; ссылка на файл
/// (`resource_link`) — путём через `@`, модель прочитает сама.
pub fn prompt_text(blocks: &[Value]) -> Result<String, String> {
    let mut parts = Vec::new();
    for block in blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => parts.push(field(block, "text").unwrap_or_default().to_string()),
            Some("resource") => {
                let resource = &block["resource"];
                let uri = field(resource, "uri").unwrap_or("?");
                match field(resource, "text") {
                    Some(text) => {
                        parts.push(format!("<context uri=\"{uri}\">\n{text}\n</context>"));
                    }
                    None => parts.push(format!("[вложение {uri}: не текст, не передано]")),
                }
            }
            Some("resource_link") => {
                let uri = field(block, "uri").unwrap_or("?");
                parts.push(format!("@{}", uri.strip_prefix("file://").unwrap_or(uri)));
            }
            Some(other) => {
                return Err(format!(
                    "блок промпта `{other}` не поддерживается (агент принимает text, resource, resource_link)"
                ));
            }
            None => return Err("блок промпта без поля type".to_string()),
        }
    }
    let text = parts.join("\n\n");
    if text.trim().is_empty() {
        return Err("пустой промпт".to_string());
    }
    Ok(text)
}

/// Разговор из сессии (`session/load`) обновлениями — теми же, что и вживую:
/// сообщения человека, ответы модели, карточки тулов с итогом. Скрытое от
/// человека (саммари компакции) не показывается.
pub fn replay(history: &[Message], cwd: &Path) -> Vec<Value> {
    let mut ids = ToolIds::default();
    let mut updates = Vec::new();
    for message in history.iter().filter(|message| message.is_user_visible()) {
        match message.role {
            Role::User => {
                let text = message.text();
                if !text.trim().is_empty() {
                    updates.push(chunk("user_message_chunk", &text));
                }
            }
            Role::Assistant => {
                let text = message.text();
                if !text.trim().is_empty() {
                    updates.push(chunk("agent_message_chunk", &text));
                }
                ids.reset();
                for (id, name, input) in message.tool_uses() {
                    let acp_id = ids.assign(id);
                    updates.push(tool_call(&acp_id, name, input, cwd));
                }
            }
            Role::Tool => {
                for block in &message.content {
                    if let ContentBlock::ToolResult {
                        tool_use_id,
                        content,
                        is_error,
                    } = block
                    {
                        updates.push(tool_result(&ids.get(tool_use_id), content, *is_error));
                    }
                }
            }
            Role::System => {}
        }
    }
    updates
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_reasons_map_to_the_protocol() {
        assert_eq!(stop_reason(StopReason::Completed), Some("end_turn"));
        assert_eq!(stop_reason(StopReason::Cancelled), Some("cancelled"));
        assert_eq!(stop_reason(StopReason::MaxTurns), Some("max_turn_requests"));
        assert_eq!(stop_reason(StopReason::Error), None);
    }

    #[test]
    fn titles_and_kinds_say_what_the_call_does() {
        assert_eq!(
            tool_title("bash", &json!({"command": "cargo test\nls"})),
            "cargo test…"
        );
        assert_eq!(
            tool_title("read", &json!({"path": "src/a.rs"})),
            "Read src/a.rs"
        );
        assert_eq!(
            tool_title("grep", &json!({"pattern": "fn main", "path": "src"})),
            "grep fn main in src"
        );
        assert_eq!(tool_title("mystery", &json!({})), "mystery");
        assert_eq!(tool_title("bash", &json!({})), "bash");
        assert_eq!(
            tool_title("bash", &json!({"command": "x".repeat(300)}))
                .chars()
                .count(),
            121
        );
        assert_eq!(tool_kind("bash"), "execute");
        assert_eq!(tool_kind("edit"), "edit");
        assert_eq!(tool_kind("web_search"), "fetch");
        assert_eq!(tool_kind("mystery"), "other");
    }

    #[test]
    fn diffs_show_the_change_before_it_runs() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "старое").unwrap();
        let write = tool_diff(
            "write",
            &json!({"path": "a.txt", "content": "новое"}),
            dir.path(),
        )
        .unwrap();
        assert_eq!(write["oldText"], "старое");
        assert_eq!(write["newText"], "новое");
        assert_eq!(write["path"], json!(dir.path().join("a.txt")));

        let fresh = tool_diff(
            "write",
            &json!({"path": "b.txt", "content": "x"}),
            dir.path(),
        )
        .unwrap();
        assert!(fresh["oldText"].is_null(), "новый файл");

        let edit = tool_diff(
            "edit",
            &json!({"path": "a.txt", "old_string": "ста", "new_string": "но"}),
            dir.path(),
        )
        .unwrap();
        assert_eq!(
            (edit["oldText"].as_str(), edit["newText"].as_str()),
            (Some("ста"), Some("но"))
        );
        assert!(tool_diff("bash", &json!({"command": "ls"}), dir.path()).is_none());
    }

    #[test]
    fn caps_keep_char_boundaries_and_say_what_was_cut() {
        let text = "ж".repeat(10);
        let head = cap_head(&text, 5);
        assert!(head.starts_with("жж\n…"), "{head}");
        assert!(head.contains("16 байт"), "{head}");
        let tail = cap_tail(&text, 5);
        assert!(tail.ends_with("\nжж"), "{tail}");
        assert_eq!(cap_head("коротко", 100), "коротко");
    }

    #[test]
    fn repeated_server_ids_get_distinct_client_ids() {
        let mut ids = ToolIds::default();
        let first = ids.assign("call_0");
        assert_eq!(ids.get("call_0"), first);
        ids.reset();
        let second = ids.assign("call_0");
        assert_ne!(first, second);
        assert_eq!(ids.get("call_0"), second);
        assert_eq!(ids.get("unknown"), "unknown");
    }

    #[test]
    fn prompt_blocks_become_one_text() {
        let text = prompt_text(&[
            json!({"type": "text", "text": "почини"}),
            json!({"type": "resource_link", "uri": "file:///w/a.rs", "name": "a.rs"}),
            json!({"type": "resource", "resource": {"uri": "file:///w/b.rs", "text": "fn b() {}"}}),
        ])
        .unwrap();
        assert_eq!(
            text,
            "почини\n\n@/w/a.rs\n\n<context uri=\"file:///w/b.rs\">\nfn b() {}\n</context>"
        );
        assert!(prompt_text(&[json!({"type": "image", "data": ""})]).is_err());
        assert!(prompt_text(&[json!({"type": "text", "text": "  "})]).is_err());
        assert!(prompt_text(&[json!({"text": "x"})]).is_err());
    }

    #[test]
    fn replay_rebuilds_messages_and_tool_cards() {
        let cwd = Path::new("/w");
        let updates = replay(
            &[
                Message::user("вопрос"),
                Message::new(
                    Role::Assistant,
                    vec![
                        ContentBlock::text("смотрю"),
                        ContentBlock::tool_use("call_0", "read", json!({"path": "a"})),
                    ],
                ),
                Message::tool(vec![ContentBlock::tool_result("call_0", "текст")]),
                Message::assistant("саммари").with_user_visible(false),
                Message::assistant("готово"),
            ],
            cwd,
        );
        let kinds: Vec<&str> = updates
            .iter()
            .map(|update| update["sessionUpdate"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            [
                "user_message_chunk",
                "agent_message_chunk",
                "tool_call",
                "tool_call_update",
                "agent_message_chunk"
            ]
        );
        assert_eq!(updates[2]["toolCallId"], updates[3]["toolCallId"]);
        assert_eq!(updates[3]["status"], "completed");
        assert_eq!(updates[2]["locations"][0]["path"], "/w/a");
        assert_eq!(updates[4]["content"]["text"], "готово");
    }
}
