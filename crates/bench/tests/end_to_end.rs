//! End-to-end ранера с **фейковым mark2**.
//!
//! Настоящий бенч ходит в модель, поэтому его нельзя гонять в CI. Но всё, что
//! между промптом и вердиктом, — наше: копирование `setup/`, изоляция `$HOME`,
//! аргументы запуска, конфиг ранера с температурой 0 в
//! `$HOME/.config/mark2/config.toml` песочницы, таймаут с убийством
//! процесса, сбор сессии, `verify.sh`, `results.json` и `report.md`. Это и
//! проверяется — на шелл-скрипте, который притворяется агентом: пишет ответ в
//! stdout, строку токенов в stderr, создаёт файл в cwd и кладёт JSONL-сессию в
//! `$HOME/.mark2/sessions/**`.
//!
//! Ни сети, ни настоящих моделей.

use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;

/// Фейковый mark2: разбирает те же флаги, что и настоящий, и оставляет после
/// себя ровно те следы, по которым ранер считает метрики.
const FAKE_MARK2: &str = r#"#!/bin/sh
set -e

# Улика для теста: с чем нас позвали и что видно из cwd прогона.
if [ -n "$FAKE_MARK2_LOG" ]; then
    {
        echo "--- run"
        echo "argv: $*"
        echo "home: $HOME"
        # Конфиг ранера — там, где настоящий mark2 читает доверенный слой.
        echo "config: $(tr '\n' ' ' < "$HOME/.config/mark2/config.toml" 2>/dev/null)"
        echo "task dir: ${MARK2_BENCH_TASK_DIR:-none}"
        echo "project config: $( [ -e .mark2.toml ] && echo present || echo none )"
        echo "path: $PATH"
        echo "python3: $(command -v python3 || echo none)"
        echo "first holds: $(ls -A "${PATH%%:*}" 2>/dev/null | tr '\n' ' ')"
        echo "pip: $(command -v pip || echo none)"
        if [ -n "${FAKE_MARK2_PROBE:-}" ]; then
            echo "python3 says: $(python3 --probe 2>&1)"
        fi
    } >> "$FAKE_MARK2_LOG"
fi

cwd="."
prompt=""
while [ $# -gt 0 ]; do
    case "$1" in
        -C) cwd="$2"; shift 2 ;;
        --base-url|--model|--api-key-env|--policy) shift 2 ;;
        -p|--yolo) shift ;;
        *) prompt="$1"; shift ;;
    esac
done

# Задача-долгожитель: ранер обязан убить нас по таймауту.
case "$prompt" in
    *SLEEP*) sleep 30 ;;
esac

printf 'mark2 works\n' > "$cwd/hello.txt"
printf 'Готово: файл создан.\n'
# Сводка тул-коллов и маркеры контролей — в формате настоящего `-p`; ошибка
# тула та же, что в сессии ниже.
{
    printf '→ write {"path":"hello.txt","content":"mark2 works"}\n'
    printf '✗ edit: missing field `old_string`\n'
    printf '[agent] write_churn: 3-я запись подряд в hello.txt без запуска между ними — подсказка запустить\n'
    printf '[agent] post_edit: exit 1\n'
    printf 'tokens: in 1200 / out 340 · coerced 2\n'
} >&2

sessions="$HOME/.mark2/sessions/2026/08/24"
mkdir -p "$sessions"
cat > "$sessions/1756000000-11111111-2222-3333-4444-555555555555.jsonl" <<'JSONL'
{"ts":"2026-08-24T09:00:00Z","type":"meta","id":"11111111-2222-3333-4444-555555555555","cwd":"/w","model":"fake","provider":"openai_compat"}
{"ts":"2026-08-24T09:00:01Z","type":"turn_started","turn_id":"t1"}
{"ts":"2026-08-24T09:00:02Z","type":"message","message":{"role":"assistant","content":[{"type":"tool_use","id":"c1","name":"write","input":{"path":"hello.txt","content":"mark2 works"}}]}}
{"ts":"2026-08-24T09:00:03Z","type":"message","message":{"role":"tool","content":[{"type":"tool_result","tool_use_id":"c1","content":"ok"}]}}
{"ts":"2026-08-24T09:00:04Z","type":"message","message":{"role":"assistant","content":[{"type":"tool_use","id":"c2","name":"edit","input":{"path":"hello.txt"}}]}}
{"ts":"2026-08-24T09:00:05Z","type":"message","message":{"role":"tool","content":[{"type":"tool_result","tool_use_id":"c2","content":"missing field `old_string`","is_error":true}]}}
{"ts":"2026-08-24T09:00:06Z","type":"message","message":{"role":"assistant","content":[{"type":"text","text":"Готово: файл создан."}]}}
{"ts":"2026-08-24T09:00:07Z","type":"turn_finished","turn_id":"t1","reason":"completed"}
JSONL
"#;

/// Матрица из двух фейковых моделей: проверяем и порядок model-major, и
/// множитель таймаута.
const FAKE_MODELS: &str = r#"
[[models]]
alias = "fake1"
model = "fake-model-1"
base_url = "http://127.0.0.1:1/v1"
timeout_multiplier = 1.0

