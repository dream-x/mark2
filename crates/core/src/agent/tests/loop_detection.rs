//! Детектор зацикливания.

use super::*;

fn read_a(id: &str) -> Script {
    tools_script("", &[(id, "read", json!({"path": "a.txt"}))])
}

/// Третий подряд идентичный вызов не исполняется: модель получает ошибку
/// с инструкцией ответить текстом — и отвечает.
#[tokio::test]
async fn third_identical_call_in_a_row_is_blocked_with_an_instruction() {
    let mut harness = Harness::new(
        vec![
            read_a("call_1"),
            read_a("call_2"),
            read_a("call_3"),
            text_script("port = 4821"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;
    std::fs::write(harness.path("a.txt"), "port = 4821\n").unwrap();

    let events = harness.turn("какой порт?").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert_eq!(started_count(&events), 2, "третий вызов не исполнялся");

    let results = tool_results(&events);
    assert_eq!(results.len(), 3);
    assert!(!results[0].2 && !results[1].2);
    assert_eq!(results[2].0, "call_3");
    assert!(results[2].2, "блокировка — ошибка тула");
    assert_eq!(results[2].1, repeated_call_result(2));
    assert!(
        results[2]
            .1
            .starts_with("You have already made this exact tool call 2 times in a row"),
        "{}",
        results[2].1
    );
    // Наружу — сигнал предохранителя, сразу за результатом вызова.
    assert_eq!(
        nudges(&events),
        [(
            "call_3".to_string(),
            Guard::LoopDetection,
            "3-й подряд одинаковый вызов `read` не исполнен".to_string()
        )]
    );
    assert_nudge_follows_its_result(&events);

    // Модель увидела блокировку обычным tool result.
    let requests = harness.provider.requests();
    assert_eq!(requests.len(), 4);
    let last = requests[3].messages.last().unwrap();
    assert_eq!(
        last.content,
        vec![ContentBlock::tool_error("call_3", repeated_call_result(2))]
    );
    harness.finish().await;
}

/// Модель, которая не слушает предупреждений, ход не роняет: каждый
/// повтор после порога не исполняется (дёшево), а ход кончается
/// `max_turns`. Жёсткий стоп на 2×порог снят (docs/decisions.md).
#[tokio::test]
async fn endless_identical_calls_are_blocked_until_max_turns() {
    // Последний сценарий повторяется бесконечно — как qwen со своим echo.
    let mut harness = Harness::new(vec![read_a("call_1")], PermissionPolicy::Yolo, 8).await;
    std::fs::write(harness.path("a.txt"), "port = 4821\n").unwrap();

    let events = harness.turn("какой порт?").await;
    assert_eq!(stop_reason(&events), StopReason::MaxTurns);
    assert_eq!(harness.provider.calls(), 8);
    assert_eq!(
        started_count(&events),
        2,
        "после порога ничего не исполнялось"
    );

    let errors: Vec<_> = tool_results(&events).iter().map(|r| r.2).collect();
    assert_eq!(errors, [false, false, true, true, true, true, true, true]);
    assert_eq!(nudges(&events).len(), 6, "подсказка на каждый повтор");
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::Error { .. })),
        "детектор больше не роняет ход: {events:?}"
    );

    // Последний tool_use тоже получил парный результат.
    let items = harness.finish().await;
    let history = messages(&items);
    let last = history.last().unwrap();
    assert_eq!(last.role, Role::Tool);
    assert_eq!(
        last.content,
        vec![ContentBlock::tool_error("call_1", repeated_call_result(7))]
    );
}

