//! Компакция: по порогу, реактивная, ручная, внутри хода.

use super::*;

/// Порог: перед сэмплингом история сжимается, и в следующий запрос уходит
/// саммари вместо переписки.
#[tokio::test]
async fn threshold_compacts_before_sampling_and_the_next_request_carries_the_summary() {
    let mut harness = Harness::with_compaction(
        vec![
            // Ход 1 набивает контекст: 4096 токенов при лимите 5000.
            text_script_with_usage("первый ответ", Usage::new(4000, 96)),
            text_script("Task: разобраться. Next: продолжить"),
            text_script("второй ответ"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
        CompactionConfig::new().with_context_limit(5000),
    )
    .await;

    let events = harness.turn("первый вопрос").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert!(
        !tags(&events).contains(&"compacted".to_string()),
        "на пустой истории сжимать нечего"
    );

    let events = harness.turn("второй вопрос").await;
    assert_eq!(
        tags(&events),
        [
            "turn_started",
            "compacted",
            "text_delta",
            "message_complete",
            "usage",
            "turn_finished",
        ]
    );
    assert_eq!(stop_reason(&events), StopReason::Completed);

    let (before, after) = compaction(&events);
    assert_eq!(before, 4096, "оценка из последнего usage");
    assert!(before > after, "{before} → {after}");

    let requests = harness.provider.requests();
    assert_eq!(requests.len(), 3);

    // Запрос суммаризации: свой короткий system, вся видимая история и
    // инструкция последним сообщением, без тулов.
    assert_eq!(requests[1].system, compact::SUMMARY_SYSTEM_PROMPT);
    assert!(requests[1].tools.is_empty());
    assert_eq!(requests[1].messages.len(), 3);
    assert_eq!(requests[1].messages[0], Message::user("первый вопрос"));
    assert_eq!(requests[1].messages[1], Message::assistant("первый ответ"));
    assert_eq!(
        requests[1].messages[2],
        Message::user(compact::SUMMARY_INSTRUCTIONS)
    );

    // Следующий запрос агента: саммари плюс свежий ввод, старое отфильтровано.
    assert_eq!(requests[2].system, "тестовый системный промпт");
    assert!(!requests[2].tools.is_empty(), "тулы на месте");
    assert_eq!(requests[2].messages.len(), 2);
    assert!(is_summary(&requests[2].messages[0]));
    assert!(requests[2].messages[0].text().contains("Next: продолжить"));
    assert_eq!(requests[2].messages[1], Message::user("второй вопрос"));

    harness.finish().await;
}

/// Без `context_limit` порог молчит, каким бы длинным ни был диалог.
#[tokio::test]
async fn without_a_context_limit_the_threshold_never_fires() {
    let mut harness = Harness::new(
        vec![text_script_with_usage("ответ", Usage::new(1_000_000, 0))],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;

    harness.turn("первый вопрос").await;
    let events = harness.turn("второй вопрос").await;
    assert!(!tags(&events).contains(&"compacted".to_string()));
    assert_eq!(harness.provider.calls(), 2, "суммаризации не было");
    harness.finish().await;
}

/// Фолбэк оценки: провайдер не вернул счётчики — считаем по байтам истории.
#[tokio::test]
async fn byte_estimate_triggers_compaction_when_the_provider_reports_no_usage() {
    let mut harness = Harness::with_compaction(
        vec![
            text_script_with_usage("ок", Usage::default()),
            text_script("саммари"),
            text_script("второй ответ"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
        CompactionConfig::new().with_context_limit(1000),
    )
    .await;

    // ~4000 байт истории ≈ 1000 токенов при пороге 800.
    harness.turn(&"щ".repeat(2000)).await;
    let events = harness.turn("второй вопрос").await;

    let (before, after) = compaction(&events);
    assert!(before > 1000, "байтовая оценка: {before}");
    assert!(before > after, "{before} → {after}");
    assert_eq!(stop_reason(&events), StopReason::Completed);

    let requests = harness.provider.requests();
    assert_eq!(requests.len(), 3);
    assert!(is_summary(&requests[2].messages[0]));
    harness.finish().await;
}

/// Реактивный путь: переполнение → компакция → один повтор → успех.
#[tokio::test]
async fn context_length_exceeded_compacts_and_retries_once() {
    let mut harness = Harness::new(
        vec![
            text_script_with_usage("первый ответ", Usage::new(4000, 96)),
            Script::ContextOverflow,
            text_script("Task: разобраться. Next: продолжить"),
            text_script("второй ответ"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;

    harness.turn("первый вопрос").await;
    let events = harness.turn("второй вопрос").await;
    assert_eq!(
        tags(&events),
        [
            "turn_started",
            "compacted",
            "text_delta",
            "message_complete",
            "usage",
            "turn_finished",
        ],
        "ошибки наружу нет — переполнение вылечено компакцией"
    );
    assert_eq!(stop_reason(&events), StopReason::Completed);
    let (before, after) = compaction(&events);
    assert!(before > after, "{before} → {after}");

    let requests = harness.provider.requests();
    assert_eq!(requests.len(), 4, "запрос, суммаризация, повтор");
    // Реактивная компакция случается, когда ввод уже в истории, — он тоже
    // уходит в скрытые, а его содержание живёт в саммари.
    assert_eq!(requests[1].messages.len(), 3);
    assert_eq!(requests[2].system, compact::SUMMARY_SYSTEM_PROMPT);
    assert_eq!(requests[3].messages.len(), 1);
    assert!(is_summary(&requests[3].messages[0]));

    // Скрытые сообщения остались в истории — их видно в сессии.
    let items = harness.finish().await;
    let history = messages(&items);
    assert!(history.iter().any(is_summary));
    assert!(
        history
            .iter()
            .any(|m| m.text() == "второй вопрос" && !m.is_agent_visible())
    );
}

/// Переполнение, пришедшее error-фреймом посреди SSE (llama-server), —
/// тот же путь: компакция и один повтор.
#[tokio::test]
async fn context_overflow_mid_stream_compacts_and_retries_once() {
    let mut harness = Harness::new(
        vec![
            text_script_with_usage("первый ответ", Usage::new(4000, 96)),
            Script::StreamOverflow(vec![StreamChunk::TextDelta("начал и упёрся".into())]),
            text_script("Task: разобраться. Next: продолжить"),
            text_script("второй ответ"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;

    harness.turn("первый вопрос").await;
    let events = harness.turn("второй вопрос").await;
    assert_eq!(
        tags(&events),
        [
            "turn_started",
            "text_delta",
            "compacted",
            "text_delta",
            "message_complete",
            "usage",
            "turn_finished",
        ],
        "дельты до обрыва уже отданы, повтор идёт после компакции"
    );
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert_eq!(harness.provider.calls(), 4);

    let requests = harness.provider.requests();
    assert_eq!(requests[3].messages.len(), 1);
    assert!(is_summary(&requests[3].messages[0]));
    harness.finish().await;
}

/// Переполнение и после компакции — ход падает, но цикл не зацикливается.
#[tokio::test]
async fn a_second_overflow_after_compaction_fails_the_turn() {
    let mut harness = Harness::new(
        vec![
            Script::ContextOverflow,
            text_script("саммари"),
            // Последний сценарий повторяется: если бы повтор был не один,
            // тест висел бы вечно.
            Script::ContextOverflow,
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;

    let events = harness.turn("вопрос").await;
    assert_eq!(
        tags(&events),
        ["turn_started", "compacted", "error", "turn_finished"]
    );
    assert_eq!(stop_reason(&events), StopReason::Error);
    assert!(matches!(
        &events[2],
        Event::Error { message } if message.contains("контекст модели переполнен")
    ));
    assert_eq!(harness.provider.calls(), 3, "запрос, суммаризация, повтор");

    // Агент жив: следующий ход идёт своим чередом.
    assert_eq!(
        stop_reason(&harness.turn("ещё раз").await),
        StopReason::Error
    );
    harness.finish().await;
}

/// Переполнение на самой суммаризации — тоже `Error`, без второго круга.
#[tokio::test]
async fn overflow_during_summarization_fails_the_turn() {
    let mut harness = Harness::new(
        vec![Script::ContextOverflow],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;

    let events = harness.turn("вопрос").await;
    assert_eq!(tags(&events), ["turn_started", "error", "turn_finished"]);
    assert_eq!(stop_reason(&events), StopReason::Error);
    assert!(matches!(
        &events[1],
        Event::Error { message } if message.contains("суммаризация не удалась")
    ));
    assert_eq!(harness.provider.calls(), 2, "запрос и суммаризация");
    harness.finish().await;
}

/// Ручная компакция вне хода: `Op::Compact` → событие и саммари в истории.
#[tokio::test]
async fn manual_compact_op_summarizes_the_history() {
    let mut harness = Harness::new(
        vec![
            text_script_with_usage("первый ответ", Usage::new(4000, 96)),
            text_script("Task: разобраться. Next: продолжить"),
            text_script("второй ответ"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;

    harness.turn("первый вопрос").await;

    harness.submit(Op::Compact);
    let event = harness.next_event().await;
    let (before, after) = compaction(&[event]);
    assert_eq!(before, 4096);
    assert!(before > after, "{before} → {after}");

    let events = harness.turn("второй вопрос").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert!(
        !tags(&events).contains(&"compacted".to_string()),
        "порог выключен — второй компакции нет"
    );

    let requests = harness.provider.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[1].system, compact::SUMMARY_SYSTEM_PROMPT);
    assert_eq!(requests[2].messages.len(), 2);
    assert!(is_summary(&requests[2].messages[0]));
    assert_eq!(requests[2].messages[1], Message::user("второй вопрос"));
    harness.finish().await;
}

/// `Op::Clear` между ходами: событие, маркер в сессии, и следующий
/// запрос к модели идёт без прошлого разговора.
#[tokio::test]
async fn clear_op_starts_a_fresh_conversation() {
    let mut harness = Harness::new(
        vec![text_script("первый ответ"), text_script("второй ответ")],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;

    harness.turn("первый вопрос").await;
    harness.submit(Op::Clear);
    assert_eq!(harness.next_event().await, Event::Cleared);
    harness.turn("второй вопрос").await;

    let requests = harness.provider.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].messages, [Message::user("второй вопрос")]);

    let items = harness.finish().await;
    assert!(items.contains(&SessionItem::Cleared));
    // Журнал append-only: первый разговор в нём остался.
    assert_eq!(messages(&items).len(), 4);
}

/// Resume: агент с готовой историей продолжает разговор, скрытое
/// компакцией модели не уходит.
#[tokio::test]
async fn agent_with_history_continues_the_conversation() {
    let mut harness = Harness::new_with(
        vec![text_script("продолжаю")],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
        |agent| {
            agent.with_history(vec![
                Message::user("старое").with_agent_visible(false),
                compact::summary_message("Task: старое"),
                Message::user("вопрос"),
                Message::assistant("ответ"),
            ])
        },
    )
    .await;

    harness.turn("ещё").await;
    let requests = harness.provider.requests();
    let texts: Vec<String> = requests[0].messages.iter().map(Message::text).collect();
    assert_eq!(texts.len(), 4, "{texts:?}");
    assert!(texts[0].contains("Task: старое"));
    assert_eq!(texts[1..], ["вопрос", "ответ", "ещё"]);
    harness.finish().await;
}

/// Пустую историю компактить нечем — `Op::Compact` ничего не делает, но
/// говорит об этом: фронтенд ждёт исхода, чтобы снять «сжимаю…».
#[tokio::test]
async fn manual_compact_on_an_empty_history_does_nothing() {
    let mut harness = Harness::new(
        vec![text_script("ответ")],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;

    harness.submit(Op::Compact);
    assert_eq!(
        harness.next_event().await,
        Event::Warning {
            message: "сжимать нечего: история пуста".into()
        }
    );
    let events = harness.turn("вопрос").await;
    assert!(!tags(&events).contains(&"compacted".to_string()));
    assert_eq!(harness.provider.calls(), 1, "суммаризации не было");
    harness.finish().await;
}

/// Флаги видимости и append-only сессия: старое остаётся пользователю,
/// саммари — модели, ничего не переписано.
#[tokio::test]
async fn compaction_visibility_flags_survive_the_session_round_trip() {
    let mut harness = Harness::new(
        vec![
            text_script_with_usage("первый ответ", Usage::new(4000, 96)),
            text_script("Task: разобраться. Next: продолжить"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;

    harness.turn("первый вопрос").await;
    harness.submit(Op::Compact);
    let (before, after) = compaction(&[harness.next_event().await]);

    let items = harness.finish().await;

    // Маркер компакции в сессии повторяет событие.
    assert!(items.contains(&SessionItem::Compacted {
        tokens_before: before,
        tokens_after: after,
    }));

    // Сессия дописана, а не переписана: сперва исходные сообщения, следом
    // их скрытые копии и саммари.
    let history = messages(&items);
    assert_eq!(history.len(), 5);
    assert_eq!(history[0], Message::user("первый вопрос"));
    assert_eq!(history[1], Message::assistant("первый ответ"));

    for (original, hidden) in history[..2].iter().zip(&history[2..4]) {
        assert_eq!(original.content, hidden.content, "содержимое то же");
        assert!(!hidden.is_agent_visible(), "модель больше это не видит");
        assert!(hidden.is_user_visible(), "пользователь видит по-прежнему");
    }

    let summary = &history[4];
    assert!(is_summary(summary));
    assert!(summary.text().contains("Next: продолжить"));
    assert!(summary.is_agent_visible(), "саммари — для модели");
    assert!(!summary.is_user_visible(), "и не для пользователя");
}

// ─────────────────────── компакция внутри хода ───────────────────────

/// Единственный ход на пустой истории (как в `-p`): контекст набивается
/// раундом тулов, и порог срабатывает между итерациями — до следующего
/// запроса, а не только перед ходом.
#[tokio::test]
async fn threshold_compacts_between_iterations_of_a_single_turn() {
    let mut harness = Harness::with_compaction(
        vec![
            tools_script_with_usage(
                "читаю",
                &[("call_1", "read", json!({"path": "a.txt"}))],
                usage_over_threshold(),
            ),
            text_script("Task: прочитать a.txt. Next: ответить"),
            text_script("готово"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
        small_context(),
    )
    .await;
    std::fs::write(harness.path("a.txt"), "hello\n").unwrap();

    let events = harness.turn("прочитай a.txt").await;
    assert_eq!(
        tags(&events),
        [
            "turn_started",
            "text_delta",
            "message_complete",
            "usage",
            "tool_call_started",
            "tool_call_finished",
            "compacted",
            "text_delta",
            "message_complete",
            "usage",
            "turn_finished",
        ],
        "компакция — между раундом тулов и следующим запросом"
    );
    assert_eq!(stop_reason(&events), StopReason::Completed);
    let (before, after) = compaction(&events);
    assert_eq!(before, 4096, "оценка из usage первой итерации");
    assert!(before > after, "{before} → {after}");

    let requests = harness.provider.requests();
    assert_eq!(requests.len(), 3, "итерация, суммаризация, итерация");

    // Суммаризация видит раунд целиком: просьбу, tool_use и его результат.
    assert_eq!(requests[1].system, compact::SUMMARY_SYSTEM_PROMPT);
    assert_eq!(requests[1].messages.len(), 4);
    assert_eq!(requests[1].messages[0], Message::user("прочитай a.txt"));
    assert_eq!(requests[1].messages[1].tool_uses().count(), 1);
    assert_eq!(requests[1].messages[2].role, Role::Tool);
    assert_eq!(
        requests[1].messages[3],
        Message::user(compact::SUMMARY_INSTRUCTIONS)
    );
    assert_tool_calls_paired(&requests[1].messages);

    // Следующая итерация — на сжатой истории: только саммари, скрытое
    // (включая tool_use и tool_result) в запрос не попало.
    assert_eq!(requests[2].system, "тестовый системный промпт");
    assert!(!requests[2].tools.is_empty(), "тулы на месте");
    assert_eq!(requests[2].messages.len(), 1);
    assert!(is_summary(&requests[2].messages[0]));
    assert!(requests[2].messages[0].text().contains("Next: ответить"));

    // Сессия: маркер компакции встал между результатом тула и ответом.
    let items = harness.finish().await;
    let position = |wanted: &dyn Fn(&SessionItem) -> bool| {
        items
            .iter()
            .position(wanted)
            .expect("элемента нет в сессии")
    };
    let marker = position(&|item| {
        *item
            == SessionItem::Compacted {
                tokens_before: before,
                tokens_after: after,
            }
    });
    let tool_result = position(
        &|item| matches!(item, SessionItem::Message { message } if message.role == Role::Tool),
    );
    let answer = position(
        &|item| matches!(item, SessionItem::Message { message } if *message == Message::assistant("готово")),
    );
    assert!(
        tool_result < marker && marker < answer,
        "{tool_result} < {marker} < {answer}"
    );

    // Append-only: исходный раунд, его скрытые копии, саммари, ответ.
    let history = messages(&items);
    assert_eq!(history.len(), 8);
    for (original, hidden) in history[..3].iter().zip(&history[3..6]) {
        assert_eq!(original.content, hidden.content, "содержимое то же");
        assert!(original.is_agent_visible());
        assert!(!hidden.is_agent_visible(), "модель больше это не видит");
        assert!(hidden.is_user_visible(), "пользователь видит по-прежнему");
    }
    assert_tool_calls_paired(&history[3..6]);
    assert!(is_summary(&history[6]));
    assert_eq!(history[7], Message::assistant("готово"));
}

/// Ниже порога раунды тулов идут без компакции, история растёт целиком.
#[tokio::test]
async fn tool_rounds_below_the_threshold_do_not_compact() {
    let below = Usage::new(3000, 96);
    let mut harness = Harness::with_compaction(
        vec![
            tools_script_with_usage("", &[("call_1", "read", json!({"path": "a.txt"}))], below),
            tools_script_with_usage("", &[("call_2", "read", json!({"path": "b.txt"}))], below),
            text_script("готово"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
        small_context(),
    )
    .await;
    std::fs::write(harness.path("a.txt"), "a\n").unwrap();
    std::fs::write(harness.path("b.txt"), "b\n").unwrap();

    let events = harness.turn("прочитай оба файла").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert_eq!(compactions(&events), 0);

    let requests = harness.provider.requests();
    assert_eq!(requests.len(), 3, "суммаризации не было");
    assert_eq!(requests[2].messages.len(), 5, "история без потерь");
    assert!(
        requests
            .iter()
            .all(|r| r.system == "тестовый системный промпт")
    );
    assert_tool_calls_paired(&requests[2].messages);
    harness.finish().await;
}

/// `-p` с огромным промптом и сервером без счётчиков: первую итерацию
/// порог не трогает — модель обязана увидеть просьбу как есть, — а между
/// итерациями срабатывает по байтовой оценке.
#[tokio::test]
async fn the_first_iteration_keeps_the_prompt_and_bytes_compact_later() {
    let mut harness = Harness::with_compaction(
        vec![
            tools_script_with_usage(
                "",
                &[("call_1", "read", json!({"path": "a.txt"}))],
                Usage::default(),
            ),
            text_script("саммари"),
            text_script("готово"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
        // ~4000 байт ввода ≈ 1000 токенов при пороге 800.
        CompactionConfig::new().with_context_limit(1000),
    )
    .await;
    std::fs::write(harness.path("a.txt"), "a\n").unwrap();

    let prompt = "щ".repeat(2000);
    let events = harness.turn(&prompt).await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert_eq!(compactions(&events), 1);
    let (before, _) = compaction(&events);
    assert!(before > 1000, "байтовая оценка: {before}");

    let requests = harness.provider.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].messages, vec![Message::user(prompt)]);
    assert_eq!(requests[1].system, compact::SUMMARY_SYSTEM_PROMPT);
    assert_eq!(requests[2].messages.len(), 1);
    assert!(is_summary(&requests[2].messages[0]));
    harness.finish().await;
}

/// Последняя разрешённая итерация не компактит впустую: запроса после неё
/// всё равно не будет.
#[tokio::test]
async fn no_compaction_after_the_last_allowed_iteration() {
    let mut harness = Harness::with_compaction(
        vec![tools_script_with_usage(
            "",
            &[("call_1", "read", json!({"path": "a.txt"}))],
            usage_over_threshold(),
        )],
        PermissionPolicy::Yolo,
        1,
        small_context(),
    )
    .await;

    let events = harness.turn("прочитай a.txt").await;
    assert_eq!(stop_reason(&events), StopReason::MaxTurns);
    assert_eq!(compactions(&events), 0);
    assert_eq!(harness.provider.calls(), 1, "суммаризации не было");
    harness.finish().await;
}

/// Шторм-защита: после компакции порог молчит, пока провайдер не пришлёт
/// свежий `Usage`, даже если байтовая оценка саммари всё ещё выше порога.
/// Пришёл `Usage` — порог снова работает.
#[tokio::test]
async fn threshold_waits_for_fresh_usage_before_compacting_again() {
    // Саммари больше порога само по себе: ~5000 токенов по байтам.
    let long_summary = format!("Task: длинная задача. {}", "x".repeat(20_000));
    let mut harness = Harness::with_compaction(
        vec![
            tools_script_with_usage(
                "",
                &[("call_1", "read", json!({"path": "a.txt"}))],
                usage_over_threshold(),
            ),
            text_script(&long_summary),
            // Ход 1 падает сразу после компакции — свежего usage нет.
            Script::Fail("сеть легла".into()),
            // Ход 2: порог молчит; ответ приносит свежий usage.
            text_script_with_usage("второй ответ", usage_over_threshold()),
            // Ход 3: порог снова в деле.
            text_script("Task: второе саммари"),
            text_script("третий ответ"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
        small_context(),
    )
    .await;
    std::fs::write(harness.path("a.txt"), "a\n").unwrap();

    let events = harness.turn("первый вопрос").await;
    assert_eq!(stop_reason(&events), StopReason::Error);
    assert_eq!(compactions(&events), 1);
    let (_, after) = compaction(&events);
    assert!(
        small_context().should_compact(after),
        "оценка сразу после компакции всё ещё выше порога: {after}"
    );

    let events = harness.turn("второй вопрос").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert_eq!(
        compactions(&events),
        0,
        "без свежего usage вторая компакция подряд — шторм"
    );

    let events = harness.turn("третий вопрос").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert_eq!(compactions(&events), 1, "свежий usage снова включил порог");

    let requests = harness.provider.requests();
    assert_eq!(requests.len(), 6);
    let summarizations = requests
        .iter()
        .filter(|r| r.system == compact::SUMMARY_SYSTEM_PROMPT)
        .count();
    assert_eq!(summarizations, 2);
    // Ход 2 ушёл с первым саммари и свежим вводом.
    assert_eq!(requests[3].messages.len(), 2);
    assert!(is_summary(&requests[3].messages[0]));
    assert_eq!(requests[3].messages[1], Message::user("второй вопрос"));
    // Ход 3 — уже со вторым саммари.
    assert_eq!(requests[5].messages.len(), 2);
    assert!(requests[5].messages[0].text().contains("второе саммари"));
    assert_eq!(requests[5].messages[1], Message::user("третий вопрос"));
    harness.finish().await;
}

/// Компакция в итерации одна: переполнение сразу после проактивной
/// компакции не сжимает саммари второй раз, а валит ход.
#[tokio::test]
async fn overflow_right_after_an_in_turn_compaction_fails_the_turn() {
    let mut harness = Harness::with_compaction(
        vec![
            tools_script_with_usage(
                "",
                &[("call_1", "read", json!({"path": "a.txt"}))],
                usage_over_threshold(),
            ),
            text_script("саммари"),
            // Повторяется: лишняя компакция и повтор повесили бы тест.
            Script::ContextOverflow,
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
        small_context(),
    )
    .await;
    std::fs::write(harness.path("a.txt"), "a\n").unwrap();

    let events = harness.turn("вопрос").await;
    assert_eq!(
        tags(&events),
        [
            "turn_started",
            "message_complete",
            "usage",
            "tool_call_started",
            "tool_call_finished",
            "compacted",
            "error",
            "turn_finished",
        ]
    );
    assert_eq!(stop_reason(&events), StopReason::Error);
    assert!(events.iter().any(|event| matches!(
        event,
        Event::Error { message } if message.contains("контекст модели переполнен")
    )));
    assert_eq!(
        harness.provider.calls(),
        3,
        "итерация, суммаризация, повтор"
    );
    harness.finish().await;
}

/// Неудачная компакция между итерациями хода не валит: ошибка наружу,
/// история не тронута, следующий запрос уходит как есть.
#[tokio::test]
async fn a_failed_in_turn_compaction_is_reported_and_the_turn_goes_on() {
    let mut harness = Harness::with_compaction(
        vec![
            tools_script_with_usage(
                "",
                &[("call_1", "read", json!({"path": "a.txt"}))],
                usage_over_threshold(),
            ),
            // Пустое саммари — заменять историю нечем.
            text_script("   "),
            text_script("готово"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
        small_context(),
    )
    .await;
    std::fs::write(harness.path("a.txt"), "a\n").unwrap();

    let events = harness.turn("вопрос").await;
    assert_eq!(
        tags(&events),
        [
            "turn_started",
            "message_complete",
            "usage",
            "tool_call_started",
            "tool_call_finished",
            "error",
            "text_delta",
            "message_complete",
            "usage",
            "turn_finished",
        ]
    );
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert!(events.iter().any(|event| matches!(
        event,
        Event::Error { message } if message.contains("пустое саммари")
    )));

    let requests = harness.provider.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[2].messages.len(), 3, "история не тронута");
    assert_tool_calls_paired(&requests[2].messages);
    harness.finish().await;
}

/// Прерывание посреди компакции между итерациями: ход `Cancelled`,
/// история не тронута, пары тул-коллов целы.
#[tokio::test]
async fn interrupt_during_an_in_turn_compaction_cancels_the_turn() {
    let mut harness = Harness::with_compaction(
        vec![
            tools_script_with_usage(
                "",
                &[("call_1", "read", json!({"path": "a.txt"}))],
                usage_over_threshold(),
            ),
            // Суммаризатор «думает» вечно.
            Script::Hang(Vec::new()),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
        small_context(),
    )
    .await;
    std::fs::write(harness.path("a.txt"), "a\n").unwrap();

    harness.submit(Op::user_input("вопрос"));
    // Прерываем именно компакцию: ждём, пока суммаризатор примет запрос.
    tokio::time::timeout(EVENT_TIMEOUT, async {
        while harness.provider.calls() < 2 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("суммаризация не началась");
    assert_eq!(
        harness.provider.requests()[1].system,
        compact::SUMMARY_SYSTEM_PROMPT
    );
    harness.submit(Op::Interrupt);
    let events = harness.drain_turn().await;

    assert_eq!(
        tags(&events),
        [
            "turn_started",
            "message_complete",
            "usage",
            "tool_call_started",
            "tool_call_finished",
            "turn_finished",
        ]
    );
    assert_eq!(stop_reason(&events), StopReason::Cancelled);

    let items = harness.finish().await;
    assert!(
        !items
            .iter()
            .any(|item| matches!(item, SessionItem::Compacted { .. }))
    );
    let history = messages(&items);
    assert_eq!(history.len(), 3, "просьба, tool_use, tool_result");
    assert!(history.iter().all(Message::is_agent_visible));
    assert_tool_calls_paired(&history);
}

#[test]
fn config_defaults_and_builders() {
    let config = AgentConfig::default();
    assert_eq!(config.max_turns, DEFAULT_MAX_TURNS);
    assert_eq!(config.policy, PermissionPolicy::AskWrites);
    assert!(config.max_tokens.is_none());
    assert!(config.temperature.is_none());
    assert_eq!(config.compaction, CompactionConfig::default());
    assert_eq!(config.loop_detection, DEFAULT_LOOP_DETECTION);
    assert_eq!(DEFAULT_LOOP_DETECTION, 3);
    assert_eq!(config.write_churn, DEFAULT_WRITE_CHURN);
    assert_eq!(DEFAULT_WRITE_CHURN, 3);
    assert!(config.skills, "скиллы по умолчанию включены");
    assert_eq!(config.user_skills_dir, None, "ядро само $HOME не читает");

    let config = AgentConfig::new("m")
        .with_skills(false)
        .with_user_skills_dir("/home/u/.config/mark2/skills");
    assert!(!config.skills);
    assert_eq!(
        config.user_skills_dir.as_deref(),
        Some(Path::new("/home/u/.config/mark2/skills"))
    );

    let config = AgentConfig::new("qwen3-coder")
        .with_cwd(Path::new("/work"))
        .with_policy(PermissionPolicy::Yolo)
        .with_max_turns(7)
        .with_max_tokens(2048)
        .with_temperature(0.2)
        .with_compaction(CompactionConfig::new().with_context_limit(32_768))
        .with_loop_detection(0)
        .with_write_churn(5);
    assert_eq!(config.loop_detection, 0);
    assert_eq!(config.write_churn, 5);
    assert_eq!(config.model, "qwen3-coder");
    assert_eq!(config.cwd, PathBuf::from("/work"));
    assert_eq!(config.policy, PermissionPolicy::Yolo);
    assert_eq!(config.max_turns, 7);
    assert_eq!(config.max_tokens, Some(2048));
    assert_eq!(config.temperature, Some(0.2));
    assert_eq!(config.compaction.context_limit, Some(32_768));
    assert_eq!(config.compaction.threshold, compact::DEFAULT_THRESHOLD);
}

/// Настройки сэмплинга доезжают до провайдера.
#[tokio::test]
async fn sampling_settings_reach_the_provider() {
    let provider = MockProvider::new(vec![text_script("ок")]);
    let dir = tempfile::tempdir().unwrap();
    let (handle, mut events) = Agent::new(
        provider.clone(),
        ToolRegistry::new(),
        AgentConfig::new("mock-model")
            .with_cwd(dir.path())
            .with_max_tokens(512)
            .with_temperature(0.1),
    )
    .with_system_prompt("s")
    .spawn();

    handle.submit(Op::user_input("привет"));
    while let Some(event) = tokio::time::timeout(EVENT_TIMEOUT, events.recv())
        .await
        .unwrap()
    {
        if matches!(event, Event::TurnFinished { .. }) {
            break;
        }
    }
    handle.shutdown().await;

    let request = provider.requests().pop().unwrap();
    assert_eq!(request.max_tokens, Some(512));
    assert_eq!(request.temperature, Some(0.1));
}
