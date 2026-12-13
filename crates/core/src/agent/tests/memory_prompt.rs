//! Память агента в системном промпте.

use super::*;

/// Нет файла памяти — промпт агента ровно тот же, что до памяти:
/// [`prompt::system_prompt`] байт в байт.
#[test]
fn without_a_memory_file_the_prompt_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let agent = Agent::new(
        MockProvider::new(vec![text_script("ок")]),
        ToolRegistry::new(),
        AgentConfig::new("mock-model").with_cwd(dir.path()),
    );
    assert_eq!(agent.memory(), None);
    assert_eq!(agent.system_prompt(), prompt::system_prompt(dir.path()));
    assert_eq!(agent.system_prompt(), prompt::base_prompt(dir.path()));
}

/// Файл памяти в `cwd` — в конце промпта; явный `memory_file` главнее
/// поиска; `with_system_prompt` память выбрасывает вместе с промптом.
#[test]
fn memory_is_injected_at_build_time() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join(memory::MEMORY_FILE),
        "# Memory\n- staging port 7342\n",
    )
    .unwrap();
    let agent = Agent::new(
        MockProvider::new(vec![text_script("ок")]),
        ToolRegistry::new(),
        AgentConfig::new("mock-model").with_cwd(dir.path()),
    );
    let memory = agent.memory().expect("память найдена");
    assert_eq!(memory.path, dir.path().join(memory::MEMORY_FILE));
    assert!(
        agent
            .system_prompt()
            .starts_with(&prompt::system_prompt(dir.path()))
    );
    assert!(agent.system_prompt().contains(prompt::MEMORY_SECTION));
    assert!(agent.system_prompt().ends_with("- staging port 7342"));

    let replaced = agent.with_system_prompt("s");
    assert_eq!(replaced.memory(), None);
    assert_eq!(replaced.system_prompt(), "s");

    std::fs::write(dir.path().join("other.md"), "- явная память\n").unwrap();
    let agent = Agent::new(
        MockProvider::new(vec![text_script("ок")]),
        ToolRegistry::new(),
        AgentConfig::new("mock-model")
            .with_cwd(dir.path())
            .with_memory_file("other.md"),
    );
    assert!(agent.system_prompt().ends_with("- явная память"));
    assert!(!agent.system_prompt().contains("7342"));
}

/// Память — в системном промпте, а компакция его не трогает: после сжатия
/// истории следующий запрос несёт тот же промпт с той же памятью.
#[tokio::test]
async fn memory_survives_compaction() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join(memory::MEMORY_FILE),
        "# Memory\n- The staging deploy port is 7342.\n",
    )
    .unwrap();
    let provider = MockProvider::new(vec![
        text_script_with_usage("первый ответ", Usage::new(4000, 96)),
        text_script("Task: разобраться. Next: продолжить"),
        text_script("7342"),
    ]);
    let agent = Agent::new(
        provider.clone(),
        ToolRegistry::with_defaults(EditStrategy::SearchReplace),
        AgentConfig::new("mock-model")
            .with_cwd(dir.path())
            .with_compaction(CompactionConfig::new().with_context_limit(5000)),
    );
    let system = agent.system_prompt().to_string();
    assert!(system.contains("The staging deploy port is 7342."));

    let (handle, mut events) = agent.spawn();
    let mut tags_seen = Vec::new();
    for text in ["первый вопрос", "какой порт staging?"] {
        handle.submit(Op::user_input(text));
        loop {
            let event = tokio::time::timeout(EVENT_TIMEOUT, events.recv())
                .await
                .unwrap()
                .unwrap();
            let finished = matches!(event, Event::TurnFinished { .. });
            tags_seen.push(serde_json::to_value(&event).unwrap()["type"].clone());
            if finished {
                break;
            }
        }
    }
    handle.shutdown().await;
    assert!(tags_seen.contains(&json!("compacted")), "{tags_seen:?}");

    let requests = provider.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].system, system);
    assert_eq!(requests[1].system, compact::SUMMARY_SYSTEM_PROMPT);
    // После компакции: история — саммари, а промпт с памятью — байт в байт прежний.
    assert!(is_summary(&requests[2].messages[0]));
    assert_eq!(requests[2].system, system);
    // Файл памяти компакция тоже не трогает.
    assert_eq!(
        std::fs::read_to_string(dir.path().join(memory::MEMORY_FILE)).unwrap(),
        "# Memory\n- The staging deploy port is 7342.\n"
    );
}

/// Память не влезла в кап — первым событием, ещё до хода, идёт
/// предупреждение; дальше ход как обычно.
#[tokio::test]
async fn truncated_memory_is_announced_by_a_warning_event() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join(memory::MEMORY_FILE),
        "- one more fact\n".repeat(1000),
    )
    .unwrap();
    let (handle, mut events) = Agent::new(
        MockProvider::new(vec![text_script("ок")]),
        ToolRegistry::new(),
        AgentConfig::new("mock-model").with_cwd(dir.path()),
    )
    .spawn();
    handle.submit(Op::user_input("привет"));

    let mut collected = Vec::new();
    loop {
        let event = tokio::time::timeout(EVENT_TIMEOUT, events.recv())
            .await
            .unwrap()
            .unwrap();
        let finished = matches!(event, Event::TurnFinished { .. });
        collected.push(event);
        if finished {
            break;
        }
    }
    handle.shutdown().await;

    let Event::Warning { message } = &collected[0] else {
        panic!("первым должно быть предупреждение: {collected:?}");
    };
    assert!(message.contains(memory::MEMORY_FILE), "{message}");
    assert!(matches!(collected[1], Event::TurnStarted { .. }));
    assert_eq!(stop_reason(&collected), StopReason::Completed);
    let warnings = collected
        .iter()
        .filter(|event| matches!(event, Event::Warning { .. }))
        .count();
    assert_eq!(warnings, 1);
}
