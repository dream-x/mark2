//! Сенсор write-churn.

use super::*;

/// Вывод `bash` идёт наружу `ToolCallOutput` между `Started` и
/// `Finished` своего вызова; в историю попадает только итог.
#[tokio::test]
async fn bash_output_is_streamed_as_tool_call_output_events() {
    let mut harness = Harness::new(
        vec![
            bash_script("call_1", "printf 'строка\\n'"),
            text_script("ок"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;
    let events = harness.turn("запусти").await;
    let position = |pred: &dyn Fn(&Event) -> bool| events.iter().position(pred).unwrap();
    let started = position(&|e| matches!(e, Event::ToolCallStarted { .. }));
    let finished = position(&|e| matches!(e, Event::ToolCallFinished { .. }));
    let streamed: String = events[started..finished]
        .iter()
        .filter_map(|event| match event {
            Event::ToolCallOutput { id, chunk } if id == "call_1" => Some(chunk.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(streamed, "строка\n");
    assert!(
        !events[finished..]
            .iter()
            .any(|e| matches!(e, Event::ToolCallOutput { .. })),
        "после Finished вывода нет"
    );
    harness.finish().await;
}

/// Третья подряд запись в один файл без запуска между ними исполняется
/// как обычно, но к её результату приложена мягкая подсказка — и модель
/// видит её в следующем запросе.
#[tokio::test]
async fn third_write_to_one_path_without_a_run_gets_a_soft_nudge() {
    let mut scripts = churning_writes(3);
    scripts.push(text_script("готово"));
    let mut harness = Harness::new(scripts, PermissionPolicy::Yolo, DEFAULT_MAX_TURNS).await;

    let events = harness.turn("напиши тест").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert_eq!(started_count(&events), 3, "запись не блокируется");
    assert_eq!(std::fs::read_to_string(harness.path("a.py")).unwrap(), "v3");

    let results = tool_results(&events);
    assert!(results.iter().all(|r| !r.2), "подсказка — не ошибка");
    let expected = churn_nudge(
        ChurnVerdict::Soft { writes: 3 },
        &json!({"path": "a.py"}),
        harness.dir.path(),
    )
    .unwrap();
    assert!(!results[0].1.contains(&expected.note));
    assert!(!results[1].1.contains(&expected.note));
    assert!(
        results[2].1.starts_with("Overwrote ") && results[2].1.contains("a.py (2 bytes)"),
        "результат самой записи на месте: {}",
        results[2].1
    );
    assert!(
        results[2].1.ends_with(&format!("\n\n{}", expected.note)),
        "{}",
        results[2].1
    );
    assert!(
        expected
            .note
            .starts_with("Note: this is write #3 to a.py in a row"),
        "{}",
        expected.note
    );

    assert_eq!(
        nudges(&events),
        [(
            "call_3".to_string(),
            Guard::WriteChurn,
            "3-я запись подряд в a.py без запуска между ними — подсказка запустить".to_string()
        )]
    );
    assert_nudge_follows_its_result(&events);

    // Модель увидела подсказку внутри обычного успешного tool result.
    let requests = harness.provider.requests();
    assert_eq!(requests.len(), 4);
    let last = requests[3].messages.last().unwrap();
    assert!(matches!(
        &last.content[..],
        [ContentBlock::ToolResult { tool_use_id, content, is_error: false }]
            if tool_use_id == "call_3" && content.ends_with(&expected.note)
    ));
    harness.finish().await;
}

/// Любой исполненный `bash` между записями — сброс: модель что-то
/// запустила и увидела настоящий вывод. Упавшая команда — тоже запуск.
#[tokio::test]
async fn a_bash_run_between_writes_resets_the_churn_counter() {
    let mut harness = Harness::new(
        vec![
            write_script("call_1", "a.py", "v1"),
            write_script("call_2", "a.py", "v2"),
            bash_script("call_3", "true"),
            write_script("call_4", "a.py", "v3"),
            write_script("call_5", "a.py", "v4"),
            bash_script("call_6", "exit 1"),
            write_script("call_7", "a.py", "v5"),
            write_script("call_8", "a.py", "v6"),
            text_script("готово"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;

    let events = harness.turn("напиши").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert_eq!(started_count(&events), 8);
    assert!(tool_results(&events)[5].2, "`exit 1` — упавший запуск");
    assert_eq!(nudges(&events), []);
    harness.finish().await;
}

/// `read` между записями счётчик **не** сбрасывает: перечитать свой файл —
/// не то же, что его запустить.
#[tokio::test]
async fn reading_between_writes_does_not_reset_the_churn_counter() {
    let read = |id: &str| tools_script("", &[(id, "read", json!({"path": "a.py"}))]);
    let mut harness = Harness::new(
        vec![
            write_script("call_1", "a.py", "v1"),
            read("call_2"),
            write_script("call_3", "a.py", "v2"),
            read("call_4"),
            write_script("call_5", "a.py", "v3"),
            text_script("готово"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;

    let events = harness.turn("напиши").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert_eq!(churn_ids(&events), ["call_5"]);
    harness.finish().await;
}

/// Запись в другой путь начинает отсчёт заново: чередование файлов —
/// это работа над проектом, а не метание вокруг одного.
#[tokio::test]
async fn writes_to_different_files_do_not_nudge() {
    let mut harness = Harness::new(
        vec![
            write_script("call_1", "a.py", "v1"),
            write_script("call_2", "a.py", "v2"),
            write_script("call_3", "b.py", "v1"),
            write_script("call_4", "a.py", "v3"),
            write_script("call_5", "a.py", "v4"),
            write_script("call_6", "b.py", "v2"),
            write_script("call_7", "c.py", "v1"),
            text_script("готово"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;

    let events = harness.turn("напиши проект").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert_eq!(started_count(&events), 7);
    assert_eq!(nudges(&events), []);
    harness.finish().await;
}

/// С удвоенного порога подсказка жёсткая, но ход идёт дальше: в отличие
/// от тупого повтора, переписывание файла — законная работа. Детектор
/// зацикливания на разные записи не реагирует.
#[tokio::test]
async fn sixth_write_in_a_row_gets_a_hard_nudge_and_the_turn_goes_on() {
    let mut scripts = churning_writes(7);
    scripts.push(text_script("готово"));
    let mut harness = Harness::new(scripts, PermissionPolicy::Yolo, DEFAULT_MAX_TURNS).await;

    let events = harness.turn("напиши тест").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert_eq!(started_count(&events), 7, "ни одна запись не заблокирована");
    assert_eq!(std::fs::read_to_string(harness.path("a.py")).unwrap(), "v7");

    let all = nudges(&events);
    assert!(
        all.iter().all(|(_, guard, _)| *guard == Guard::WriteChurn),
        "{all:?}"
    );
    assert_eq!(
        churn_ids(&events),
        ["call_3", "call_4", "call_5", "call_6", "call_7"]
    );
    assert_nudge_follows_its_result(&events);

    let cwd = harness.dir.path();
    let input = json!({"path": "a.py"});
    let results = tool_results(&events);
    assert!(results.iter().all(|r| !r.2));
    for (index, writes) in [(2, 3), (3, 4), (4, 5)] {
        let soft = churn_nudge(ChurnVerdict::Soft { writes }, &input, cwd).unwrap();
        assert!(
            results[index].1.ends_with(&soft.note),
            "{}",
            results[index].1
        );
    }
    for (index, writes) in [(5, 6), (6, 7)] {
        let hard = churn_nudge(ChurnVerdict::Hard { writes }, &input, cwd).unwrap();
        assert!(
            results[index].1.ends_with(&hard.note),
            "{}",
            results[index].1
        );
    }
    assert!(results[5].1.contains("Warning: 6 writes to a.py in a row"));
    assert!(results[5].1.contains("Change strategy"));
    assert_eq!(
        all[3].2,
        "6-я запись подряд в a.py без запуска между ними — жёсткая подсказка сменить \
         стратегию"
    );
    harness.finish().await;
}

/// `write` и `edit` в один путь считаются вместе, как бы модель этот
/// путь ни писала (`a.py`, `./a.py`).
#[tokio::test]
async fn edits_and_writes_to_one_path_count_together() {
    let mut harness = Harness::new(
        vec![
            write_script("call_1", "app.py", "print(1)\n"),
            edit_script("call_2", "./app.py", "print(1)", "print(2)"),
            edit_script("call_3", "app.py", "print(2)", "print(3)"),
            text_script("готово"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;

    let events = harness.turn("поправь").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert_eq!(
        std::fs::read_to_string(harness.path("app.py")).unwrap(),
        "print(3)\n"
    );
    assert_eq!(churn_ids(&events), ["call_3"]);
    let results = tool_results(&events);
    assert!(!results[2].2);
    assert!(
        results[2].1.starts_with("Replaced 1 occurrence in "),
        "{}",
        results[2].1
    );
    assert!(
        results[2].1.contains("write #3 to app.py"),
        "{}",
        results[2].1
    );
    harness.finish().await;
}

/// После подсказки модель запустила файл — счётчик чист: следующие две
/// записи тихие, а новая серия считается с нуля.
#[tokio::test]
async fn a_run_after_the_nudge_starts_the_count_over() {
    let mut harness = Harness::new(
        vec![
            write_script("call_1", "a.py", "v1"),
            write_script("call_2", "a.py", "v2"),
            write_script("call_3", "a.py", "v3"),
            bash_script("call_4", "cat a.py"),
            write_script("call_5", "a.py", "v4"),
            write_script("call_6", "a.py", "v5"),
            write_script("call_7", "a.py", "v6"),
            text_script("готово"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;

    let events = harness.turn("напиши").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert_eq!(churn_ids(&events), ["call_3", "call_7"]);
    let results = tool_results(&events);
    assert!(results[2].1.contains("write #3 to a.py"));
    assert!(
        results[6].1.contains("write #3 to a.py"),
        "серия после запуска считается заново: {}",
        results[6].1
    );
    harness.finish().await;
}

/// Детектор зацикливания и сенсор write-churn друг друга не душат:
/// заблокированная повторная запись не исполнялась — сенсор её не видит, а
/// следующая, уже другая, запись не повтор — детектор её пропускает.
#[tokio::test]
async fn write_churn_and_loop_detection_keep_separate_counters() {
    let mut harness = Harness::new(
        vec![
            write_script("call_1", "a.py", "same"),
            write_script("call_2", "a.py", "same"),
            write_script("call_3", "a.py", "same"),
            write_script("call_4", "a.py", "other"),
            text_script("готово"),
        ],
        PermissionPolicy::Yolo,
        DEFAULT_MAX_TURNS,
    )
    .await;

    let events = harness.turn("напиши").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert_eq!(started_count(&events), 3, "третий повтор не исполнялся");

    let results = tool_results(&events);
    assert_eq!(
        results[2],
        ("call_3".to_string(), repeated_call_result(2), true)
    );
    assert!(!results[3].2);
    assert!(
        results[3].1.contains("write #3 to a.py"),
        "{}",
        results[3].1
    );

    let guards: Vec<(String, Guard)> = nudges(&events)
        .into_iter()
        .map(|(id, guard, _)| (id, guard))
        .collect();
    assert_eq!(
        guards,
        [
            ("call_3".to_string(), Guard::LoopDetection),
            ("call_4".to_string(), Guard::WriteChurn),
        ]
    );
    assert_nudge_follows_its_result(&events);
    assert_eq!(
        std::fs::read_to_string(harness.path("a.py")).unwrap(),
        "other"
    );
    harness.finish().await;
}

/// Абляция: `[agent] write_churn = false` выключает сенсор целиком — ни
/// подсказок, ни событий даже на 7 перезаписях подряд; `true` и дефолт
/// (ключа нет) — сенсор как обычно. Путь тот же, что в CLI: TOML →
/// `AgentSettings` → `AgentConfig::write_churn`.
#[tokio::test]
async fn write_churn_switch_in_the_config_turns_the_sensor_off_and_on() {
    let on = vec!["call_3", "call_4", "call_5", "call_6", "call_7"];
    for (agent_section, expected) in [
        ("write_churn = false", vec![]),
        ("write_churn = true", on.clone()),
        ("", on.clone()),
    ] {
        let settings = crate::config::Config::parse(&format!("[agent]\n{agent_section}\n"), "t")
            .unwrap()
            .agent;
        let mut config = AgentConfig::new("mock-model").with_policy(PermissionPolicy::Yolo);
        if let Some(threshold) = settings.write_churn {
            config = config.with_write_churn(threshold);
        }

        let mut scripts = churning_writes(7);
        scripts.push(text_script("готово"));
        let mut harness = Harness::with_config(scripts, config).await;
        let events = harness.turn("напиши").await;
        assert_eq!(stop_reason(&events), StopReason::Completed);
        assert_eq!(started_count(&events), 7, "{agent_section}");
        assert_eq!(churn_ids(&events), expected, "{agent_section:?}");
        if expected.is_empty() {
            assert_eq!(nudges(&events), [], "{agent_section}");
            for (_, content, _) in tool_results(&events) {
                assert!(
                    content.starts_with("Wrote ") || content.starts_with("Overwrote "),
                    "{content}"
                );
                assert!(!content.contains("in a row"), "{content}");
            }
        }
        harness.finish().await;
    }
}
