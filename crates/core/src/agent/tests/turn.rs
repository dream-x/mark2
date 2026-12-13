//! Ход: события, тулы, подтверждения, прерывание.

use super::*;

/// Полный ход: модель зовёт два тула подряд, получает результаты одним
/// сообщением и отвечает текстом.
#[tokio::test]
async fn full_turn_with_two_tool_calls_then_final_answer() {
    let mut harness = Harness::new(
        vec![
            tools_script(
                "смотрю",
                &[
                    ("call_1", "read", json!({"path": "a.txt"})),
                    (
                        "call_2",
                        "write",
                        json!({"path": "b.txt", "content": "копия hello"}),
                    ),
                ],
            ),
            text_script("готово"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;
    std::fs::write(harness.path("a.txt"), "hello\n").unwrap();

    let events = harness.turn("скопируй a.txt в b.txt").await;

    assert_eq!(
        tags(&events),
        [
            "turn_started",
            "text_delta",
            "message_complete",
            "usage",
            "tool_call_started",
            "tool_call_finished",
            "tool_call_started",
            "tool_call_finished",
            "text_delta",
            "message_complete",
            "usage",
            "turn_finished",
        ]
    );
    assert_eq!(stop_reason(&events), StopReason::Completed);

    let results = tool_results(&events);
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].0, "call_1");
    assert!(results[0].1.contains("hello"), "{}", results[0].1);
    assert!(!results[0].2);
    assert_eq!(results[1].0, "call_2");
    assert!(!results[1].2, "{}", results[1].1);
    assert_eq!(
        std::fs::read_to_string(harness.path("b.txt")).unwrap(),
        "копия hello"
    );

    // Второй запрос к модели видит ровно append-only историю.
    let requests = harness.provider.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].model, "mock-model");
    assert_eq!(requests[0].system, "тестовый системный промпт");
    assert_eq!(
        requests[0].messages,
        vec![Message::user("скопируй a.txt в b.txt")]
    );
    assert_eq!(
        requests[0]
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        ["bash", "edit", "grep", "read", "write", "web_fetch"]
    );
    assert_eq!(requests[1].messages.len(), 3);
    assert_eq!(requests[1].messages[0].role, Role::User);
    assert_eq!(requests[1].messages[1].role, Role::Assistant);
    assert_eq!(requests[1].messages[2].role, Role::Tool);

    // Сессия: маркеры хода и каждое сообщение по порядку.
    let items = harness.finish().await;
    assert!(matches!(items[0], SessionItem::Meta { .. }));
    assert_eq!(items[1], SessionItem::turn_started(turn_id(&items)));
    assert_eq!(
        items.last().unwrap(),
        &SessionItem::turn_finished(turn_id(&items), StopReason::Completed)
    );

    let history = messages(&items);
    assert_eq!(history.len(), 4);
    assert_eq!(history[0], Message::user("скопируй a.txt в b.txt"));
    assert_eq!(history[1].role, Role::Assistant);
    assert_eq!(history[1].tool_uses().count(), 2);
    assert_eq!(history[2].role, Role::Tool);
    assert_eq!(
        history[2].content.len(),
        2,
        "оба результата одним сообщением"
    );
    assert_eq!(history[3], Message::assistant("готово"));
}

fn turn_id(items: &[SessionItem]) -> &str {
    items
        .iter()
        .find_map(|item| match item {
            SessionItem::TurnStarted { turn_id } => Some(turn_id.as_str()),
            _ => None,
        })
        .expect("нет маркера начала хода")
}

