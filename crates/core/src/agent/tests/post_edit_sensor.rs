//! Post-edit сенсор.

use super::*;

/// Агент с post-edit проверкой `command`.
async fn with_post_edit(scripts: Vec<Script>, check: PostEditCheck) -> Harness {
    let config = AgentConfig::new("mock-model")
        .with_policy(PermissionPolicy::Yolo)
        .with_post_edit(check);
    Harness::with_config(scripts, config).await
}

/// Все `Nudge` post-edit сенсора как `(id, message)`.
fn post_edit_nudges(events: &[Event]) -> Vec<(String, String)> {
    nudges(events)
        .into_iter()
        .filter(|(_, guard, _)| *guard == Guard::PostEdit)
        .map(|(id, _, message)| (id, message))
        .collect()
}

/// Сколько раз проверка запускалась: каждая команда в тестах дописывает
/// строку в `checks.log` cwd.
fn check_runs(harness: &Harness) -> usize {
    std::fs::read_to_string(harness.path("checks.log"))
        .map(|log| log.lines().count())
        .unwrap_or(0)
}

/// Главный сценарий: запись прошла, проверка упала — её вывод пришит к
/// результату той же записи (успешному), и модель видит его в
/// **следующем** запросе; человеку — `Nudge` `exit N` сразу за результатом.
#[tokio::test]
async fn failing_check_output_reaches_the_model_in_the_next_request() {
    let command = "echo ran >> checks.log; echo 'Traceback (most recent call last):'; \
                   echo 'AssertionError: median/even: got 3, expected 2.5' >&2; exit 1";
    let mut harness = with_post_edit(
        vec![
            write_script("call_1", "stats.py", "x = 1\n"),
            text_script("починю"),
        ],
        PostEditCheck::new(command),
    )
    .await;

    let events = harness.turn("почини").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert_eq!(check_runs(&harness), 1);

    let expected = format!(
        "Wrote {} (6 bytes)\n\npost-edit check failed (exit 1): `{command}`\n\
         Traceback (most recent call last):\n\
         AssertionError: median/even: got 3, expected 2.5",
        harness.path("stats.py").display()
    );
    assert_eq!(
        tool_results(&events),
        [("call_1".to_string(), expected.clone(), false)],
        "запись удалась — результат успешный, вывод проверки пришит"
    );
    assert_eq!(
        post_edit_nudges(&events),
        [("call_1".to_string(), "exit 1".to_string())]
    );
    assert_nudge_follows_its_result(&events);

    let requests = harness.provider.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        !format!("{:?}", requests[0]).contains("post-edit"),
        "до записи проверки не было"
    );
    let last = requests[1].messages.last().unwrap();
    assert_eq!(last.role, Role::Tool);
    assert_eq!(
        last.content,
        [ContentBlock::ToolResult {
            tool_use_id: "call_1".into(),
            content: expected,
            is_error: false,
        }]
    );
    harness.finish().await;
}

/// exit 0 — тишина, даже когда команда что-то печатает: результат записи
/// байт-в-байт тот же, событий сенсора нет. Что проверка запускалась —
/// видно по её логу.
#[tokio::test]
async fn passing_check_leaves_the_result_untouched() {
    let mut harness = with_post_edit(
        vec![write_script("call_1", "a.py", "v1"), text_script("готово")],
        PostEditCheck::new("echo ran >> checks.log; echo 'all tests passed'"),
    )
    .await;

    let events = harness.turn("напиши").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert_eq!(check_runs(&harness), 1);
    assert_eq!(
        tool_results(&events),
        [(
            "call_1".to_string(),
            format!("Wrote {} (2 bytes)", harness.path("a.py").display()),
            false
        )]
    );
    assert_eq!(nudges(&events), []);
    harness.finish().await;
}