/// Другие аргументы или другой тул между повторами сбрасывают счётчик.
#[tokio::test]
async fn a_different_call_in_between_resets_the_counter() {
    let mut harness = Harness::new(
        vec![
            read_a("call_1"),
            read_a("call_2"),
            tools_script("", &[("call_3", "read", json!({"path": "b.txt"}))]),
            read_a("call_4"),
            read_a("call_5"),
            tools_script("", &[("call_6", "bash", json!({"command": "true"}))]),
            read_a("call_7"),
            read_a("call_8"),
            text_script("готово"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;
    std::fs::write(harness.path("a.txt"), "a\n").unwrap();
    std::fs::write(harness.path("b.txt"), "b\n").unwrap();

    let events = harness.turn("почитай").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert_eq!(started_count(&events), 8, "ни один вызов не заблокирован");
    assert!(tool_results(&events).iter().all(|r| !r.2), "{events:?}");
    harness.finish().await;
}

/// `loop_detection = 0` выключает детектор целиком.
#[tokio::test]
async fn zero_threshold_disables_loop_detection() {
    let mut harness = Harness::with_config(
        vec![
            read_a("call_1"),
            read_a("call_2"),
            read_a("call_3"),
            read_a("call_4"),
            read_a("call_5"),
            read_a("call_6"),
            read_a("call_7"),
            text_script("готово"),
        ],
        AgentConfig::new("mock-model")
            .with_policy(PermissionPolicy::Yolo)
            .with_loop_detection(0),
    )
    .await;
    std::fs::write(harness.path("a.txt"), "a\n").unwrap();

    let events = harness.turn("читай").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert_eq!(started_count(&events), 7);
    harness.finish().await;
}

/// Повторы внутри одного ответа считаются так же: заблокированы все
/// после порога, а вызов с другими аргументами за ними исполняется.
#[tokio::test]
async fn repeats_inside_one_message_are_blocked_and_the_rest_runs() {
    let mut calls: Vec<(String, &str, Value)> = (1..=4)
        .map(|n| (format!("call_{n}"), "read", json!({"path": "a.txt"})))
        .collect();
    calls.push(("call_5".into(), "read", json!({"path": "b.txt"})));
    let calls: Vec<(&str, &str, Value)> = calls
        .iter()
        .map(|(id, name, input)| (id.as_str(), *name, input.clone()))
        .collect();

    let mut harness = Harness::with_config(
        vec![tools_script("", &calls), text_script("готово")],
        AgentConfig::new("mock-model")
            .with_policy(PermissionPolicy::Yolo)
            .with_loop_detection(2),
    )
    .await;
    std::fs::write(harness.path("a.txt"), "a\n").unwrap();
    std::fs::write(harness.path("b.txt"), "b\n").unwrap();

    let events = harness.turn("читай").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert_eq!(started_count(&events), 2, "порог 2: первый и call_5");

    let results = tool_results(&events);
    assert_eq!(
        results
            .iter()
            .map(|(id, _, is_error)| (id.as_str(), *is_error))
            .collect::<Vec<_>>(),
        [
            ("call_1", false),
            ("call_2", true),
            ("call_3", true),
            ("call_4", true),
            ("call_5", false),
        ]
    );
    assert_eq!(results[3].1, repeated_call_result(3));
    harness.finish().await;
}

#[test]
fn loop_detector_counts_consecutive_identical_calls() {
    let a = json!({"path": "a"});
    let b = json!({"path": "b"});

    let mut detector = LoopDetector::new(3);
    assert_eq!(detector.observe("read", &a), LoopVerdict::Run);
    assert_eq!(detector.observe("read", &a), LoopVerdict::Run);
    assert_eq!(
        detector.observe("read", &a),
        LoopVerdict::Block { repeats: 3 }
    );
    // То же имя, другие аргументы — сброс.
    assert_eq!(detector.observe("read", &b), LoopVerdict::Run);
    // Те же аргументы, другой тул — тоже сброс.
    assert_eq!(detector.observe("cat", &b), LoopVerdict::Run);
    for _ in 0..2 {
        detector.observe("cat", &b);
    }
    assert_eq!(
        detector.observe("cat", &b),
        LoopVerdict::Block { repeats: 4 }
    );
    assert_eq!(
        detector.observe("cat", &b),
        LoopVerdict::Block { repeats: 5 }
    );
    assert_eq!(
        detector.observe("cat", &b),
        LoopVerdict::Block { repeats: 6 },
        "жёсткого стопа больше нет: блокировка продолжается"
    );

    // Порядок ключей — часть сериализованного ключа: это другой вызов.
    let mut detector = LoopDetector::new(2);
    detector.observe("write", &json!({"path": "a", "content": "x"}));
    assert_eq!(
        detector.observe("write", &json!({"content": "x", "path": "a"})),
        LoopVerdict::Run
    );

    // 0 — выключено; 1 ведёт себя как 2.
    let mut off = LoopDetector::new(0);
    for _ in 0..10 {
        assert_eq!(off.observe("read", &a), LoopVerdict::Run);
    }
    let mut one = LoopDetector::new(1);
    assert_eq!(one.observe("read", &a), LoopVerdict::Run);
    assert_eq!(one.observe("read", &a), LoopVerdict::Block { repeats: 2 });
    assert_eq!(one.observe("read", &a), LoopVerdict::Block { repeats: 3 });
    assert_eq!(one.observe("read", &a), LoopVerdict::Block { repeats: 4 });
}