/// Прерывание посреди стрима завершает ход, но не ломает агента.
#[tokio::test]
async fn interrupt_mid_stream_cancels_the_turn_and_the_loop_survives() {
    let mut harness = Harness::new(
        vec![
            Script::Hang(vec![StreamChunk::TextDelta("думаю".into())]),
            text_script("продолжаю"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;

    harness.submit(Op::user_input("длинная задача"));
    assert!(matches!(
        harness.next_event().await,
        Event::TurnStarted { .. }
    ));
    assert_eq!(
        harness.next_event().await,
        Event::TextDelta {
            text: "думаю".into()
        }
    );

    harness.submit(Op::Interrupt);
    let rest = harness.drain_turn().await;
    assert_eq!(stop_reason(&rest), StopReason::Cancelled);

    // Следующий ход идёт как ни в чём не бывало.
    let events = harness.turn("а теперь просто ответь").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);

    // Прерванный ход не оставил в истории ответа модели.
    let items = harness.finish().await;
    let history = messages(&items);
    assert_eq!(history.len(), 3);
    assert_eq!(history[0], Message::user("длинная задача"));
    assert_eq!(history[1], Message::user("а теперь просто ответь"));
    assert_eq!(history[2], Message::assistant("продолжаю"));
}

/// Ввод, присланный посреди хода, лежит в буфере ядра; прерывание его
/// сбрасывает (с предупреждением), а не запускает следующим ходом.
#[tokio::test]
async fn interrupt_drops_input_buffered_during_the_turn() {
    let mut harness = Harness::new(
        vec![
            Script::Hang(vec![StreamChunk::TextDelta("думаю".into())]),
            text_script("ответ на третье"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;

    harness.submit(Op::user_input("первое"));
    assert!(matches!(
        harness.next_event().await,
        Event::TurnStarted { .. }
    ));
    assert!(matches!(
        harness.next_event().await,
        Event::TextDelta { .. }
    ));

    harness.submit(Op::user_input("второе, посреди хода"));
    harness.submit(Op::Interrupt);
    let rest = harness.drain_turn().await;
    assert_eq!(stop_reason(&rest), StopReason::Cancelled);
    assert!(
        rest.iter().any(|e| matches!(
            e,
            Event::Warning { message } if message.contains("отложенный ввод (1)")
        )),
        "{rest:?}"
    );

    let events = harness.turn("третье").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);

    let items = harness.finish().await;
    let history = messages(&items);
    assert_eq!(history.len(), 3, "{history:?}");
    assert_eq!(history[0], Message::user("первое"));
    assert_eq!(history[1], Message::user("третье"));
    assert_eq!(history[2], Message::assistant("ответ на третье"));
}

/// Внешняя отмена через корневой токен — тот же путь, что `Op::Interrupt`.
#[tokio::test]
async fn cancel_token_stops_the_running_turn() {
    let mut harness = Harness::new(
        vec![Script::Hang(vec![StreamChunk::TextDelta("думаю".into())])],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;

    harness.submit(Op::user_input("подвисшая задача"));
    assert!(matches!(
        harness.next_event().await,
        Event::TurnStarted { .. }
    ));
    assert!(matches!(
        harness.next_event().await,
        Event::TextDelta { .. }
    ));

    harness.handle.cancel_token().cancel();
    let rest = harness.drain_turn().await;
    assert_eq!(stop_reason(&rest), StopReason::Cancelled);
    harness.finish().await;
}

/// Ошибка провайдера завершает ход, но агент остаётся жив.
#[tokio::test]
async fn provider_error_finishes_the_turn_and_the_loop_survives() {
    let mut harness = Harness::new(
        vec![
            Script::Fail("connection refused".into()),
            text_script("теперь работает"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;

    let events = harness.turn("сходи к модели").await;
    assert_eq!(tags(&events), ["turn_started", "error", "turn_finished"]);
    assert_eq!(stop_reason(&events), StopReason::Error);
    assert!(matches!(
        &events[1],
        Event::Error { message } if message.contains("connection refused")
    ));

    let events = harness.turn("ещё раз").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    harness.finish().await;
}

/// `AskWrites`: `write` спрашивает, отказ уходит модели как ошибка тула.
#[tokio::test]
async fn ask_writes_denied_by_user_returns_an_error_result() {
    let mut harness = Harness::new(
        vec![
            tools_script(
                "",
                &[(
                    "call_1",
                    "write",
                    json!({"path": "secret.txt", "content": "нет"}),
                )],
            ),
            text_script("понял, не пишу"),
        ],
        PermissionPolicy::AskWrites,
        DEFAULT_MAX_TURNS,
    )
    .await;

    harness.submit(Op::user_input("создай secret.txt"));
    let mut events = Vec::new();
    loop {
        let event = harness.next_event().await;
        let is_approval = matches!(event, Event::ApprovalRequired { .. });
        events.push(event);
        if is_approval {
            break;
        }
    }
    assert_eq!(
        tags(&events),
        [
            "turn_started",
            "message_complete",
            "usage",
            "approval_required"
        ]
    );

    let id = approval_id(&events);
    harness.submit(Op::deny(&id));
    let rest = harness.drain_turn().await;
    assert_eq!(stop_reason(&rest), StopReason::Completed);

    let results = tool_results(&rest);
    assert_eq!(results.len(), 1);
    assert!(results[0].2, "отказ — ошибка тула");
    assert!(
        results[0].1.starts_with("Denied by user:"),
        "{}",
        results[0].1
    );
    assert!(
        !harness.path("secret.txt").exists(),
        "файл не должен появиться"
    );
    // Тул не запускался.
    assert!(!tags(&rest).contains(&"tool_call_started".to_string()));

    // Модель получила отказ обычным tool result.
    let requests = harness.provider.requests();
    let last = requests.last().unwrap().messages.last().unwrap();
    assert_eq!(last.role, Role::Tool);
    assert_eq!(
        last.content,
        vec![ContentBlock::ToolResult {
            tool_use_id: "call_1".into(),
            content: permission::user_denial("write"),
            is_error: true,
        }]
    );
    harness.finish().await;
}

/// `AskWrites`: разрешённый `write` исполняется.
#[tokio::test]
async fn ask_writes_allowed_by_user_executes_the_tool() {
    let mut harness = Harness::new(
        vec![
            tools_script(
                "",
                &[(
                    "call_1",
                    "write",
                    json!({"path": "out.txt", "content": "данные"}),
                )],
            ),
            text_script("записал"),
        ],
        PermissionPolicy::AskWrites,
        DEFAULT_MAX_TURNS,
    )
    .await;

    harness.submit(Op::user_input("создай out.txt"));
    let mut events = Vec::new();
    loop {
        let event = harness.next_event().await;
        let is_approval = matches!(event, Event::ApprovalRequired { .. });
        events.push(event);
        if is_approval {
            break;
        }
    }

    harness.submit(Op::allow(approval_id(&events)));
    let rest = harness.drain_turn().await;
    assert_eq!(stop_reason(&rest), StopReason::Completed);
    assert_eq!(
        tags(&rest),
        [
            "tool_call_started",
            "tool_call_finished",
            "text_delta",
            "message_complete",
            "usage",
            "turn_finished",
        ]
    );
    assert!(!tool_results(&rest)[0].2);
    assert_eq!(
        std::fs::read_to_string(harness.path("out.txt")).unwrap(),
        "данные"
    );
    harness.finish().await;
}

/// Прерывание во время ожидания аппрува: ход отменён, но у `tool_use`
/// всё равно есть парный результат.
#[tokio::test]
async fn interrupt_while_waiting_for_approval_still_pairs_the_tool_call() {
    let mut harness = Harness::new(
        vec![tools_script(
            "",
            &[(
                "call_1",
                "write",
                json!({"path": "out.txt", "content": "данные"}),
            )],
        )],
        PermissionPolicy::AskWrites,
        DEFAULT_MAX_TURNS,
    )
    .await;

    harness.submit(Op::user_input("создай out.txt"));
    loop {
        if matches!(harness.next_event().await, Event::ApprovalRequired { .. }) {
            break;
        }
    }
    harness.submit(Op::Interrupt);
    let rest = harness.drain_turn().await;
    assert_eq!(stop_reason(&rest), StopReason::Cancelled);
    assert!(!harness.path("out.txt").exists());

    let items = harness.finish().await;
    let history = messages(&items);
    let last = history.last().unwrap();
    assert_eq!(last.role, Role::Tool);
    assert_eq!(
        last.content,
        vec![ContentBlock::tool_error(
            "call_1",
            permission::interrupted_result()
        )]
    );
}

/// `ReadOnly` отклоняет `write` молча — без вопроса пользователю.
#[tokio::test]
async fn read_only_denies_write_without_asking() {
    let mut harness = Harness::new(
        vec![
            tools_script(
                "",
                &[(
                    "call_1",
                    "write",
                    json!({"path": "out.txt", "content": "данные"}),
                )],
            ),
            text_script("не могу писать"),
        ],
        PermissionPolicy::ReadOnly,
        DEFAULT_MAX_TURNS,
    )
    .await;

    let events = harness.turn("создай out.txt").await;
    assert_eq!(
        tags(&events),
        [
            "turn_started",
            "message_complete",
            "usage",
            "tool_call_finished",
            "text_delta",
            "message_complete",
            "usage",
            "turn_finished",
        ],
        "ни approval_required, ни tool_call_started"
    );
    assert_eq!(stop_reason(&events), StopReason::Completed);

    let results = tool_results(&events);
    assert!(results[0].2);
    assert!(results[0].1.contains("read-only"), "{}", results[0].1);
    assert!(!harness.path("out.txt").exists());
    harness.finish().await;
}

/// `read` в `ReadOnly` не блокируется.
#[tokio::test]
async fn read_only_still_allows_reading() {
    let mut harness = Harness::new(
        vec![
            tools_script("", &[("call_1", "read", json!({"path": "a.txt"}))]),
            text_script("прочитал"),
        ],
        PermissionPolicy::ReadOnly,
        DEFAULT_MAX_TURNS,
    )
    .await;
    std::fs::write(harness.path("a.txt"), "содержимое\n").unwrap();

    let events = harness.turn("прочитай a.txt").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    let results = tool_results(&events);
    assert!(!results[0].2, "{}", results[0].1);
    assert!(results[0].1.contains("содержимое"));
    harness.finish().await;
}

/// `grep` в `ReadOnly` — наравне с `read`: исполняется без вопроса.
#[tokio::test]
async fn read_only_allows_grep() {
    let mut harness = Harness::new(
        vec![
            tools_script(
                "",
                &[(
                    "call_1",
                    "grep",
                    json!({"pattern": "fn \\w+", "path": "src"}),
                )],
            ),
            text_script("нашёл"),
        ],
        PermissionPolicy::ReadOnly,
        DEFAULT_MAX_TURNS,
    )
    .await;
    std::fs::create_dir_all(harness.path("src")).unwrap();
    std::fs::write(harness.path("src/lib.rs"), "pub fn answer() {}\n").unwrap();

    let events = harness.turn("где answer?").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert!(
        !tags(&events).contains(&"approval_required".to_string()),
        "{:?}",
        tags(&events)
    );
    let results = tool_results(&events);
    assert!(!results[0].2, "{}", results[0].1);
    assert_eq!(results[0].1, "src/lib.rs:1: pub fn answer() {}");
    harness.finish().await;
}

/// Неразобранные аргументы (маркер провайдера) отклоняются валидацией, а
/// модель чинится вторым запросом.
#[tokio::test]
async fn unparsed_arguments_come_back_as_an_error_and_the_model_retries() {
    let mut harness = Harness::new(
        vec![
            // Ровно то, что кладёт openai_compat, когда аргументы не
            // разобрались ни строгим парсом, ни json_repair.
            tools_script(
                "",
                &[(
                    "call_1",
                    "write",
                    json!({
                        "__mark2_unparsed": true,
                        "__mark2_raw_arguments": "{\"path\": \"out.txt\", \"conte",
                    }),
                )],
            ),
            tools_script(
                "",
                &[(
                    "call_2",
                    "write",
                    json!({"path": "out.txt", "content": "исправился"}),
                )],
            ),
            text_script("готово"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;

    let events = harness.turn("создай out.txt").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);

    let results = tool_results(&events);
    assert_eq!(results.len(), 2);
    assert!(results[0].2, "невалидные аргументы — ошибка");
    assert!(
        results[0]
            .1
            .starts_with("Invalid arguments for tool `write`:"),
        "{}",
        results[0].1
    );
    assert!(results[0].1.contains("path"), "{}", results[0].1);
    assert!(!results[1].2, "{}", results[1].1);
    assert_eq!(
        std::fs::read_to_string(harness.path("out.txt")).unwrap(),
        "исправился"
    );
    assert_eq!(harness.provider.calls(), 3);
    harness.finish().await;
}

/// Невалидные аргументы известного тула — тоже данные для модели.
#[tokio::test]
async fn invalid_arguments_are_reported_with_the_schema() {
    let mut harness = Harness::new(
        vec![
            tools_script("", &[("call_1", "read", json!({"path": 42}))]),
            text_script("понял"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;

    let events = harness.turn("прочитай что-нибудь").await;
    let results = tool_results(&events);
    assert!(results[0].2);
    assert!(
        results[0]
            .1
            .contains("Expected arguments matching this JSON Schema:"),
        "{}",
        results[0].1
    );
    harness.finish().await;
}

/// Число строкой (`"timeout_seconds": "5.0"` — привычка flint/qwen3.6)
/// приводится к схеме до исполнения: тул отрабатывает с первого раза, а
/// событие, история следующего запроса и сессия несут уже целое — ровно
/// то, что получил тул.
#[tokio::test]
async fn numeric_string_arguments_are_coerced_everywhere_before_the_tool_runs() {
    let mut harness = Harness::new(
        vec![
            tools_script(
                "",
                &[(
                    "call_1",
                    "bash",
                    json!({"command": "echo hi", "timeout_seconds": "5.0"}),
                )],
            ),
            text_script("готово"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;
    let coerced = json!({"command": "echo hi", "timeout_seconds": 5});

    let events = harness.turn("скажи hi").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    // Сигнал наружу — один на вызов, до MessageComplete с этим вызовом.
    let coerced_events: Vec<&Event> = events
        .iter()
        .filter(|event| matches!(event, Event::ArgumentsCoerced { .. }))
        .collect();
    assert_eq!(
        coerced_events,
        [&Event::ArgumentsCoerced {
            id: "call_1".into(),
            name: "bash".into(),
            fields: vec!["timeout_seconds".into()],
        }]
    );
    let order = tags(&events);
    let position = |tag: &str| order.iter().position(|t| t == tag).unwrap();
    assert!(position("arguments_coerced") < position("message_complete"));

    let started: Vec<Value> = events
        .iter()
        .filter_map(|event| match event {
            Event::ToolCallStarted { input, .. } => Some(input.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(started, std::slice::from_ref(&coerced));
    assert_eq!(
        tool_results(&events),
        [("call_1".to_string(), "hi".to_string(), false)]
    );

    let tool_inputs = |messages: &[Message]| -> Vec<Value> {
        messages
            .iter()
            .flat_map(|message| message.tool_uses().map(|(_, _, input)| input.clone()))
            .collect()
    };
    let requests = harness.provider.requests();
    assert_eq!(
        tool_inputs(&requests[1].messages),
        std::slice::from_ref(&coerced)
    );

    let items = harness.finish().await;
    assert_eq!(tool_inputs(&messages(&items)), [coerced]);
}

/// Модель, зациклившаяся на тулах, останавливается предохранителем.
#[tokio::test]
async fn max_turns_stops_a_tool_loop() {
    let mut harness = Harness::new(
        vec![tools_script(
            "",
            &[("call_1", "read", json!({"path": "a.txt"}))],
        )],
        PermissionPolicy::Yolo,
        2,
    )
    .await;
    std::fs::write(harness.path("a.txt"), "hello\n").unwrap();

    let events = harness.turn("читай в цикле").await;
    assert_eq!(stop_reason(&events), StopReason::MaxTurns);
    assert_eq!(harness.provider.calls(), 2, "ровно max_turns обращений");
    assert_eq!(
        tags(&events)
            .iter()
            .filter(|tag| *tag == "message_complete")
            .count(),
        2
    );
    harness.finish().await;
}