/// Проверка идёт только за **успешными** `write`/`edit`: не за `read`,
/// `bash`, упавшей правкой и не за записью, которую не пустила политика.
#[tokio::test]
async fn check_runs_only_after_successful_writes_and_edits() {
    let mut harness = with_post_edit(
        vec![
            write_script("call_1", "a.py", "x = 1\n"),
            tools_script("", &[("call_2", "read", json!({"path": "a.py"}))]),
            bash_script("call_3", "true"),
            edit_script("call_4", "a.py", "нет такого", "y"),
            edit_script("call_5", "a.py", "x = 1", "x = 2"),
            text_script("готово"),
        ],
        PostEditCheck::new("echo ran >> checks.log; exit 1"),
    )
    .await;

    let events = harness.turn("правь").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert_eq!(check_runs(&harness), 2, "write и удачный edit");
    let results = tool_results(&events);
    assert!(results[3].2, "упавший edit — ошибка, без проверки");
    assert!(!results[3].1.contains("post-edit"), "{}", results[3].1);
    for index in [1, 2] {
        assert!(!results[index].1.contains("post-edit"), "{results:?}");
    }
    assert_eq!(
        post_edit_nudges(&events),
        [
            ("call_1".to_string(), "exit 1".to_string()),
            ("call_5".to_string(), "exit 1".to_string()),
        ]
    );
    assert!(
        results[4].1.starts_with("Replaced 1 occurrence in "),
        "{}",
        results[4].1
    );
    harness.finish().await;

    // read-only: запись не исполнялась — и проверять нечего.
    let config = AgentConfig::new("mock-model")
        .with_policy(PermissionPolicy::ReadOnly)
        .with_post_edit(PostEditCheck::new("echo ran >> checks.log; exit 1"));
    let mut harness = Harness::with_config(
        vec![write_script("call_1", "a.py", "v1"), text_script("не могу")],
        config,
    )
    .await;
    let events = harness.turn("напиши").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert_eq!(check_runs(&harness), 0);
    assert_eq!(nudges(&events), []);
    harness.finish().await;
}

/// Нет конфига — поведение байт-в-байт прежнее: те же события и те же
/// запросы к модели, что у агента, где проверка есть, но молча проходит;
/// и ни одного запуска. Падающая проверка — уже другой запрос (контроль,
/// что сравнение вообще что-то ловит).
#[tokio::test]
async fn without_config_requests_and_events_are_byte_for_byte_unchanged() {
    let scenario = || {
        vec![
            write_script("call_1", "a.py", "x = 1\n"),
            edit_script("call_2", "a.py", "x = 1", "x = 2"),
            text_script("готово"),
        ]
    };
    async fn run(scripts: Vec<Script>, check: Option<PostEditCheck>) -> (Vec<String>, String) {
        let mut config = AgentConfig::new("mock-model").with_policy(PermissionPolicy::Yolo);
        config.post_edit = check;
        let mut harness = Harness::with_config(scripts, config).await;
        let events = harness.turn("правь").await;
        assert_eq!(stop_reason(&events), StopReason::Completed);
        assert_eq!(harness.provider.calls(), 3, "сценарий дошёл до конца");
        let cwd = harness.dir.path().display().to_string();
        let requests = serde_json::to_string(&harness.provider.requests())
            .unwrap()
            .replace(&cwd, "<cwd>");
        let ran = harness.path("checks.log").exists();
        harness.finish().await;
        let mut tags = tags(&events);
        if ran {
            tags.push("ran".into());
        }
        (tags, requests)
    }

    let (plain_tags, plain) = run(scenario(), None).await;
    assert_eq!(
        plain_tags,
        [
            "turn_started",
            "message_complete",
            "usage",
            "tool_call_started",
            "tool_call_finished",
            "message_complete",
            "usage",
            "tool_call_started",
            "tool_call_finished",
            "text_delta",
            "message_complete",
            "usage",
            "turn_finished",
        ],
        "ни одного события сенсора и ни одного запуска"
    );
    assert!(!plain.contains("post-edit"), "{plain}");

    let (silent_tags, silent) = run(
        scenario(),
        Some(PostEditCheck::new("echo ran >> checks.log; echo ok")),
    )
    .await;
    assert_eq!(silent_tags.last().map(String::as_str), Some("ran"));
    assert_eq!(silent_tags[..silent_tags.len() - 1], plain_tags[..]);
    assert_eq!(silent, plain, "запросы к модели байт-в-байт");

    let (_, failing) = run(scenario(), Some(PostEditCheck::new("exit 1"))).await;
    assert_ne!(failing, plain);
}