[[models]]
alias = "fake2"
model = "fake-model-2"
base_url = "http://127.0.0.1:2/v1"
timeout_multiplier = 2.0
"#;

struct Fixture {
    root: TempDir,
    mark2: PathBuf,
    tasks: PathBuf,
    models: PathBuf,
    out: PathBuf,
    log: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        let mark2 = root.path().join("fake-mark2");
        write_executable(&mark2, FAKE_MARK2);

        let models = root.path().join("models.toml");
        std::fs::write(&models, FAKE_MODELS).unwrap();

        Self {
            mark2,
            tasks: root.path().join("tasks"),
            models,
            out: root.path().join("results"),
            log: root.path().join("fake.log"),
            root,
        }
    }

    /// Задача бенча по контракту: prompt.md, setup/, verify.sh, task.toml.
    fn task(&self, name: &str, prompt: &str, task_toml: &str, verify: &str) {
        let dir = self.tasks.join(name);
        std::fs::create_dir_all(dir.join("setup")).unwrap();
        std::fs::write(dir.join("prompt.md"), prompt).unwrap();
        std::fs::write(dir.join("task.toml"), task_toml).unwrap();
        std::fs::write(dir.join("verify.sh"), verify).unwrap();
        std::fs::write(dir.join("setup").join("given.txt"), "исходные данные\n").unwrap();
    }

    /// `uitest/` рядом с `tasks/`, как `bench/uitest` рядом с `bench/tasks`:
    /// фейковый `bootstrap.sh` с телом `body`. Возвращает развёрнутый путь.
    fn uitest(&self, body: &str) -> PathBuf {
        let dir = self.root.path().join("uitest");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("bootstrap.sh"),
            format!("#!/bin/sh\nset -eu\n{body}"),
        )
        .unwrap();
        std::fs::canonicalize(dir).unwrap()
    }

    fn bench(&self, args: &[&str]) -> std::process::Output {
        self.bench_with_paths(
            &[
                "--mark2",
                self.mark2.to_str().unwrap(),
                "--tasks-dir",
                self.tasks.to_str().unwrap(),
                "--models-file",
                self.models.to_str().unwrap(),
                "--out",
                self.out.to_str().unwrap(),
            ],
            args,
        )
    }

    /// Прогон с произвольным набором путей — в том числе относительных.
    /// cwd процесса всегда корень фикстуры, как у смоука cwd = корень репо.
    fn bench_with_paths(&self, paths: &[&str], args: &[&str]) -> std::process::Output {
        self.command(paths, args)
            .output()
            .expect("ранер должен запускаться")
    }

    /// Как [`Self::bench`], но фейк ещё и запускает `python3` из своего PATH.
    fn bench_probing_python(&self, args: &[&str]) -> std::process::Output {
        let paths = [
            "--mark2",
            self.mark2.to_str().unwrap(),
            "--tasks-dir",
            self.tasks.to_str().unwrap(),
            "--models-file",
            self.models.to_str().unwrap(),
            "--out",
            self.out.to_str().unwrap(),
        ];
        self.command(&paths, args)
            .env("FAKE_MARK2_PROBE", "1")
            .output()
            .expect("ранер должен запускаться")
    }

    fn command(&self, paths: &[&str], args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mark2-bench"));
        command
            .args(paths)
            .args(args)
            .current_dir(self.root.path())
            .env("FAKE_MARK2_LOG", &self.log);
        command
    }

    /// Единственная директория прогона внутри `--out`.
    fn run_dir(&self) -> PathBuf {
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(&self.out)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        dirs.sort();
        assert_eq!(dirs.len(), 1, "ожидали одну директорию прогона: {dirs:?}");
        dirs.pop().unwrap()
    }

    fn results(&self) -> serde_json::Value {
        let raw = std::fs::read_to_string(self.run_dir().join("results.json")).unwrap();
        serde_json::from_str(&raw).unwrap()
    }

    fn report(&self) -> String {
        std::fs::read_to_string(self.run_dir().join("report.md")).unwrap()
    }

    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }
}