/// Зависшая проверка убивается по своему таймауту; модель узнаёт, сколько
/// ждали, ход продолжается.
#[tokio::test]
async fn hanging_check_is_killed_by_its_timeout_and_the_turn_goes_on() {
    let started = std::time::Instant::now();
    let mut harness = with_post_edit(
        vec![
            write_script("call_1", "a.py", "while True: pass\n"),
            text_script("похоже, зависает"),
        ],
        PostEditCheck::new("echo started; sleep 300").with_timeout(Duration::from_secs(1)),
    )
    .await;

    let events = harness.turn("напиши").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert!(started.elapsed() < Duration::from_secs(20));
    let results = tool_results(&events);
    assert!(!results[0].2);
    assert!(
        results[0].1.ends_with(
            "\n\npost-edit check timed out after 1s and was killed: \
             `echo started; sleep 300`\nstarted"
        ),
        "{}",
        results[0].1
    );
    assert_eq!(
        post_edit_nudges(&events),
        [("call_1".to_string(), "таймаут 1s".to_string())]
    );
    harness.finish().await;
}

/// `Op::Interrupt` посреди проверки гасит и её: процесс убит, ход
/// `Cancelled`, у записи — парный результат без секции проверки, к модели
/// больше не ходили; следующий ход идёт как обычно.
#[tokio::test]
async fn interrupt_during_the_check_kills_it_and_cancels_the_turn() {
    let mut harness = with_post_edit(
        vec![
            write_script("call_1", "a.py", "v1"),
            text_script("следующий ход"),
        ],
        PostEditCheck::new("echo $$ > check.pid; sleep 300; exit 1"),
    )
    .await;

    harness.submit(Op::user_input("напиши"));
    let pid_file = harness.path("check.pid");
    let deadline = std::time::Instant::now() + EVENT_TIMEOUT;
    while !pid_file.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "проверка не запустилась"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    harness.submit(Op::Interrupt);
    let events = harness.drain_turn().await;
    assert_eq!(stop_reason(&events), StopReason::Cancelled);
    assert_eq!(nudges(&events), []);
    let results = tool_results(&events);
    assert_eq!(results.len(), 1);
    assert!(!results[0].1.contains("post-edit"), "{}", results[0].1);
    assert_eq!(harness.provider.calls(), 1);

    let pid = std::fs::read_to_string(&pid_file).unwrap();
    let alive = || {
        std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(format!("kill -0 {} 2>/dev/null", pid.trim()))
            .status()
            .is_ok_and(|status| status.success())
    };
    let mut dead = false;
    for _ in 0..40 {
        if !alive() {
            dead = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(dead, "проверка {pid} пережила отмену хода");

    let next = harness.turn("продолжай").await;
    assert_eq!(stop_reason(&next), StopReason::Completed);
    let items = harness.finish().await;
    let history = messages(&items);
    assert_tool_calls_paired(&history);
}

/// Проваленная проверка — запуск, вывод которого модель увидела: серия
/// write-churn на ней обрывается. Проверка, прошедшая молча, модели ничего
/// не показала — серия идёт как без сенсора.
#[tokio::test]
async fn a_failing_check_ends_the_write_churn_series() {
    let mut scripts = churning_writes(3);
    scripts.push(text_script("готово"));
    let mut harness = with_post_edit(scripts.clone(), PostEditCheck::new("exit 2")).await;
    let events = harness.turn("напиши").await;
    assert_eq!(stop_reason(&events), StopReason::Completed);
    assert_eq!(churn_ids(&events), Vec::<String>::new());
    assert_eq!(
        post_edit_nudges(&events)
            .into_iter()
            .map(|(id, _)| id)
            .collect::<Vec<_>>(),
        ["call_1", "call_2", "call_3"]
    );
    let results = tool_results(&events);
    assert!(!results[2].1.contains("in a row"), "{}", results[2].1);
    harness.finish().await;

    let mut harness = with_post_edit(scripts, PostEditCheck::new("true")).await;
    let events = harness.turn("напиши").await;
    assert_eq!(churn_ids(&events), ["call_3"]);
    assert_eq!(post_edit_nudges(&events), []);
    harness.finish().await;
}

/// Путь CLI: TOML `[agent]` → `AgentSettings::post_edit_check` →
/// `AgentConfig::post_edit`. Пустая команда — сенсора нет.
#[tokio::test]
async fn post_edit_command_in_the_config_turns_the_sensor_on() {
    for (agent_section, expected_runs) in [
        ("post_edit_command = \"echo ran >> checks.log; exit 1\"", 1),
        ("post_edit_command = \"\"", 0),
        ("", 0),
    ] {
        let settings = crate::config::Config::parse(&format!("[agent]\n{agent_section}\n"), "t")
            .unwrap()
            .agent;
        let mut config = AgentConfig::new("mock-model").with_policy(PermissionPolicy::Yolo);
        config.post_edit = settings.post_edit_check();

        let mut harness = Harness::with_config(
            vec![write_script("call_1", "a.py", "v1"), text_script("готово")],
            config,
        )
        .await;
        let events = harness.turn("напиши").await;
        assert_eq!(stop_reason(&events), StopReason::Completed);
        assert_eq!(check_runs(&harness), expected_runs, "{agent_section:?}");
        assert_eq!(
            post_edit_nudges(&events).len(),
            expected_runs,
            "{agent_section:?}"
        );
        harness.finish().await;
    }
}

#[test]
fn write_churn_detector_counts_consecutive_writes_to_one_path() {
    let cwd = Path::new("/work");
    let at = |path: &str| json!({"path": path, "content": "x"});
    let ok = false;
    let failed = true;

    let mut churn = WriteChurnDetector::new(3);
    // Относительный, `./` и абсолютный путь — один файл; write и edit — одна
    // серия.
    assert_eq!(
        churn.observe("write", &at("a.py"), ok, cwd),
        ChurnVerdict::Quiet
    );
    assert_eq!(
        churn.observe("edit", &at("./a.py"), ok, cwd),
        ChurnVerdict::Quiet
    );
    assert_eq!(
        churn.observe("write", &at("/work/a.py"), ok, cwd),
        ChurnVerdict::Soft { writes: 3 }
    );
    // `read` и упавшая запись нейтральны: не сбрасывают и не считаются.
    assert_eq!(
        churn.observe("read", &at("a.py"), ok, cwd),
        ChurnVerdict::Quiet
    );
    assert_eq!(
        churn.observe("edit", &at("a.py"), failed, cwd),
        ChurnVerdict::Quiet
    );
    assert_eq!(
        churn.observe("edit", &at("a.py"), ok, cwd),
        ChurnVerdict::Soft { writes: 4 }
    );
    // Как и незнакомый тул и запись без строкового `path`.
    assert_eq!(
        churn.observe("browse", &at("a.py"), ok, cwd),
        ChurnVerdict::Quiet
    );
    assert_eq!(
        churn.observe("write", &json!({}), ok, cwd),
        ChurnVerdict::Quiet
    );
    assert_eq!(
        churn.observe("write", &at("a.py"), ok, cwd),
        ChurnVerdict::Soft { writes: 5 }
    );
    assert_eq!(
        churn.observe("write", &at("a.py"), ok, cwd),
        ChurnVerdict::Hard { writes: 6 }
    );
    assert_eq!(
        churn.observe("write", &at("a.py"), ok, cwd),
        ChurnVerdict::Hard { writes: 7 }
    );

    // `bash` — сброс, даже упавший.
    assert_eq!(
        churn.observe("bash", &json!({"command": "python3 a.py"}), failed, cwd),
        ChurnVerdict::Quiet
    );
    assert_eq!(
        churn.observe("write", &at("a.py"), ok, cwd),
        ChurnVerdict::Quiet
    );
    assert_eq!(
        churn.observe("write", &at("a.py"), ok, cwd),
        ChurnVerdict::Quiet
    );
    // Другой путь — отсчёт заново, и для старого тоже.
    assert_eq!(
        churn.observe("write", &at("b.py"), ok, cwd),
        ChurnVerdict::Quiet
    );
    assert_eq!(
        churn.observe("write", &at("a.py"), ok, cwd),
        ChurnVerdict::Quiet
    );
    // `..` сворачивается лексически.
    assert_eq!(
        churn.observe("write", &at("sub/../a.py"), ok, cwd),
        ChurnVerdict::Quiet
    );
    assert_eq!(
        churn.observe("write", &at("/work/./a.py"), ok, cwd),
        ChurnVerdict::Soft { writes: 3 }
    );

    // 0 — выключено; 1 ведёт себя как 2.
    let mut off = WriteChurnDetector::new(0);
    for _ in 0..10 {
        assert_eq!(
            off.observe("write", &at("a.py"), ok, cwd),
            ChurnVerdict::Quiet
        );
    }
    let mut one = WriteChurnDetector::new(1);
    assert_eq!(
        one.observe("write", &at("a.py"), ok, cwd),
        ChurnVerdict::Quiet
    );
    assert_eq!(
        one.observe("write", &at("a.py"), ok, cwd),
        ChurnVerdict::Soft { writes: 2 }
    );
    assert_eq!(
        one.observe("write", &at("a.py"), ok, cwd),
        ChurnVerdict::Soft { writes: 3 }
    );
    assert_eq!(
        one.observe("write", &at("a.py"), ok, cwd),
        ChurnVerdict::Hard { writes: 4 }
    );
}

#[test]
fn churn_nudge_speaks_to_the_model_and_to_the_human() {
    let cwd = Path::new("/work");
    let input = json!({"path": "/work/tests/test_chat.py", "content": "x"});
    assert_eq!(churn_nudge(ChurnVerdict::Quiet, &input, cwd), None);

    // Модели — путь в её же написании и что делать вместо переписывания.
    let soft = churn_nudge(ChurnVerdict::Soft { writes: 3 }, &input, cwd).unwrap();
    assert!(
        soft.note
            .starts_with("Note: this is write #3 to /work/tests/test_chat.py in a row"),
        "{}",
        soft.note
    );
    assert!(soft.note.contains("run it"), "{}", soft.note);
    assert!(soft.note.contains("read the actual error"), "{}", soft.note);
    // Человеку — путь от cwd.
    assert_eq!(
        soft.message,
        "3-я запись подряд в tests/test_chat.py без запуска между ними — подсказка запустить"
    );

    let hard = churn_nudge(ChurnVerdict::Hard { writes: 6 }, &input, cwd).unwrap();
    assert!(
        hard.note
            .starts_with("Warning: 6 writes to /work/tests/test_chat.py in a row"),
        "{}",
        hard.note
    );
    assert!(hard.note.contains("Change strategy"), "{}", hard.note);
    assert!(hard.note.contains("make the file smaller"), "{}", hard.note);
    assert_eq!(
        hard.message,
        "6-я запись подряд в tests/test_chat.py без запуска между ними — жёсткая подсказка \
         сменить стратегию"
    );

    // Файл вне cwd человеку показывается полным путём.
    let outside = churn_nudge(
        ChurnVerdict::Soft { writes: 3 },
        &json!({"path": "/tmp/x.py"}),
        cwd,
    )
    .unwrap();
    assert!(
        outside.message.contains(" /tmp/x.py "),
        "{}",
        outside.message
    );
}

/// Неизвестный тул не роняет ход: модель получает список доступных — при
/// любой политике. Имени нет в реестре, исполнять нечего, поэтому гейт
/// его не видит: ни вопроса пользователю в `ask_writes`, ни отказа
/// «unclassified» в `read_only` вместо подсказки.
#[tokio::test]
async fn unknown_tool_is_reported_to_the_model() {
    for policy in [
        PermissionPolicy::Yolo,
        PermissionPolicy::AskWrites,
        PermissionPolicy::ReadOnly,
    ] {
        let mut harness = Harness::new(
            vec![
                tools_script("", &[("call_1", "browse", json!({"url": "example.com"}))]),
                text_script("понял"),
            ],
            policy,
            DEFAULT_MAX_TURNS,
        )
        .await;

        let events = harness.turn("сходи в интернет").await;
        assert_eq!(stop_reason(&events), StopReason::Completed, "{policy:?}");
        assert!(
            !tags(&events).contains(&"approval_required".to_string()),
            "{policy:?}: {:?}",
            tags(&events)
        );
        let results = tool_results(&events);
        assert!(results[0].2);
        assert!(
            results[0].1.contains("Unknown tool `browse`"),
            "{policy:?}: {}",
            results[0].1
        );
        harness.finish().await;
    }
}

/// Тул вне всех списков `permission`: создаёт `marker.txt` — по файлу
/// видно, исполнялся ли он.
struct UnclassifiedTool;

#[async_trait]
impl crate::tools::Tool for UnclassifiedTool {
    fn name(&self) -> &str {
        "touch_marker"
    }
    fn description(&self) -> &str {
        "creates marker.txt"
    }
    fn input_schema(&self) -> Value {
        json!({"type": "object", "properties": {}})
    }
    async fn execute(&self, _input: Value, ctx: &ToolCtx) -> crate::tools::ToolOutput {
        match std::fs::write(ctx.resolve("marker.txt"), "ran") {
            Ok(()) => crate::tools::ToolOutput::ok("created marker.txt"),
            Err(error) => crate::tools::ToolOutput::err(error.to_string()),
        }
    }
}

/// Зарегистрированный, но не классифицированный тул заперт по умолчанию:
/// в `ask_writes` — вопрос (пользователь отказал), в `read_only` — отказ
/// «unclassified» без вопроса; в обоих случаях тул не запускался. В
/// `yolo` он исполняется — гейт снят целиком.
#[tokio::test]
async fn registered_unclassified_tool_is_gated_by_default() {
    for policy in [
        PermissionPolicy::AskWrites,
        PermissionPolicy::ReadOnly,
        PermissionPolicy::Yolo,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let provider = MockProvider::new(vec![
            tools_script("", &[("call_1", "touch_marker", json!({}))]),
            text_script("ок"),
        ]);
        let (handle, mut events) = Agent::new(
            provider,
            ToolRegistry::with_defaults(EditStrategy::SearchReplace)
                .with(Box::new(UnclassifiedTool)),
            AgentConfig::new("mock-model")
                .with_policy(policy)
                .with_cwd(dir.path()),
        )
        .with_system_prompt("s")
        .spawn();

        handle.submit(Op::user_input("отметься"));
        let mut seen = Vec::new();
        loop {
            let event = tokio::time::timeout(EVENT_TIMEOUT, events.recv())
                .await
                .expect("таймаут ожидания события")
                .expect("канал событий закрыт");
            if let Event::ApprovalRequired { id, name, .. } = &event {
                assert_eq!(name, "touch_marker");
                handle.submit(Op::deny(id));
            }
            let finished = matches!(event, Event::TurnFinished { .. });
            seen.push(event);
            if finished {
                break;
            }
        }
        handle.shutdown().await;

        let tags = tags(&seen);
        let results = tool_results(&seen);
        let ran = dir.path().join("marker.txt").exists();
        match policy {
            PermissionPolicy::AskWrites => {
                assert!(tags.contains(&"approval_required".to_string()), "{tags:?}");
                assert!(results[0].1.starts_with("Denied by user:"), "{results:?}");
            }
            PermissionPolicy::ReadOnly => {
                assert!(!tags.contains(&"approval_required".to_string()), "{tags:?}");
                assert_eq!(
                    results[0].1,
                    permission::unclassified_denial("touch_marker")
                );
            }
            PermissionPolicy::Yolo => {
                assert!(!results[0].2, "{results:?}");
                assert!(ran, "в yolo тул исполняется");
                continue;
            }
        }
        assert!(results[0].2, "{policy:?}: отказ — ошибка тула");
        assert!(!tags.contains(&"tool_call_started".to_string()), "{tags:?}");
        assert!(!ran, "{policy:?}: тул не должен был запуститься");
    }
}

/// Сообщения, скрытые от модели, не уходят в запрос, но остаются в истории.
#[tokio::test]
async fn agent_invisible_messages_are_filtered_out_of_the_request() {
    let provider = MockProvider::new(vec![text_script("ок")]);
    let dir = tempfile::tempdir().unwrap();
    let (handle, mut events) = Agent::new(
        provider.clone(),
        ToolRegistry::new(),
        AgentConfig::new("mock-model").with_cwd(dir.path()),
    )
    .with_system_prompt("s")
    .spawn();

    handle.submit(Op::user_input("привет"));
    loop {
        let event = tokio::time::timeout(EVENT_TIMEOUT, events.recv())
            .await
            .unwrap()
            .unwrap();
        if matches!(event, Event::TurnFinished { .. }) {
            break;
        }
    }
    handle.shutdown().await;

    let request = provider.requests().pop().unwrap();
    assert_eq!(request.messages, vec![Message::user("привет")]);
    assert!(
        request.tools.is_empty(),
        "реестр пуст — тулов в запросе нет"
    );
}

/// Системный промпт по умолчанию — из [`prompt`], вместе с `AGENTS.md`.
#[tokio::test]
async fn default_system_prompt_includes_project_instructions() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(prompt::AGENTS_MD), "правила проекта").unwrap();

    let agent = Agent::new(
        MockProvider::new(vec![text_script("ок")]),
        ToolRegistry::with_defaults(EditStrategy::SearchReplace),
        AgentConfig::new("mock-model").with_cwd(dir.path()),
    );
    assert!(agent.system_prompt().starts_with("You are mark2"));
    assert!(agent.system_prompt().contains("правила проекта"));
    assert_eq!(agent.config().max_turns, DEFAULT_MAX_TURNS);
    assert_eq!(agent.config().policy, PermissionPolicy::AskWrites);
    assert!(format!("{agent:?}").contains("mock"));
}

/// `self_check = false` убирает правило самопроверки из промпта агента.
#[test]
fn self_check_off_drops_the_rule_from_the_agent_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let agent = |enabled| {
        Agent::new(
            MockProvider::new(vec![text_script("ок")]),
            ToolRegistry::new(),
            AgentConfig::new("mock-model")
                .with_cwd(dir.path())
                .with_self_check(enabled),
        )
    };
    assert!(
        agent(true)
            .system_prompt()
            .contains(prompt::SELF_CHECK_RULE)
    );
    assert_eq!(
        agent(false).system_prompt(),
        prompt::base_prompt_with(dir.path(), false)
    );
}