fn write_executable(path: &Path, content: &str) {
    use std::os::unix::fs::PermissionsExt;

    std::fs::write(path, content).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Полный прогон: две модели × две задачи, одна из которых заведомо проваливается.
#[test]
fn full_run_writes_results_report_and_sessions() {
    let fixture = Fixture::new();
    fixture.task(
        "T01-create-file",
        "Создай hello.txt с содержимым ровно: mark2 works\n",
        "[task]\ntimeout_seconds = 60\nrepeats = 2\ntags = [\"write\"]\n",
        // Проверяем и артефакт, и что setup доехал, и что stdout захвачен.
        "#!/bin/sh\ntest \"$(cat hello.txt)\" = 'mark2 works' || exit 1\ntest -f given.txt || exit 1\ngrep -q 'Готово' \"$MARK2_STDOUT\" || exit 1\n",
    );
    fixture.task(
        "T02-impossible",
        "Сделай невозможное.\n",
        "[task]\ntimeout_seconds = 60\nrepeats = 1\n",
        "#!/bin/sh\ntest -f missing.txt\n",
    );

    let output = fixture.bench(&["--label", "e2e"]);
    assert!(
        output.status.success(),
        "ранер упал: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let results = fixture.results();
    assert_eq!(results["schema_version"], 1);
    assert_eq!(results["label"], "e2e");
    assert!(
        results["run_id"].as_str().unwrap().ends_with("-e2e"),
        "{}",
        results["run_id"]
    );

    let runs = results["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 6, "2 модели × (2 + 1) повторов");

    // Model-major: сперва все задачи первой модели, потом второй.
    let order: Vec<String> = runs
        .iter()
        .map(|run| {
            format!(
                "{}/{}/{}",
                run["model"].as_str().unwrap(),
                run["task"].as_str().unwrap(),
                run["repeat"]
            )
        })
        .collect();
    assert_eq!(
        order,
        [
            "fake1/T01/1",
            "fake1/T01/2",
            "fake1/T02/1",
            "fake2/T01/1",
            "fake2/T01/2",
            "fake2/T02/1",
        ]
    );

    let first = &runs[0];
    assert_eq!(first["pass"], true);
    assert_eq!(first["exit_code"], 0);
    assert_eq!(first["timed_out"], false);
    assert_eq!(first["error"], serde_json::Value::Null);
    assert_eq!(first["tokens"]["input"], 1200);
    assert_eq!(first["tokens"]["output"], 340);
    assert_eq!(first["session"]["assistant_messages"], 3);
    assert_eq!(first["session"]["tool_uses"], 2);
    assert_eq!(first["session"]["tool_errors"], 1);
    assert_eq!(first["session"]["compactions"], 0);
    assert_eq!(first["session"]["stop_reason"], "completed");
    assert_eq!(first["session"]["skipped_lines"], 0);
    // Телеметрия обвязки — из маркеров stderr.
    assert_eq!(
        first["harness"],
        serde_json::json!({
            "nudges_write_churn": 1,
            "nudges_loop_detection": 0,
            "post_edit_failures": 1,
            "coerced": 2,
            "compactions": 0,
            "tool_errors": 1,
        })
    );
    assert!(first["answer_chars"].as_u64().unwrap() > 0);
    assert_eq!(first["verify"]["exit_code"], 0);
    // Таймаут задачи умножается на множитель модели.
    assert_eq!(first["timeout_seconds"], 60.0);
    assert_eq!(runs[3]["timeout_seconds"], 120.0);

    // Провалившаяся задача — это данные, а не сбой бенча.
    let failed = &runs[2];
    assert_eq!(failed["task"], "T02");
    assert_eq!(failed["pass"], false);
    assert_eq!(failed["verify"]["exit_code"], 1);

    // Артефакты на диске: сессия, stdout, stderr — по путям из results.json.
    let run_dir = fixture.run_dir();
    let session_path = first["session_path"].as_str().unwrap();
    assert_eq!(session_path, "sessions/fake1/T01/1.jsonl");
    let session = std::fs::read_to_string(run_dir.join(session_path)).unwrap();
    assert!(session.contains("\"type\":\"turn_finished\""), "{session}");
    let stdout =
        std::fs::read_to_string(run_dir.join(first["stdout_path"].as_str().unwrap())).unwrap();
    assert_eq!(stdout, "Готово: файл создан.\n");
    let stderr =
        std::fs::read_to_string(run_dir.join(first["stderr_path"].as_str().unwrap())).unwrap();
    assert!(stderr.contains("tokens: in 1200 / out 340"), "{stderr}");

    // Конфиг прогона воспроизводим по одному файлу.
    let config = &results["config"];
    assert_eq!(config["repeats_override"], serde_json::Value::Null);
    assert_eq!(config["verify_timeout_seconds"], 30);
    assert_eq!(config["warmup_prompt"], "Reply with exactly: ok");
    assert_eq!(config["tasks"][0]["repeats"], 2);
    assert_eq!(config["tasks"][0]["tags"][0], "write");
    assert!(
        config["tasks"][0]["prompt"]
            .as_str()
            .unwrap()
            .contains("mark2 works")
    );

    // Отчёт: таблица, сводка, аномалии.
    let report = fixture.report();
    assert!(report.contains("| fake1 | 2/2 · "), "{report}");
    assert!(report.contains("0/1 · "), "{report}");
    assert!(report.contains("| fake1 | 2/3 (67%)"), "{report}");
    assert!(report.contains("1200 / 340"), "{report}");
    assert!(report.contains("50% (3/6)"), "tool error rate:\n{report}");
    // Обвязка: у fake1 три прогона с одинаковым stderr.
    assert!(report.contains("## Обвязка"), "{report}");
    assert!(
        report.contains("| fake1 | 3 | 0 | 3 | 6 | 0 | 3 |"),
        "{report}"
    );
    assert!(report.contains("## Аномалии"), "{report}");

    // Прогон mark2: аргументы, изоляция HOME, температура 0, прогрев на модель.
    let log = fixture.log();
    assert!(
        log.contains("argv: -p --yolo --base-url http://127.0.0.1:1/v1 --model fake-model-1 -C "),
        "{log}"
    );
    assert!(log.contains("--model fake-model-2"), "{log}");
    assert!(log.contains("Создай hello.txt"), "{log}");
    assert!(log.contains("config: [agent] temperature = 0.0"), "{log}");
    // В cwd модели конфига ранера нет: проектный слой mark2 — не его место.
    assert!(log.contains("project config: none"), "{log}");
    assert!(!log.contains("project config: present"), "{log}");
    assert!(
        !log.contains(&format!(
            "home: {}",
            std::env::var("HOME").unwrap_or_default()
        )),
        "$HOME обязан быть подменён:\n{log}"
    );
    assert_eq!(
        log.matches("--- run").count(),
        8,
        "6 прогонов + по прогреву на модель:\n{log}"
    );
    assert!(log.contains("Reply with exactly: ok"), "прогрев:\n{log}");
}

/// Фильтры и `--repeats`: гоняем ровно то, что попросили.
#[test]
fn filters_and_repeats_override_narrow_the_matrix() {
    let fixture = Fixture::new();
    fixture.task(
        "T01-create-file",
        "Создай hello.txt\n",
        "[task]\ntimeout_seconds = 60\nrepeats = 3\n",
        "#!/bin/sh\ntest -f hello.txt\n",
    );
    fixture.task(
        "T02-other",
        "Что-нибудь ещё.\n",
        "[task]\ntimeout_seconds = 60\n",
        "#!/bin/sh\nexit 0\n",
    );

    let output = fixture.bench(&[
        "--models",
        "fake2",
        "--tasks",
        "T01",
        "--repeats",
        "1",
        "--no-warmup",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let results = fixture.results();
    let runs = results["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["model"], "fake2");
    assert_eq!(runs[0]["task"], "T01");
    assert_eq!(results["config"]["repeats_override"], 1);
    assert_eq!(results["config"]["models"].as_array().unwrap().len(), 1);
    assert_eq!(results["config"]["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(fixture.log().matches("--- run").count(), 1, "прогрева нет");

    // Прогресс — в stderr по ходу дела.
    let progress = String::from_utf8_lossy(&output.stderr);
    assert!(
        progress.contains("[fake2] T01 run 1/1 … pass"),
        "{progress}"
    );
}

/// Регрессия: относительные пути в флагах (как при `mark2-bench --tasks T01`
/// из корня репозитория с дефолтным `--tasks-dir bench/tasks`).
///
/// `verify.sh` и mark2 запускаются с cwd = tmp-директория прогона, поэтому
/// относительный путь оттуда не резолвится: до фикса verify отдавал exit 127 и
/// `sh: tasks/T01-create-file/verify.sh: No such file or directory`, а решённая
/// задача засчитывалась как провал.
#[test]
fn relative_paths_still_resolve_from_the_run_cwd() {
    let fixture = Fixture::new();
    fixture.task(
        "T01-create-file",
        "Создай hello.txt с содержимым ровно: mark2 works\n",
        "[task]\ntimeout_seconds = 60\nrepeats = 1\n",
        "#!/bin/sh\ntest \"$(cat hello.txt)\" = 'mark2 works' || exit 1\ntest -f given.txt || exit 1\ngrep -q 'Готово' \"$MARK2_STDOUT\" || exit 1\n",
    );

    let output = fixture.bench_with_paths(
        &[
            "--mark2",
            "./fake-mark2",
            "--tasks-dir",
            "tasks",
            "--models-file",
            "models.toml",
            "--out",
            "results",
        ],
        &[
            "--models",
            "fake1",
            "--tasks",
            "T01",
            "--repeats",
            "1",
            "--no-warmup",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let results = fixture.results();
    let run = &results["runs"][0];
    assert_eq!(run["exit_code"], 0);
    assert_eq!(
        run["verify"]["exit_code"], 0,
        "verify не нашёл свой скрипт: {}",
        run["verify"]
    );
    assert_eq!(run["verify"]["stderr"], "");
    assert_eq!(
        run["pass"], true,
        "решённая задача обязана быть pass: {run}"
    );

    // Пути в сырье развёрнуты — results.json читается не только из cwd прогона.
    let config = &results["config"];
    for key in ["mark2", "tasks_dir", "models_file"] {
        let path = config[key].as_str().unwrap();
        assert!(Path::new(path).is_absolute(), "{key} = {path}");
    }
    assert!(
        Path::new(config["tasks"][0]["dir"].as_str().unwrap()).is_absolute(),
        "{}",
        config["tasks"][0]["dir"]
    );

    // Артефакты нашлись по путям из сырья (они относительны run_dir).
    let run_dir = fixture.run_dir();
    for key in ["stdout_path", "stderr_path", "session_path"] {
        let relative = run[key].as_str().unwrap_or_else(|| panic!("{key} пуст"));
        assert!(
            run_dir.join(relative).is_file(),
            "{key} = {relative} не найден в {}",
            run_dir.display()
        );
    }
}

/// Настройки задачи из `task.toml` доезжают до mark2: `policy = "read-only"` —
/// флагом вместо `--yolo`, `context_limit` — секцией модели в конфиге ранера.
/// Задача без них запускается ровно как раньше.
#[test]
fn task_policy_and_context_limit_reach_mark2() {
    let fixture = Fixture::new();
    fixture.task(
        "T01-plain",
        "Создай hello.txt\n",
        "[task]\ntimeout_seconds = 60\nrepeats = 1\n",
        "#!/bin/sh\nexit 0\n",
    );
    fixture.task(
        "T15-small-context",
        "Создай hello.txt\n",
        "[task]\ntimeout_seconds = 60\nrepeats = 1\ncontext_limit = 8192\n",
        "#!/bin/sh\nexit 0\n",
    );
    fixture.task(
        "T16-read-only",
        "Только прочитай given.txt\n",
        "[task]\ntimeout_seconds = 60\nrepeats = 1\npolicy = \"read-only\"\n",
        "#!/bin/sh\nexit 0\n",
    );

    let output = fixture.bench(&["--models", "fake1", "--no-warmup"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    // Лог фейка: по блоку на прогон, в порядке задач (T01, T15, T16).
    let log = fixture.log();
    let runs: Vec<&str> = log.split("--- run").skip(1).collect();
    assert_eq!(runs.len(), 3, "{log}");
    let (plain, small, read_only) = (runs[0], runs[1], runs[2]);

    assert!(plain.contains("argv: -p --yolo --base-url "), "{plain}");
    assert!(
        plain.contains("config: [agent] temperature = 0.0 \n"),
        "конфиг без лимита — как раньше:\n{plain}"
    );

    assert!(small.contains("argv: -p --yolo "), "{small}");
    assert!(
        small.contains(
            "config: [agent] temperature = 0.0  [models.\"fake-model-1\"] context_limit = 8192 \n"
        ),
        "{small}"
    );

    assert!(
        read_only.contains("argv: -p --policy read-only --base-url "),
        "{read_only}"
    );
    assert!(!read_only.contains("--yolo"), "{read_only}");
    assert!(!read_only.contains("context_limit"), "{read_only}");

    // В сырьё уезжают и настройки задачи — прогон воспроизводим по одному файлу.
    let results = fixture.results();
    let tasks = results["config"]["tasks"].as_array().unwrap();
    assert_eq!(tasks[0]["policy"], "yolo");
    assert_eq!(tasks[0]["context_limit"], serde_json::Value::Null);
    assert_eq!(tasks[1]["context_limit"], 8192);
    assert_eq!(tasks[2]["policy"], "read-only");
    assert!(
        results["runs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|run| run["pass"] == true),
        "{results}"
    );

    // Колонка компакций есть в сводке, даже когда их не было.
    let report = fixture.report();
    assert!(report.contains("| компакции |"), "{report}");
}

/// Post-edit сенсор задачи доезжает до `[agent]` конфига ранера в `$HOME`
/// песочницы (не в cwd: проектному `.mark2.toml` mark2 сенсор не даёт), а
/// `--agent-override 'post_edit_command = ""'` его перекрывает (абляция «без
/// сенсора»), не сталкиваясь с ключом задачи; задача без сенсора его не
/// получает. Обе настройки — в `results.json`.
#[test]
fn task_post_edit_check_reaches_mark2_and_the_override_switches_it_off() {
    let fixture = Fixture::new();
    fixture.task(
        "T01-plain",
        "Создай hello.txt\n",
        "[task]\ntimeout_seconds = 60\nrepeats = 1\n",
        "#!/bin/sh\nexit 0\n",
    );
    fixture.task(
        "T04-sensed",
        "Почини stats.py\n",
        "[task]\ntimeout_seconds = 60\nrepeats = 1\npost_edit_command = \"python3 -B test.py\"\n\
         post_edit_timeout_seconds = 20\n",
        "#!/bin/sh\nexit 0\n",
    );

    let output = fixture.bench(&["--models", "fake1", "--no-warmup"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let log = fixture.log();
    let runs: Vec<&str> = log.split("--- run").skip(1).collect();
    assert_eq!(runs.len(), 2, "{log}");
    assert_eq!(logged(runs[0], "config"), "[agent] temperature = 0.0 ");
    assert_eq!(
        logged(runs[1], "config"),
        "[agent] temperature = 0.0 post_edit_command = \"python3 -B test.py\" \
         post_edit_timeout_seconds = 20 "
    );
    for run in &runs {
        assert_eq!(logged(run, "project config"), "none", "{run}");
    }
    let results = fixture.results();
    let tasks = results["config"]["tasks"].as_array().unwrap();
    assert_eq!(tasks[0]["post_edit_command"], serde_json::Value::Null);
    assert_eq!(tasks[1]["post_edit_command"], "python3 -B test.py");
    assert_eq!(tasks[1]["post_edit_timeout_seconds"], 20);
    assert_eq!(
        logged(runs[1], "task dir"),
        tasks[1]["dir"].as_str().unwrap()
    );

    // Абляция: та же матрица с выключенным сенсором.
    std::fs::remove_dir_all(&fixture.out).unwrap();
    std::fs::remove_file(&fixture.log).unwrap();
    let output = fixture.bench(&[
        "--models",
        "fake1",
        "--no-warmup",
        "--agent-override",
        "post_edit_command = \"\"",
    ]);
    assert!(
        output.status.success(),
        "override сенсора — не конфликт с задачей: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let log = fixture.log();
    let runs: Vec<&str> = log.split("--- run").skip(1).collect();
    assert_eq!(runs.len(), 2, "{log}");
    assert_eq!(
        logged(runs[1], "config"),
        "[agent] temperature = 0.0 post_edit_timeout_seconds = 20 post_edit_command = \"\" "
    );
    assert!(!runs[1].contains("test.py"), "{}", runs[1]);
    let results = fixture.results();
    assert_eq!(
        results["config"]["agent_overrides"],
        serde_json::json!(["post_edit_command = \"\""])
    );
    assert!(
        fixture.report().contains("`post_edit_command = \"\"`"),
        "{}",
        fixture.report()
    );
}

/// Абляции `[agent]`-ключей (температура 2026-11-07, сенсор «включить всем»)
/// после переезда конфига ранера в `$HOME` песочницы доезжают как раньше:
/// override перекрывает базовую `temperature = 0.0` строкой на своём месте,
/// сенсор приходит доверенным слоем, cwd модели без `.mark2.toml`.
#[test]
fn agent_overrides_reach_mark2_through_the_sandbox_home_config() {
    let fixture = Fixture::new();
    fixture.task(
        "T01-plain",
        "Создай hello.txt\n",
        "[task]\ntimeout_seconds = 60\nrepeats = 1\nmax_turns = 40\n",
        "#!/bin/sh\nexit 0\n",
    );

    let output = fixture.bench(&[
        "--models",
        "fake1",
        "--no-warmup",
        "--agent-override",
        "temperature = 0.6",
        "--agent-override",
        "post_edit_command = \"python3 -B test.py\"",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let log = fixture.log();
    let runs: Vec<&str> = log.split("--- run").skip(1).collect();
    assert_eq!(runs.len(), 1, "{log}");
    assert_eq!(
        logged(runs[0], "config"),
        "[agent] max_turns = 40 temperature = 0.6 post_edit_command = \"python3 -B test.py\" "
    );
    assert_eq!(logged(runs[0], "project config"), "none");
    assert_eq!(
        fixture.results()["config"]["agent_overrides"],
        serde_json::json!([
            "temperature = 0.6",
            "post_edit_command = \"python3 -B test.py\""
        ])
    );
}

/// Зависший прогон убивается по таймауту и помечается в результатах.
#[test]
fn hanging_run_is_killed_and_reported_as_timeout() {
    let fixture = Fixture::new();
    fixture.task(
        "T09-hang",
        "SLEEP и не отвечай\n",
        "[task]\ntimeout_seconds = 1\nrepeats = 1\n",
        "#!/bin/sh\ntest -f hello.txt\n",
    );

    let output = fixture.bench(&["--models", "fake1", "--no-warmup", "--label", "timeout"]);
    assert!(
        output.status.success(),
        "таймаут задачи не должен ронять бенч: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let results = fixture.results();
    let run = &results["runs"][0];
    assert_eq!(run["timed_out"], true);
    assert_eq!(run["exit_code"], serde_json::Value::Null);
    assert_eq!(run["pass"], false);
    assert_eq!(run["answer_chars"], 0);
    assert_eq!(
        run["session"],
        serde_json::Value::Null,
        "сессии не случилось"
    );
    assert_eq!(run["tokens"], serde_json::Value::Null);
    // stderr прочитан (пустой): счётчики — нули, итоговой строки нет.
    assert_eq!(run["harness"]["tool_errors"], 0);
    assert_eq!(run["harness"]["coerced"], serde_json::Value::Null);
    let wall = run["wall_time_seconds"].as_f64().unwrap();
    assert!(
        (1.0..10.0).contains(&wall),
        "убить должны были почти сразу после бюджета, а не досидеть 30с: {wall}"
    );

    let report = fixture.report();
    assert!(report.contains("таймаут mark2"), "{report}");
    assert!(report.contains("сессия не записана"), "{report}");
    // Пустой ответ убитого прогона — следствие таймаута, отдельной строкой не
    // дублируется: аномалии должны показывать причину, а не её симптомы.
    assert!(!report.contains("пустой ответ"), "{report}");
}

/// Понятные ошибки до старта: нет бинаря, нет задач, опечатка в алиасе.
#[test]
fn setup_errors_are_explicit() {
    let fixture = Fixture::new();
    fixture.task(
        "T01-x",
        "Задача\n",
        "[task]\ntimeout_seconds = 60\n",
        "#!/bin/sh\nexit 0\n",
    );

    let output = Command::new(env!("CARGO_BIN_EXE_mark2-bench"))
        .args(["--mark2", "/nope/mark2"])
        .current_dir(fixture.root.path())
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("cargo build --release"), "{stderr}");

    let output = fixture.bench(&["--models", "fake9"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("fake9"), "{stderr}");
    assert!(stderr.contains("fake1, fake2"), "{stderr}");

    let output = fixture.bench(&["--tasks", "T77"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("T77"), "{stderr}");
    assert!(stderr.contains("T01-x"), "{stderr}");

    // Директория результатов не создаётся, пока не прошли проверки.
    assert!(!fixture.out.exists(), "лишняя директория прогона");
}

/// Фейковый bootstrap: считает вызовы и собирает «venv» с `python3`, который
/// представляется, и с `pip`, которого модель видеть не должна.
const GOOD_BOOTSTRAP: &str = "echo run >> calls.log\nmkdir -p .venv/bin\n\
     printf '#!/bin/sh\\necho \"fake-venv-python $*\"\\n' > .venv/bin/python3\n\
     printf '#!/bin/sh\\n' > .venv/bin/pip\n\
     chmod +x .venv/bin/python3 .venv/bin/pip\n";

/// Значение строки `<key>: …` из блока лога фейка.
fn logged<'a>(run: &'a str, key: &str) -> &'a str {
    run.lines()
        .find_map(|line| line.strip_prefix(&format!("{key}: ")))
        .unwrap_or_else(|| panic!("нет строки {key:?} в блоке:\n{run}"))
}

/// Задача с `uitest_env`: окружение собирается один раз до первой модели, а
/// mark2 видит первым в PATH директорию песочницы ровно с одним `python3`,
/// который запускает интерпретатор venv — тот же, что у verify; `pip` venv
/// модели не виден. Прогрев и задачи без поля получают PATH ранера как есть.
#[test]
fn uitest_task_runs_mark2_with_only_the_venv_python_first_on_path() {
    let fixture = Fixture::new();
    let uitest = fixture.uitest(GOOD_BOOTSTRAP);
    fixture.task(
        "T01-plain",
        "Создай hello.txt\n",
        "[task]\ntimeout_seconds = 60\nrepeats = 1\n",
        "#!/bin/sh\nexit 0\n",
    );
    fixture.task(
        "T17-chat",
        "Собери чат\n",
        "[task]\ntimeout_seconds = 60\nrepeats = 2\nuitest_env = true\n",
        "#!/bin/sh\nexit 0\n",
    );

    // С прогревом: он тоже не должен получить чужой PATH.
    let output = fixture.bench_probing_python(&["--models", "fake1"]);
    let progress = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{progress}");
    assert!(progress.contains("uitest: готовлю окружение"), "{progress}");
    assert_eq!(
        std::fs::read_to_string(uitest.join("calls.log")).unwrap(),
        "run\n",
        "bootstrap — один раз на бенч, а не на прогон"
    );

    let runner_path = std::env::var("PATH").unwrap();
    let uitest_text = uitest.display().to_string();
    let log = fixture.log();
    let runs: Vec<&str> = log.split("--- run").skip(1).collect();
    assert_eq!(runs.len(), 4, "прогрев + T01 + T17 ×2:\n{log}");
    let (warmup, plain, chat) = (runs[0], runs[1], &runs[2..]);

    assert!(warmup.contains("Reply with exactly: ok"), "{warmup}");
    for untouched in [warmup, plain] {
        assert_eq!(logged(untouched, "path"), runner_path, "{untouched}");
        assert!(!untouched.contains(&uitest_text), "{untouched}");
        assert!(!untouched.contains("fake-venv-python"), "{untouched}");
    }

    let mut shims = Vec::new();
    for run in chat {
        assert!(run.contains("Собери чат"), "{run}");
        let (first, rest) = logged(run, "path").split_once(':').unwrap();
        assert_eq!(rest, runner_path, "остальное — PATH ранера:\n{run}");
        assert!(first.ends_with("/python-bin"), "{run}");
        assert!(
            !first.starts_with(&uitest_text),
            "в PATH не сам venv/bin:\n{run}"
        );
        assert_eq!(
            logged(run, "first holds"),
            "python3 ",
            "только python3:\n{run}"
        );
        assert_eq!(logged(run, "python3"), format!("{first}/python3"), "{run}");
        assert_eq!(
            logged(run, "python3 says"),
            "fake-venv-python --probe",
            "python3 модели — интерпретатор venv:\n{run}"
        );
        assert!(
            !logged(run, "pip").contains(&uitest_text),
            "pip venv виден:\n{run}"
        );
        shims.push(first.to_string());
    }
    // У каждого прогона своя директория, и она уходит вместе с песочницей.
    assert_ne!(shims[0], shims[1]);
    for shim in &shims {
        assert!(!Path::new(shim).exists(), "{shim} пережил прогон");
    }

    // В сырьё уезжает и это: прогон воспроизводим по одному файлу.
    let results = fixture.results();
    let tasks = results["config"]["tasks"].as_array().unwrap();
    assert_eq!(tasks[0]["uitest_env"], false);
    assert_eq!(tasks[1]["uitest_env"], true);
    assert!(
        results["runs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|run| run["pass"] == true && run["error"].is_null()),
        "{results}"
    );
}

/// Сломанный bootstrap останавливает бенч до прогрева: внятная ошибка с
/// причиной и командой, ни одного запуска mark2, нет директории прогона.
#[test]
fn broken_uitest_bootstrap_stops_the_bench_before_any_model_runs() {
    let fixture = Fixture::new();
    fixture.uitest("echo 'ERROR: pip: network is unreachable' >&2\nexit 1\n");
    fixture.task(
        "T01-plain",
        "Создай hello.txt\n",
        "[task]\ntimeout_seconds = 60\n",
        "#!/bin/sh\nexit 0\n",
    );
    fixture.task(
        "T17-chat",
        "Собери чат\n",
        "[task]\ntimeout_seconds = 1800\nuitest_env = true\n",
        "#!/bin/sh\nexit 0\n",
    );

    let output = fixture.bench(&["--models", "fake1"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    for needle in [
        "T17-chat",
        "uitest_env",
        "окружение uitest не готово",
        "network is unreachable",
        "bootstrap.sh --force",
    ] {
        assert!(stderr.contains(needle), "нет {needle:?}:\n{stderr}");
    }
    assert_eq!(fixture.log(), "", "mark2 не должен был запускаться");
    assert!(!fixture.out.exists(), "лишняя директория прогона");
}

#[test]
fn resumes_matrix_after_sigkill_without_rerunning_saved_verdicts() {
    use std::os::unix::process::ExitStatusExt;

    use mark2_bench::results::Results;

    let mut fixture = Fixture::new();
    // Второй повтор даёт FAIL, третий будет прерван.
    for (name, verify) in [
        (
            "T01-first",
            "#!/bin/sh\ncase \"$MARK2_STDOUT\" in */2.stdout.txt) exit 1;; esac\n",
        ),
        ("T02-second", "#!/bin/sh\nexit 0\n"),
    ] {
        fixture.task(name, name, "[task]\ntimeout_seconds = 10\n", verify);
    }
    write_executable(
        &fixture.mark2,
        r#"#!/bin/sh
set -eu
echo run >> "$FAKE_MARK2_LOG"
if [ -n "${INTERRUPT_BENCH:-}" ] && [ "$(wc -l < "$FAKE_MARK2_LOG")" -eq 3 ]; then
    kill -KILL "$PPID"
    exit 0
fi
echo answer
"#,
    );

    let args = ["--models", "fake1", "--no-warmup", "--repeats", "3"];
    let control_dir = fixture.root.path().join("control");
    let out = std::mem::replace(&mut fixture.out, control_dir);
    let control = fixture.bench(&args);
    assert!(control.status.success(), "{control:?}");
    let control_run = fixture.run_dir();
    fixture.out = out;
    let control_results: Results =
        serde_json::from_slice(&std::fs::read(control_run.join("results.json")).unwrap()).unwrap();
    let control_report = std::fs::read_to_string(control_run.join("report.md")).unwrap();
    std::fs::write(&fixture.log, "").unwrap();

    let interrupted = fixture
        .command(
            &[
                "--mark2",
                fixture.mark2.to_str().unwrap(),
                "--tasks-dir",
                fixture.tasks.to_str().unwrap(),
                "--models-file",
                fixture.models.to_str().unwrap(),
                "--out",
                fixture.out.to_str().unwrap(),
            ],
            &args,
        )
        .env("INTERRUPT_BENCH", "1")
        .output()
        .unwrap();
    assert_eq!(interrupted.status.signal(), Some(9), "{interrupted:?}");
    assert_eq!(fixture.log().lines().count(), 3);
    let dir = fixture.run_dir();
    let checkpoint: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("checkpoint.json")).unwrap()).unwrap();
    let saved: Results = serde_json::from_value(checkpoint["results"].clone()).unwrap();
    assert_eq!(saved.runs.len(), 2);
    assert!(saved.runs[0].pass);
    assert!(!saved.runs[1].pass);
    assert!(!dir.join("results.json").exists());
    let interrupted_log = dir.join("logs/fake1/T01/3.stdout.txt");
    assert!(interrupted_log.is_file());

    let resume = ["--resume", dir.to_str().unwrap()];
    let wrong_matrix = fixture.bench(
        &[
            &["--models", "fake1", "--no-warmup", "--repeats", "2"],
            resume.as_slice(),
        ]
        .concat(),
    );
    assert!(!wrong_matrix.status.success());
    assert_eq!(fixture.log().lines().count(), 3);

    let output = fixture.bench(&[args.as_slice(), resume.as_slice()].concat());
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fixture.log().lines().count(), 7);
    let resumed: Results = serde_json::from_value(fixture.results()).unwrap();
    assert_eq!(resumed.started_at, saved.started_at);
    assert_eq!(&resumed.runs[..2], &saved.runs);
    assert_ne!(
        resumed.runs[2].stdout_path.as_deref(),
        Some("logs/fake1/T01/3.stdout.txt")
    );
    let verdicts = |results: &Results| {
        results
            .runs
            .iter()
            .map(|run| (run.model.clone(), run.task.clone(), run.repeat, run.pass))
            .collect::<Vec<_>>()
    };
    assert_eq!(resumed.runs.len(), 6);
    assert_eq!(verdicts(&resumed), verdicts(&control_results));
    let report = fixture.report();
    for summary in [&report, &control_report] {
        assert!(summary.contains("Всего: 5/6 (83%)"), "{summary}");
    }

    let output = fixture.bench(&[args.as_slice(), resume.as_slice()].concat());
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fixture.log().lines().count(), 7);
}
