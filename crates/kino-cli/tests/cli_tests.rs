//! Comprehensive tests for `kino-cli`:
//! - `verb_parser` (all 10 verbs, key=value, dot-nested keys, JSON, @file, stdin, positionals, --flag refusals)
//! - `format` (`cli_text()`, `final_next_line()`, `outputs_differ_with()`, `exit_code_for()`, `--json`, stderr `next:`)
//! - `setup` (`--dry-run`, tempdir fake HOME writes, preserving unrelated keys, idempotency, blocked guards, `--uninstall`)
//! - `doctor` (stub binaries, pass/warn/fail table, plain-English fix commands, runtime.json, configured clients)
//! - `watch` (SSE chunk parsing, NoteBatcher, `.events.jsonl` live tailing, `watch pending`)
//! - End-to-end standalone `AgentService` dispatch and live `runtime.json` HTTP routing.

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use kino_agent::setup::{
    SetupClient, SetupOptions, ShippedSkill, SingleClient, StepKind, StepStatus, execute_setup,
    plan_setup,
};
use kino_agent::{AgentService, ServiceConfig, ToolResponse, ToolVerb};
use kino_cli::client::{
    LiveConnection, build_caller_context, call_live_server, dispatch_in_process, dispatch_verb,
    parse_http_tool_response, resolve_live_connection,
};
use kino_cli::doctor::{CheckStatus, DoctorConfig, format_doctor_report, run_doctor};
use kino_cli::format::{
    FormatOptions, cli_text, exit_code_for, final_next_line, format_tool_response,
    outputs_differ_with,
};
use kino_cli::run_argv;
use kino_cli::verb_parser::{
    UsageError, guess_note, is_kino_import_id, parse_command, parse_command_with_stdin, verb_help,
};
use kino_cli::watch::{
    NoteBatcher, WatchOptions, batch_line, check_pending_notes, format_activity_line, note_text,
    parse_sse_buffer, tail_events_jsonl,
};
use kino_store::{
    AgentStateStore, CurrentProjectStore, RUNTIME_VERSION, RuntimeInfo, write_runtime_file,
};
use serde_json::{Value, json};
use tokio::sync::watch;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory that cleans itself up on drop.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "kino-cli-test-{prefix}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self { path: dir }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn s(slice: &[&str]) -> Vec<String> {
    slice.iter().map(|v| (*v).to_string()).collect()
}

fn make_fake_skill_source(root: &Path) -> PathBuf {
    let dir = root.join("skills").join("kino");
    fs::create_dir_all(dir.join("references")).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        "---\nname: kino\ndescription: test skill\n---\n# kino\n",
    )
    .unwrap();
    fs::write(dir.join("references").join("edits.md"), "# edits\n").unwrap();
    let launch_video = dir.with_file_name("launch-video");
    fs::create_dir_all(&launch_video).unwrap();
    fs::write(
        launch_video.join("SKILL.md"),
        "---\nname: launch-video\ndescription: made with kino\n---\n",
    )
    .unwrap();
    dir
}

#[cfg(unix)]
fn write_executable(path: &Path, script: &str) {
    fs::write(path, script).unwrap();
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).unwrap();
}

// ---------------------------------------------------------------------------
// 1. verb_parser tests
// ---------------------------------------------------------------------------

#[test]
fn verb_parser_basic_key_value_positionals_and_json() {
    let parsed = parse_command(&s(&["status"])).unwrap();
    assert_eq!(parsed.verb, ToolVerb::Status);
    assert_eq!(parsed.input, json!({}));
    assert!(!parsed.options.json);
    assert!(!parsed.options.you);

    let parsed = parse_command(&s(&["status", "--project=demo"])).unwrap();
    assert_eq!(parsed.input, json!({ "project": "demo" }));
    assert_eq!(parsed.options.project.as_deref(), Some("demo"));

    let parsed = parse_command(&s(&["check", "s2", "--json"])).unwrap();
    assert_eq!(parsed.verb, ToolVerb::Check);
    assert_eq!(parsed.input, json!({ "scene": "s2" }));
    assert!(parsed.options.json);

    let parsed = parse_command(&s(&["look", "sheet", "s2"])).unwrap();
    assert_eq!(parsed.input, json!({ "mode": "sheet", "scene": "s2" }));

    let parsed = parse_command(&s(&["look", "frame", "t=2.5", "width=320"])).unwrap();
    assert_eq!(
        parsed.input,
        json!({ "mode": "frame", "t": 2.5, "width": 320 })
    );

    let parsed = parse_command(&s(&["look", "try", "T1", "B", "t=1.5"])).unwrap();
    assert_eq!(
        parsed.input,
        json!({ "mode": "try", "round": "T1", "option": "B", "t": 1.5 })
    );

    let parsed = parse_command(&s(&["look", r#"{"mode":"zoom","layer":"logo"}"#])).unwrap();
    assert_eq!(parsed.input, json!({ "mode": "zoom", "layer": "logo" }));

    let parsed = parse_command(&s(&[
        "inspect",
        "title",
        "text[fontSize>40]",
        "*[name~=title]",
    ]))
    .unwrap();
    assert_eq!(
        parsed.input,
        json!({ "targets": ["title", "text[fontSize>40]", "*[name~=title]"] })
    );

    let parsed = parse_command(&s(&["library", "op", "add_animation"])).unwrap();
    assert_eq!(
        parsed.input,
        json!({ "topic": "op", "name": "add_animation" })
    );

    let parsed = parse_command(&s(&["history", "revert", "T3"])).unwrap();
    assert_eq!(parsed.input, json!({ "action": "revert", "turn": "T3" }));

    let parsed = parse_command(&s(&["history", "restore", "4"])).unwrap();
    assert_eq!(parsed.input, json!({ "action": "restore", "rev": 4 }));

    let parsed =
        parse_command(&s(&["notes", "add", "Make the logo bigger", "layer=logo"])).unwrap();
    assert_eq!(
        parsed.input,
        json!({ "action": "add", "text": "Make the logo bigger", "layer": "logo" })
    );

    let parsed = parse_command(&s(&["notes", "reply", "N2", "Done,", "it", "is", "red"])).unwrap();
    assert_eq!(
        parsed.input,
        json!({ "action": "reply", "id": "N2", "text": "Done, it is red" })
    );

    let parsed = parse_command(&s(&["notes", "resolve", "N2"])).unwrap();
    assert_eq!(parsed.input, json!({ "action": "resolve", "id": "N2" }));

    let parsed = parse_command(&s(&[
        "notes",
        "set_plan",
        "Draft the scene",
        "Polish timing",
    ]))
    .unwrap();
    assert_eq!(
        parsed.input,
        json!({ "action": "set_plan", "steps": ["Draft the scene", "Polish timing"] })
    );

    let parsed = parse_command(&s(&[
        "notes",
        "set_plan",
        "steps=Draft",
        "the",
        "logo,",
        "Polish",
        "timing",
    ]))
    .unwrap();
    assert_eq!(
        parsed.input,
        json!({ "action": "set_plan", "steps": ["Draft the logo", "Polish timing"] })
    );

    // Numeric-looking note text stays string.
    assert_eq!(
        parse_command(&s(&["notes", "add", "1.50"])).unwrap().input,
        json!({ "action": "add", "text": "1.50" })
    );
    assert_eq!(
        parse_command(&s(&["notes", "add", "null"])).unwrap().input,
        json!({ "action": "add", "text": "null" })
    );

    // check rules union: comma list vs boolean true.
    assert_eq!(
        parse_command(&s(&["check", "rules=contrast,overlap"]))
            .unwrap()
            .input,
        json!({ "rules": ["contrast", "overlap"] })
    );
    assert_eq!(
        parse_command(&s(&["check", "rules=true"])).unwrap().input,
        json!({ "rules": true })
    );
}

#[test]
fn verb_parser_dot_nested_keys_at_file_and_stdin() {
    // Dot-nested keys build nested JSON objects.
    let parsed = parse_command(&s(&[
        "render",
        "start",
        "options.fps=60",
        "options.codec=h264",
        "options.audio.loudness=-14",
    ]))
    .unwrap();
    assert_eq!(
        parsed.input,
        json!({
            "action": "start",
            "options": {
                "fps": 60,
                "codec": "h264",
                "audio": { "loudness": -14 }
            }
        })
    );

    // Inline ops, file path, @file, and stdin `-` for edit.
    let ops = json!([{"op": "update_layer", "layer": "title", "properties": {"fill": "#ff5500"}}]);
    let ops_str = ops.to_string();

    let inline = parse_command(&s(&["edit", &ops_str, "--project", "demo"])).unwrap();
    assert_eq!(inline.input, json!({ "project": "demo", "ops": ops }));

    let from_stdin = parse_command_with_stdin(&s(&["edit", "-"]), Some(&ops_str)).unwrap();
    assert_eq!(from_stdin.input, json!({ "ops": ops }));

    let tmp = TempDir::new("parser-files");
    let ops_file = tmp.path().join("ops.json");
    fs::write(&ops_file, &ops_str).unwrap();

    let from_file = parse_command(&s(&["edit", ops_file.to_str().unwrap()])).unwrap();
    assert_eq!(from_file.input, json!({ "ops": ops }));

    let at_file_arg = format!("@{}", ops_file.display());
    let from_at_file = parse_command(&s(&["edit", &at_file_arg])).unwrap();
    assert_eq!(from_at_file.input, json!({ "ops": ops }));

    // @file JSON object for non-edit verbs.
    let look_file = tmp.path().join("look.json");
    fs::write(&look_file, r#"{"mode":"zoom","layer":"hero","width":640}"#).unwrap();
    let at_look = format!("@{}", look_file.display());
    let parsed_look = parse_command(&s(&["look", &at_look])).unwrap();
    assert_eq!(
        parsed_look.input,
        json!({ "mode": "zoom", "layer": "hero", "width": 640 })
    );

    // @- stdin object for non-edit verbs.
    let from_at_stdin =
        parse_command_with_stdin(&s(&["look", "@-"]), Some(r#"{"mode":"frame","t":3.25}"#))
            .unwrap();
    assert_eq!(from_at_stdin.input, json!({ "mode": "frame", "t": 3.25 }));
}

#[test]
fn verb_parser_project_import_record_and_global_options() {
    assert!(is_kino_import_id("yt:abc123"));
    assert!(is_kino_import_id("sfx:swish-3"));
    assert!(is_kino_import_id("music:calm-1"));
    assert!(is_kino_import_id("openverse:99"));
    assert!(is_kino_import_id("clip:abc"));
    assert!(is_kino_import_id("F1"));
    assert!(is_kino_import_id("F1.15"));
    assert!(!is_kino_import_id("logo.png"));

    let p = parse_command(&s(&["project", "import", "source=yt:abc123"])).unwrap();
    assert_eq!(p.input, json!({ "action": "import", "file": "yt:abc123" }));

    let p = parse_command(&s(&["project", "import", "file=F1.15"])).unwrap();
    assert_eq!(p.input, json!({ "action": "import", "file": "F1.15" }));

    let p = parse_command(&s(&[
        "project",
        "record",
        "start",
        r#"target={"app":"Notes"}"#,
        "maxSeconds=60",
    ]))
    .unwrap();
    assert_eq!(
        p.input,
        json!({
            "action": "record",
            "options": {
                "target": { "app": "Notes" },
                "maxSeconds": 60,
                "step": "start"
            }
        })
    );

    let p = parse_command(&s(&["project", "record", "mark", "Open", "the", "menu"])).unwrap();
    assert_eq!(
        p.input,
        json!({
            "action": "record",
            "options": { "step": "mark", "label": "Open the menu" }
        })
    );

    // Global options work before or after the verb, including --data-dir.
    let tmp = TempDir::new("global-opt");
    let dir_str = tmp.path().to_str().unwrap();
    let p = parse_command(&s(&[
        "--data-dir",
        dir_str,
        "--project",
        "demo",
        "--you",
        "notes",
        "add",
        "Slower",
        "--json",
    ]))
    .unwrap();
    assert_eq!(p.options.data_dir.as_deref(), Some(tmp.path()));
    assert_eq!(p.options.project.as_deref(), Some("demo"));
    assert!(p.options.you);
    assert!(p.options.json);
    assert_eq!(
        p.input,
        json!({ "project": "demo", "action": "add", "text": "Slower" })
    );

    // Missing --project or --data-dir id is refused with UsageError.
    for bad in [
        vec!["status", "--project"],
        vec!["--project=", "status"],
        vec!["status", "--project", "--json"],
        vec!["status", "--data-dir"],
        vec!["--data-dir=", "status"],
        vec!["status", "--data-dir /tmp/one-word"],
    ] {
        assert!(
            parse_command(&s(&bad)).is_err(),
            "expected UsageError for {:?}",
            bad
        );
    }
}

#[test]
fn verb_parser_flag_refusals_and_exact_rewrite_hints() {
    let exact_cases: &[(&[&str], &str)] = &[
        (
            &["look", "frame", "--at", "1.5"],
            r#"Unknown option "--at". kino takes fields as key=value: kino look frame t=1.5 (kino help)"#,
        ),
        (
            &["look", "frame", "--time", "3"],
            r#"Unknown option "--time". kino takes fields as key=value: kino look frame t=3 (kino help)"#,
        ),
        (
            &["look", "frame", "--time=3"],
            r#"Unknown option "--time". kino takes fields as key=value: kino look frame t=3 (kino help)"#,
        ),
        (
            &["look", "frame", "-t", "3"],
            r#"Unknown option "-t". kino takes fields as key=value: kino look frame t=3 (kino help)"#,
        ),
        (
            &["render", "start", "--quality", "final"],
            r#"Unknown option "--quality". kino takes fields as key=value: kino render start quality=final (kino help)"#,
        ),
        (
            &["edit", "--dry-run", "ops.json"],
            r#"Unknown option "--dry-run". kino takes fields as key=value: kino edit dry_run=true ops.json (kino help)"#,
        ),
        (
            &["edit", "--dry", "ops.json"],
            r#"Unknown option "--dry". kino takes fields as key=value: kino edit dry_run=true ops.json (kino help)"#,
        ),
        (
            &["render", "start", "--motion-blur"],
            r#"Unknown option "--motion-blur". kino takes fields as key=value: kino render start motionBlur=<value> (kino help)"#,
        ),
        (
            &["render", "start", "--wait"],
            r#"Unknown option "--wait". kino takes fields as key=value: kino render start wait=true (kino help)"#,
        ),
        (
            &["look", "frame", "--layers", "logo"],
            r#"Unknown option "--layers". kino takes fields as key=value: kino look frame layer=logo (kino help)"#,
        ),
        (
            &["look", "--mode", "--layer", "logo"],
            r#"Unknown options "--mode", "--layer". kino takes fields as key=value: kino look mode=<value> layer=logo (kino help)"#,
        ),
        (
            &["look", "frame", "--you=true"],
            r#"Unknown option "--you=true" (--you takes no value). kino takes fields as key=value: kino look frame --you (kino help)"#,
        ),
        (
            &["look", "frame", "--"],
            r#"Unknown option "--" (not needed). kino takes fields as key=value: kino look frame (kino help)"#,
        ),
        (
            &["history", "--limit", "5"],
            r#"Unknown option "--limit". kino takes fields as key=value, and the fields of history are action, turn and rev. (kino help)"#,
        ),
        (
            &["inspect", "-logo"],
            r#"Unknown option "-logo". kino takes fields as key=value, and the fields of inspect are targets and fields. (kino help)"#,
        ),
        (
            &["inspect", "title", "--fields", "name,width"],
            r#"Unknown option "--fields". kino takes fields as key=value: kino inspect title 'fields=["name","width"]' (kino help)"#,
        ),
        (
            &["inspect", "title", "--fields", "name", "--fields", "width"],
            r#"Unknown options "--fields", "--fields". kino takes fields as key=value: kino inspect title 'fields=["name","width"]' (kino help)"#,
        ),
        (
            &["inspect", "--fields", "x,", "tagline"],
            r#"Unknown option "--fields". kino takes fields as key=value: kino inspect 'fields=["x"]' tagline (kino help)"#,
        ),
        (
            &["inspect", "--fields", "x,", "shadow"],
            r#"Unknown option "--fields". kino takes fields as key=value: kino inspect 'fields=["x"]' shadow (kino help)"#,
        ),
        (
            &["notes", "add", "Make it big", "--layer", "logo"],
            r#"Unknown option "--layer". kino takes fields as key=value: kino notes add 'Make it big' layer=logo (kino help)"#,
        ),
        (
            &["notes", "reply", "N1", "Thanks", "--resolve"],
            r#"Unknown option "--resolve". resolve is a notes action, the word after notes: kino notes resolve <id> [text] (kino help)"#,
        ),
    ];

    for (argv, expected_msg) in exact_cases {
        let err =
            parse_command(&s(argv)).expect_err(&format!("expected UsageError for {:?}", argv));
        assert_eq!(
            err,
            UsageError((*expected_msg).to_string()),
            "argv={:?}",
            argv
        );
    }

    // Dash words inside note text are preserved, not refused.
    assert_eq!(
        parse_command(&s(&["notes", "add", "Make", "the", "text", "-bold"]))
            .unwrap()
            .input,
        json!({ "action": "add", "text": "Make the text -bold" })
    );
    assert_eq!(
        parse_command(&s(&["notes", "action=add", "Make", "it", "--big"]))
            .unwrap()
            .input,
        json!({ "action": "add", "text": "Make it --big" })
    );
}

#[test]
fn verb_parser_inspect_comma_list_and_guesses() {
    let parsed = parse_command(&s(&["inspect", "fields=x,", "tagline"])).unwrap();
    assert_eq!(
        parsed.input,
        json!({ "targets": ["tagline"], "fields": "x" })
    );

    let parsed = parse_command(&s(&["inspect", "fields=x,", "shadow"])).unwrap();
    assert_eq!(
        parsed.input,
        json!({ "targets": ["shadow"], "fields": "x" })
    );
    assert_eq!(parsed.guesses.len(), 1);
    assert!(parsed.guesses[0].target);

    let parsed = parse_command(&s(&["inspect", "box", "fields=x,", "widht"])).unwrap();
    assert_eq!(
        parsed.input,
        json!({ "targets": ["box", "widht"], "fields": "x" })
    );
    let note = guess_note(&parsed.guesses);
    assert!(note.contains("\"widht\""), "note={note}");
    assert!(note.contains("width is one"), "note={note}");

    // Repeated list fields merge cleanly.
    let parsed =
        parse_command(&s(&["inspect", "tag", "fields=name", "fields=width,name"])).unwrap();
    assert_eq!(
        parsed.input,
        json!({ "targets": ["tag"], "fields": ["name", "width"] })
    );
}

// ---------------------------------------------------------------------------
// 2. format.rs (`cli_text`, `final_next_line`, `outputs_differ`, `exit_code_for`)
// ---------------------------------------------------------------------------

#[test]
fn format_cli_text_next_line_and_stderr_duplication() {
    assert_eq!(
        final_next_line("rev 3\nnext: look {\"mode\":\"review\"}").as_deref(),
        Some("next: look {\"mode\":\"review\"}")
    );
    assert_eq!(
        final_next_line(r#"{"ok":true,"next":"status {}"}"#).as_deref(),
        Some("next: status {}")
    );
    assert_eq!(final_next_line("no call here"), None);

    assert!(outputs_differ_with(|fd| Some((1, fd as u64))));
    assert!(!outputs_differ_with(|_| Some((1, 5))));
    assert!(!outputs_differ_with(|_| None));

    let look = "sheet s1: 1=0s\nimage /tmp/a.png\nimage /tmp/b.png\nnext: check {\"fix\":\"auto\"}";
    let piped = cli_text(look, false);
    let piped_lines: Vec<&str> = piped.lines().collect();
    assert_eq!(piped_lines[1], "next: check {\"fix\":\"auto\"}");
    assert_eq!(
        piped_lines[4],
        "Read all 2 images above in one message (parallel Read calls), not one per turn."
    );

    // TTY skips duplicating next: at the top, but still keeps the parallel image note.
    let tty = cli_text(look, true);
    assert!(!tty.lines().nth(1).unwrap().starts_with("next: "));
    assert!(tty.contains("Read all 2 images above in one message"));

    // Long next line (> 300 chars) prints short placeholder on line 2.
    let long_next = format!("a\nb\nc\nd\nnext: edit {}", "x".repeat(400));
    let long_out = cli_text(&long_next, false);
    assert_eq!(
        long_out.lines().nth(1).unwrap(),
        "next: edit (the exact call is on the last line)"
    );

    // JSON text is left untouched.
    assert_eq!(
        cli_text(r#"{"ok":true,"next":"status {}"}"#, false),
        r#"{"ok":true,"next":"status {}"}"#
    );

    // format_tool_response duplicates next: to stderr when outputs_differ is true and strips image data in --json.
    // Use 4+ lines so `next:` is past line 3 and gets duplicated onto line 2 for piped output.
    let reply = ToolResponse::ok(
        json!({
            "images": [{"path": "/tmp/a.png", "data": "BASE64BLOB"}]
        }),
        "sheet s1\nframe 0s\nframe 1s\nimage /tmp/a.png",
    )
    .with_next("check {\"fix\":\"auto\"}");

    let text_fmt = format_tool_response(
        ToolVerb::Look,
        &json!({}),
        &reply,
        FormatOptions {
            json: false,
            compact_json: false,
            tty: false,
            outputs_differ: true,
        },
        &[],
    );
    assert_eq!(text_fmt.exit_code, 0);
    assert_eq!(text_fmt.stderr, "next: check {\"fix\":\"auto\"}");
    assert!(text_fmt.stdout.starts_with("sheet s1\nnext: check"));

    let json_fmt = format_tool_response(
        ToolVerb::Look,
        &json!({}),
        &reply,
        FormatOptions {
            json: true,
            compact_json: false,
            tty: false,
            outputs_differ: false,
        },
        &[],
    );
    let parsed_json: Value = serde_json::from_str(&json_fmt.stdout).unwrap();
    assert_eq!(parsed_json["ok"], true);
    assert_eq!(parsed_json["data"]["images"][0]["path"], "/tmp/a.png");
    assert!(parsed_json["data"]["images"][0].get("data").is_none());

    // Exit codes for render failed/canceled and held/waiting writes.
    let canceled = ToolResponse::ok(json!({ "job": "R1", "status": "canceled" }), "R1 canceled");
    assert_eq!(
        exit_code_for(ToolVerb::Render, &json!({ "action": "wait" }), &canceled),
        1
    );
    assert_eq!(
        exit_code_for(ToolVerb::Render, &json!({ "action": "cancel" }), &canceled),
        0
    );
    let held = ToolResponse::ok(json!({ "held": true }), "held");
    assert_eq!(exit_code_for(ToolVerb::Edit, &json!({}), &held), 1);
    let waiting_stop = ToolResponse::ok(
        json!({ "waiting": "C1", "next": "notes answer" }),
        "waiting",
    );
    assert_eq!(exit_code_for(ToolVerb::Edit, &json!({}), &waiting_stop), 1);
}

// ---------------------------------------------------------------------------
// 3. setup.rs tests (strictly inside tempdir fake HOME)
// ---------------------------------------------------------------------------

#[test]
fn setup_dry_run_real_write_preserve_keys_idempotent_and_uninstall() {
    let tmp = TempDir::new("setup-home");
    let fake_home = tmp.path().join("home");
    fs::create_dir_all(&fake_home).unwrap();
    let skill_src = make_fake_skill_source(tmp.path());
    let fake_bin = tmp.path().join("kino");

    // Pre-populate unrelated settings in Claude, Codex, and Agy configs to ensure they are preserved.
    let claude_cfg = fake_home.join(".claude.json");
    fs::write(
        &claude_cfg,
        r#"{
  "theme": "dark",
  "mcpServers": {
    "other": { "command": "/usr/local/bin/other", "args": [] }
  }
}
"#,
    )
    .unwrap();

    let codex_cfg = fake_home.join(".codex").join("config.toml");
    fs::create_dir_all(codex_cfg.parent().unwrap()).unwrap();
    fs::write(
        &codex_cfg,
        "model = \"gpt-5\"\n\n[mcp_servers.other]\ncommand = \"other\"\nargs = []\n",
    )
    .unwrap();

    let agy_cfg = fake_home
        .join(".gemini")
        .join("config")
        .join("mcp_config.json");
    fs::create_dir_all(agy_cfg.parent().unwrap()).unwrap();
    fs::write(
        &agy_cfg,
        r#"{
  "unrelated": 42,
  "mcpServers": {
    "existing": { "command": "existing-mcp" }
  }
}
"#,
    )
    .unwrap();

    let base_opts = SetupOptions {
        home: fake_home.clone(),
        kino_bin: fake_bin.clone(),
        skill_source: Some(skill_src.clone()),
        client: SetupClient::All,
        dry_run: true,
        uninstall: false,
        include_mcp: true,
        include_skill: true,
        backup_dir: tmp.path().join("backups"),
    };

    // 1. Dry-run plans all 9 steps (3 clients, each the server and 2 skills), writes NOTHING.
    let dry_report = plan_setup(&base_opts);
    assert_eq!(dry_report.steps.len(), 9);
    assert!(
        dry_report
            .steps
            .iter()
            .all(|s| s.status == StepStatus::Planned)
    );
    let skills = [ShippedSkill::Kino, ShippedSkill::LaunchVideo];
    for skill in skills {
        let copy = SingleClient::Claude.skill_dir_path(&fake_home, skill);
        assert!(!copy.exists());
    }
    assert!(
        dry_report
            .format_human()
            .contains("--dry-run: nothing changed")
    );

    // 2. Real apply writes all 9 steps inside fake_home while preserving unrelated keys.
    let mut apply_opts = base_opts.clone();
    apply_opts.dry_run = false;
    let applied = execute_setup(&apply_opts).unwrap();
    assert_eq!(applied.steps.len(), 9);
    assert!(
        applied
            .steps
            .iter()
            .all(|s| s.status == StepStatus::Applied)
    );

    // Verify Claude config kept theme + other server and added kino + .bak backup.
    let claude_val: Value =
        serde_json::from_str(&fs::read_to_string(&claude_cfg).unwrap()).unwrap();
    assert_eq!(claude_val["theme"], "dark");
    assert_eq!(
        claude_val["mcpServers"]["other"]["command"],
        "/usr/local/bin/other"
    );
    assert_eq!(
        claude_val["mcpServers"]["kino"]["command"],
        fake_bin.to_string_lossy().as_ref()
    );
    assert_eq!(claude_val["mcpServers"]["kino"]["args"], json!(["mcp"]));
    assert!(fake_home.join(".claude.json.bak").exists());

    // Verify Codex TOML kept model + other server and added [mcp_servers.kino].
    let codex_text = fs::read_to_string(&codex_cfg).unwrap();
    assert!(codex_text.contains("model = \"gpt-5\""));
    assert!(codex_text.contains("[mcp_servers.other]"));
    assert!(codex_text.contains("[mcp_servers.kino]"));
    assert!(codex_text.contains("args = [\"mcp\"]"));

    // Verify Agy config kept unrelated + existing server and added kino.
    let agy_val: Value = serde_json::from_str(&fs::read_to_string(&agy_cfg).unwrap()).unwrap();
    assert_eq!(agy_val["unrelated"], 42);
    assert_eq!(agy_val["mcpServers"]["existing"]["command"], "existing-mcp");
    assert_eq!(agy_val["mcpServers"]["kino"]["args"], json!(["mcp"]));

    // Verify skills were copied with nested references.
    for client in [SingleClient::Claude, SingleClient::Codex, SingleClient::Agy] {
        let [kino, launch_video] = skills.map(|skill| client.skill_dir_path(&fake_home, skill));
        assert!(kino.join("SKILL.md").is_file());
        assert!(kino.join("references").join("edits.md").is_file());
        assert!(launch_video.join("SKILL.md").is_file());
    }

    // 3. Idempotent re-run reports AlreadyDone for all 9 steps.
    let rerun = execute_setup(&apply_opts).unwrap();
    assert!(
        rerun
            .steps
            .iter()
            .all(|s| s.status == StepStatus::AlreadyDone)
    );

    // 4. Uninstall removes ONLY kino entries & skills, keeping all unrelated config keys.
    let mut uninstall_opts = apply_opts.clone();
    uninstall_opts.uninstall = true;
    let uninstalled = execute_setup(&uninstall_opts).unwrap();
    assert!(
        uninstalled
            .steps
            .iter()
            .all(|s| s.status == StepStatus::Applied)
    );

    let claude_after: Value =
        serde_json::from_str(&fs::read_to_string(&claude_cfg).unwrap()).unwrap();
    assert_eq!(claude_after["theme"], "dark");
    assert!(claude_after["mcpServers"].get("other").is_some());
    assert!(claude_after["mcpServers"].get("kino").is_none());

    let codex_after = fs::read_to_string(&codex_cfg).unwrap();
    assert!(codex_after.contains("model = \"gpt-5\""));
    assert!(codex_after.contains("[mcp_servers.other]"));
    assert!(!codex_after.contains("[mcp_servers.kino]"));

    let agy_after: Value = serde_json::from_str(&fs::read_to_string(&agy_cfg).unwrap()).unwrap();
    assert_eq!(agy_after["unrelated"], 42);
    assert!(agy_after["mcpServers"].get("existing").is_some());
    assert!(agy_after["mcpServers"].get("kino").is_none());

    for client in [SingleClient::Claude, SingleClient::Codex, SingleClient::Agy] {
        for skill in skills {
            assert!(!client.skill_dir_path(&fake_home, skill).exists());
        }
    }
}

#[test]
fn setup_blocks_invalid_json_and_foreign_skill_directories() {
    let tmp = TempDir::new("setup-blocked");
    let fake_home = tmp.path().join("home");
    fs::create_dir_all(&fake_home).unwrap();
    let skill_src = make_fake_skill_source(tmp.path());

    // Invalid JSON in ~/.claude.json
    let claude_cfg = fake_home.join(".claude.json");
    fs::write(&claude_cfg, "{ not valid json").unwrap();

    // Non-kino skill in ~/.claude/skills/kino
    let foreign_skill = SingleClient::Claude.skill_dir_path(&fake_home, ShippedSkill::Kino);
    fs::create_dir_all(&foreign_skill).unwrap();
    let foreign_content = "---\nname: other-tool\n---\nNot kino.\n";
    fs::write(foreign_skill.join("SKILL.md"), foreign_content).unwrap();

    // The person's own skill that has the second skill's name.
    let own = SingleClient::Claude.skill_dir_path(&fake_home, ShippedSkill::LaunchVideo);
    fs::create_dir_all(&own).unwrap();
    let own_content = "---\nname: launch-video\n---\nMy own way.\n";
    fs::write(own.join("SKILL.md"), own_content).unwrap();

    let opts = SetupOptions {
        home: fake_home,
        kino_bin: PathBuf::from("/usr/local/bin/kino"),
        skill_source: Some(skill_src),
        client: SetupClient::Claude,
        dry_run: false,
        uninstall: false,
        include_mcp: true,
        include_skill: true,
        backup_dir: tmp.path().join("backups"),
    };

    let report = execute_setup(&opts).unwrap();
    assert!(report.has_blocked());
    assert_eq!(report.steps.len(), 3);
    assert_eq!(report.steps[0].kind, StepKind::Mcp);
    assert_eq!(report.steps[0].status, StepStatus::Blocked);
    assert_eq!(report.steps[1].kind, StepKind::Skill);
    assert_eq!(report.steps[1].status, StepStatus::Blocked);
    assert_eq!(report.steps[2].status, StepStatus::AlreadyDone);
    let mut remove = opts;
    remove.uninstall = true;
    execute_setup(&remove).unwrap();

    // No file was clobbered or removed.
    assert_eq!(
        fs::read_to_string(own.join("SKILL.md")).unwrap(),
        own_content
    );
    assert_eq!(fs::read_to_string(&claude_cfg).unwrap(), "{ not valid json");
    assert_eq!(
        fs::read_to_string(foreign_skill.join("SKILL.md")).unwrap(),
        foreign_content
    );
}

// ---------------------------------------------------------------------------
// 4. doctor.rs tests (isolated stub binaries & tempdir)
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn doctor_reports_pass_and_fail_tables_with_actionable_fixes() {
    let tmp = TempDir::new("doctor");
    let fake_home = tmp.path().join("home");
    let data_dir = tmp.path().join("data");
    let stub_bin = tmp.path().join("bin");
    fs::create_dir_all(&fake_home).unwrap();
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&stub_bin).unwrap();

    // Create healthy stub tools.
    write_executable(
        &stub_bin.join("ffmpeg"),
        "#!/bin/sh\ncase \"$1\" in\n  -version) echo 'ffmpeg version 7.1.0' ;;\n  -hide_banner)\n    if [ \"$2\" = \"-filters\" ]; then\n      echo ' T.. scdet V->V'\n      echo ' ... signalstats V->V'\n    else\n      echo '-fps_mode mode'\n    fi\n    ;;\nesac\nexit 0\n",
    );
    write_executable(
        &stub_bin.join("ffprobe"),
        "#!/bin/sh\necho 'ffprobe version 7.1.0'\nexit 0\n",
    );
    write_executable(
        &stub_bin.join("gifski"),
        "#!/bin/sh\necho 'gifski 1.34.0'\nexit 0\n",
    );
    write_executable(
        &stub_bin.join("whisper-cli"),
        "#!/bin/sh\necho 'whisper-cli 1.7.0'\nexit 0\n",
    );
    write_executable(
        &stub_bin.join("node"),
        "#!/bin/sh\necho 'v22.14.0'\nexit 0\n",
    );

    // Configure one client + valid runtime.json.
    fs::write(
        fake_home.join(".claude.json"),
        r#"{"mcpServers":{"kino":{"command":"kino","args":["mcp"]}}}"#,
    )
    .unwrap();
    let runtime_file = tmp.path().join("runtime.json");
    write_runtime_file(
        &runtime_file,
        &RuntimeInfo {
            version: RUNTIME_VERSION,
            origin: "http://127.0.0.1:4781".to_string(),
            owner_token: "a".repeat(64),
            pid: Some(std::process::id()),
        },
    )
    .unwrap();

    // Good scenario without Node.js installed: kino is native Rust and must pass with zero Node warning.
    let good_cfg = DoctorConfig {
        home: fake_home.clone(),
        data_dir: data_dir.clone(),
        runtime_file: runtime_file.clone(),
        workspace_root: Some(tmp.path().to_path_buf()),
        path_override: Some(stub_bin.to_string_lossy().into_owned()),
        ffmpeg_cmd: stub_bin.join("ffmpeg").to_string_lossy().into_owned(),
        ffprobe_cmd: stub_bin.join("ffprobe").to_string_lossy().into_owned(),
        gifski_cmd: stub_bin.join("gifski").to_string_lossy().into_owned(),
        whisper_cmd: stub_bin.join("whisper-cli").to_string_lossy().into_owned(),
        node_cmd: stub_bin.join("missing-node").to_string_lossy().into_owned(),
        rustc_cmd: "rustc".to_string(),
    };

    let good_report = run_doctor(&good_cfg);
    assert!(good_report.ok, "report={:?}", good_report);
    let node_check = good_report
        .checks
        .iter()
        .find(|c| c.name == "Node.js")
        .expect("Node.js check");
    assert_eq!(node_check.status, CheckStatus::Pass);
    assert!(node_check.detail.contains("not required by kino"));
    assert!(node_check.fix.is_none());

    // When Node.js is present, it is reported as optional pass (available for yt-dlp).
    let mut with_node_cfg = good_cfg.clone();
    with_node_cfg.node_cmd = stub_bin.join("node").to_string_lossy().into_owned();
    let with_node_report = run_doctor(&with_node_cfg);
    let node_present = with_node_report
        .checks
        .iter()
        .find(|c| c.name == "Node.js")
        .expect("Node.js check");
    assert_eq!(node_present.status, CheckStatus::Pass);
    assert!(node_present.detail.contains("v22.14.0"));
    assert!(node_present.detail.contains("optional"));

    let table = format_doctor_report(&good_report);
    assert!(table.contains("[PASS] Node.js"));
    assert!(table.contains("[PASS] FFmpeg"));
    assert!(table.contains("[PASS] ffprobe"));
    assert!(table.contains("[PASS] Gifski"));
    assert!(table.contains("[PASS] whisper-cli"));
    assert!(table.contains("[PASS] Data directory"));
    assert!(table.contains("[PASS] runtime.json"));
    assert!(table.contains("[PASS] Agent clients"));

    // Failing scenario: old ffmpeg missing required filters + missing ffprobe + no clients.
    let bad_bin = tmp.path().join("bad-bin");
    fs::create_dir_all(&bad_bin).unwrap();
    write_executable(
        &bad_bin.join("ffmpeg"),
        "#!/bin/sh\ncase \"$1\" in\n  -version) echo 'ffmpeg version 4.4.0' ;;\n  -hide_banner) echo 'nothing useful' ;;\nesac\nexit 0\n",
    );

    let bad_cfg = DoctorConfig {
        home: tmp.path().join("empty-home"),
        data_dir,
        runtime_file: tmp.path().join("missing-runtime.json"),
        workspace_root: Some(tmp.path().to_path_buf()),
        path_override: Some(bad_bin.to_string_lossy().into_owned()),
        ffmpeg_cmd: bad_bin.join("ffmpeg").to_string_lossy().into_owned(),
        ffprobe_cmd: bad_bin
            .join("missing-ffprobe")
            .to_string_lossy()
            .into_owned(),
        gifski_cmd: bad_bin
            .join("missing-gifski")
            .to_string_lossy()
            .into_owned(),
        whisper_cmd: bad_bin
            .join("missing-whisper")
            .to_string_lossy()
            .into_owned(),
        node_cmd: bad_bin.join("missing-node").to_string_lossy().into_owned(),
        rustc_cmd: bad_bin.join("missing-rustc").to_string_lossy().into_owned(),
    };
    // A library for the local AI models that is there but does not open.
    let library = format!("libonnxruntime{}", std::env::consts::DLL_SUFFIX);
    fs::write(bad_cfg.data_dir.join(library), "not a library").unwrap();
    let bad_report = run_doctor(&bad_cfg);
    assert!(!bad_report.ok);
    assert!(
        bad_report
            .checks
            .iter()
            .any(|c| c.name == "FFmpeg" && c.status == CheckStatus::Fail)
    );
    assert!(
        bad_report
            .checks
            .iter()
            .any(|c| c.name == "ffprobe" && c.status == CheckStatus::Fail)
    );
    let bad_table = format_doctor_report(&bad_report);
    assert!(bad_table.contains("[FAIL] FFmpeg"));
    assert!(bad_table.contains("[WARN] Local AI"), "{bad_table}");
    assert!(
        bad_table.contains("fix: brew upgrade ffmpeg")
            || bad_table.contains("upgrade to FFmpeg 5.1+")
    );
    assert!(bad_table.contains("fix: kino setup"));
    assert!(bad_table.contains("Action needed:"));
}

// ---------------------------------------------------------------------------
// 5. watch.rs tests (SSE parsing, NoteBatcher, .events.jsonl tailing, pending)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn watch_sse_parser_batcher_tailing_and_pending() {
    // SSE incremental parsing (including split chunk and CRLF).
    let mut buf = String::from(
        "data: {\"type\":\"edit\",\"projectId\":\"demo\",\"rev\":2}\r\n\r\ndata: {\"type\":\"check\"",
    );
    let first = parse_sse_buffer(&mut buf);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0]["type"], "edit");
    buf.push_str(",\"projectId\":\"demo\"}\n\n");
    let second = parse_sse_buffer(&mut buf);
    assert_eq!(second.len(), 1);
    assert_eq!(second[0]["type"], "check");
    assert!(buf.is_empty());

    // Note formatting and batcher deduplication.
    let n1 = json!({ "id": "N1", "text": "Slower", "status": "new" });
    let n2 =
        json!({ "id": "N2", "text": "Bigger logo", "time": 1.24, "urgent": true, "status": "new" });
    assert_eq!(note_text(&n1), "N1 \"Slower\"");
    assert_eq!(note_text(&n2), "N2 (urgent) @1.2s \"Bigger logo\"");
    let line = batch_line("demo", &[n1.clone(), n2.clone()]);
    assert!(line.contains("2 new notes on demo:"));
    assert!(line.contains("N1 \"Slower\""));
    assert!(line.contains("N2 (urgent) @1.2s \"Bigger logo\""));

    let t0 = Instant::now();
    let mut batcher = NoteBatcher::new(Duration::from_secs(5), Duration::from_secs(30));
    assert!(batcher.add("demo", n1.clone(), t0));
    assert!(!batcher.add("demo", n1, t0)); // duplicate skipped
    assert!(batcher.add("demo", n2, t0 + Duration::from_secs(1)));
    assert!(batcher.flush_ready(t0 + Duration::from_secs(4)).is_empty());
    let flushed = batcher.flush_ready(t0 + Duration::from_secs(6));
    assert_eq!(flushed.len(), 1);
    assert_eq!(flushed[0].0, "demo");
    assert_eq!(flushed[0].1.len(), 2);

    // Activity line formatting.
    let act = format_activity_line(
        &json!({ "type": "edit", "projectId": "launch", "rev": 5, "summary": "updated title", "at": "2026-12-13T10:15:30Z" }),
        false,
    );
    assert_eq!(act, "[10:15:30] launch edit rev 5 : updated title");

    // A note the person adds in the app reads as a new note; an agent's own note does not.
    let added = |from: &str| {
        let note = json!({ "id": "N3", "text": "Slower", "status": "open", "from": from });
        let event = json!({ "type": "note_added", "projectId": "demo", "note": note });
        format_activity_line(&event, false)
    };
    assert_eq!(
        added("you"),
        batch_line("demo", &[json!({ "id": "N3", "text": "Slower" })])
    );
    assert_eq!(added("agent"), "demo note_added");

    // Tail `.events.jsonl` in a temporary data_dir until shutdown.
    let tmp = TempDir::new("watch-tail");
    let projects_dir = tmp.path().join("agent").join("projects");
    fs::create_dir_all(&projects_dir).unwrap();
    let events_file = projects_dir.join("demo.events.jsonl");
    fs::write(
        &events_file,
        "{\"type\":\"edit\",\"projectId\":\"demo\",\"rev\":1,\"summary\":\"init\"}\n",
    )
    .unwrap();

    let (tx, rx) = watch::channel(false);
    let data_dir_clone = tmp.path().to_path_buf();
    let handle = tokio::spawn(async move {
        let mut lines = Vec::new();
        tail_events_jsonl(&data_dir_clone, Some("demo"), false, true, rx, |line| {
            lines.push(line);
        })
        .await;
        lines
    });

    tokio::time::sleep(Duration::from_millis(260)).await;
    let _ = tx.send(true);
    let collected = handle.await.unwrap();
    assert_eq!(collected.len(), 1);
    assert!(collected[0].contains("demo edit rev 1"));

    // Pending notes from local AgentStateStore.
    let current = CurrentProjectStore::new(tmp.path().join("agent"));
    current.set(Some("demo".to_string())).unwrap();
    let store = AgentStateStore::new(tmp.path());
    store
        .update("demo", |state| {
            // An old file's word for unread, what the app writes, and an agent's own note.
            state.notes.push(json!({
                "id": "N7",
                "text": "Fix contrast",
                "status": "new"
            }));
            state.notes.push(json!({
                "id": "N8", "text": "Slower", "status": "open", "author": "You"
            }));
            state.notes.push(json!({
                "id": "N9", "text": "I will try a zoom", "status": "open", "author": "You", "from": "agent"
            }));
        })
        .await
        .unwrap();

    let pending = check_pending_notes(&WatchOptions {
        project: None,
        data_dir: tmp.path().to_path_buf(),
        settle_secs: 1.0,
        pending_only: true,
        json: false,
    })
    .await
    .unwrap()
    .expect("expected pending notes");
    assert_eq!(pending.0, "demo");
    let ids: Vec<_> = pending.1.iter().map(|note| &note["id"]).collect();
    assert_eq!(ids, ["N7", "N8"]);
}

#[test]
fn verb_help_lists_the_verbs_own_fields() {
    let help = verb_help(ToolVerb::Notes, &s(&["notes", "checkpoint", "--help"]));
    assert!(
        help.starts_with("kino notes checkpoint id=<board|rough|color|sound>"),
        "{help}"
    );
    for tool in kino_mcp::tools::default_agent_tools() {
        let tool = serde_json::to_value(tool).unwrap();
        let name = tool["name"].as_str().unwrap();
        let help = verb_help(ToolVerb::parse(name).unwrap(), &s(&[name, "--help"]));
        for field in tool["inputSchema"]["properties"]
            .as_object()
            .unwrap()
            .keys()
        {
            assert!(help.contains(&format!("\n  {field}")), "{name} {field}");
        }
    }
}

// ---------------------------------------------------------------------------
// 6. End-to-end standalone AgentService dispatch & live runtime.json routing
// ---------------------------------------------------------------------------

#[tokio::test]
async fn e2e_standalone_agent_service_and_top_level_cli_dispatch() {
    // Top-level help, version, unknown command, unknown flags exit codes.
    assert_eq!(run_argv(&s(&[])).await, 0);
    assert_eq!(run_argv(&s(&["help"])).await, 0);
    assert_eq!(run_argv(&s(&["help", "edit"])).await, 0);
    assert_eq!(run_argv(&s(&["--data-dir", "x", "--help"])).await, 0);
    assert_eq!(run_argv(&s(&["version"])).await, 0);
    assert_eq!(run_argv(&s(&["--version"])).await, 0);
    assert_eq!(run_argv(&s(&["edit", "--help"])).await, 0);
    assert_eq!(run_argv(&s(&["stauts"])).await, 2);
    assert_eq!(run_argv(&s(&["--porject", "demo", "status"])).await, 2);
    assert_eq!(run_argv(&s(&["look", "frame", "--at", "1.5"])).await, 2);

    // Direct standalone AgentService dispatch in an isolated temp data dir:
    // Full round-trip: project create -> edit (add layer) -> status -> check -> history.
    let tmp = TempDir::new("standalone-svc");
    let service = AgentService::open(ServiceConfig::new(tmp.path())).unwrap();
    let caller = build_caller_context(None, false, "cli-test".to_string());

    let create_cmd = parse_command(&s(&[
        "project",
        "create",
        "id=cli-demo",
        "name=CLI Demo",
        "width=320",
        "height=180",
        "duration=2",
    ]))
    .unwrap();
    let created =
        dispatch_in_process(&service, create_cmd.verb, create_cmd.input, caller.clone()).await;
    assert!(created.ok, "project create failed: {:?}", created);

    let edit_cmd = parse_command(&s(&[
        "edit",
        r##"[{"op":"add_layer","layerType":"rectangle","name":"box","properties":{"x":40,"y":30,"width":80,"height":60,"fill":"#ff5500"}}]"##,
    ]))
    .unwrap();
    let edited = dispatch_in_process(&service, edit_cmd.verb, edit_cmd.input, caller.clone()).await;
    assert!(edited.ok, "edit failed: {:?}", edited);

    // Standalone dispatch via `dispatch_verb` with explicit data_dir (no runtime.json).
    let status_cmd = parse_command(&s(&["status", "full=true"])).unwrap();
    let status_reply = dispatch_verb(
        status_cmd.verb,
        status_cmd.input,
        status_cmd.options.project,
        status_cmd.options.you,
        Some(tmp.path()),
    )
    .await
    .unwrap();
    assert!(status_reply.ok, "status failed: {:?}", status_reply);
    assert!(
        status_reply.text.contains("box"),
        "expected created layer in status output: {}",
        status_reply.text
    );

    let check_cmd = parse_command(&s(&["check"])).unwrap();
    let check_reply = dispatch_verb(
        check_cmd.verb,
        check_cmd.input,
        None,
        false,
        Some(tmp.path()),
    )
    .await
    .unwrap();
    assert!(check_reply.ok, "check failed: {:?}", check_reply);

    let history_cmd = parse_command(&s(&["history"])).unwrap();
    let history_reply = dispatch_verb(
        history_cmd.verb,
        history_cmd.input,
        None,
        false,
        Some(tmp.path()),
    )
    .await
    .unwrap();
    assert!(history_reply.ok, "history failed: {:?}", history_reply);

    // Also test `run_argv` end-to-end with `--data-dir` and `--json`.
    let dir_str = tmp.path().to_str().unwrap();
    assert_eq!(
        run_argv(&s(&["--data-dir", dir_str, "status", "--json"])).await,
        0
    );
}

#[tokio::test]
async fn e2e_live_runtime_json_http_routing() {
    #[derive(Clone)]
    struct MockState {
        expected_token: String,
    }

    async fn mock_status(
        State(state): State<MockState>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> Json<Value> {
        let got_token = headers
            .get("x-kino-owner")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert_eq!(got_token, state.expected_token);
        assert_eq!(body["client"], "cli");
        Json(json!({
            "ok": true,
            "text": "Demo (demo) rev 1\nnext: check {\"fix\":\"auto\"}",
            "data": { "project": body["project"] },
            "exitCode": 0
        }))
    }

    let token = "b".repeat(64);
    let app = Router::new()
        .route("/api/health", get(|| async { Json(json!({ "ok": true })) }))
        .route("/api/agent/status", post(mock_status))
        .with_state(MockState {
            expected_token: token.clone(),
        });

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let tmp = TempDir::new("live-runtime");
    let runtime_path = tmp.path().join("runtime.json");
    write_runtime_file(
        &runtime_path,
        &RuntimeInfo {
            version: RUNTIME_VERSION,
            origin: format!("http://{addr}"),
            owner_token: token.clone(),
            pid: Some(std::process::id()),
        },
    )
    .unwrap();

    // Verify `resolve_live_connection(Some(data_dir))` discovers `<data_dir>/runtime.json`.
    let conn = resolve_live_connection(Some(tmp.path()))
        .unwrap()
        .expect("should resolve live connection from runtime.json");
    assert_eq!(conn.base_url, format!("http://{addr}"));
    assert_eq!(conn.owner_token.as_deref(), Some(token.as_str()));

    // Verify `call_live_server` sends owner token and parses ToolResponse.
    let reply = call_live_server(
        &LiveConnection {
            base_url: format!("http://{addr}"),
            owner_token: Some(token),
            share_token: None,
            explicit: false,
        },
        ToolVerb::Status,
        &json!({ "project": "demo" }),
        false,
        "cli-live-test",
    )
    .await
    .unwrap();
    assert!(reply.ok);
    assert!(reply.text.contains("Demo (demo) rev 1"));
    assert_eq!(reply.data["project"], "demo");

    // Verify legacy response envelope parsing too.
    let legacy = parse_http_tool_response(json!({
        "text": "refused",
        "isError": true,
        "data": { "reason": "bad" }
    }));
    assert!(!legacy.ok);
    assert_eq!(legacy.exit_code, 1);

    server_handle.abort();
}

#[tokio::test]
async fn skill_fields_reference_lists_all_agent_operations() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf();
    let fields_text = fs::read_to_string(repo_root.join("skills/kino/references/fields.md"))
        .expect("read skills/kino/references/fields.md");

    let mut listed = std::collections::BTreeSet::new();
    for line in fields_text.lines() {
        if let Some(rest) = line.strip_prefix("- `")
            && let Some(op) = rest
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .next()
            && !op.is_empty()
        {
            assert!(
                listed.insert(op.to_string()),
                "duplicate op entry in skills/kino/references/fields.md: {op}"
            );
        }
    }

    let tmp = TempDir::new("fields-check");
    let svc = AgentService::open(ServiceConfig::new(tmp.path())).expect("open agent service");
    let caller = build_caller_context(None, false, "fields-check".to_string());
    let resp = dispatch_in_process(&svc, ToolVerb::Library, json!({ "topic": "op" }), caller).await;
    assert!(resp.ok, "library op failed: {:?}", resp);
    let ops = resp.data["ops"].as_array().expect("ops array");
    assert!(!ops.is_empty());

    let mut missing = Vec::new();
    for op in ops {
        let name = op.as_str().expect("op name");
        if !listed.contains(name) {
            missing.push(name.to_string());
        }
    }
    assert!(
        missing.is_empty(),
        "skills/kino/references/fields.md is missing ops from library: {missing:?}"
    );
    assert!(
        listed.len() >= 95,
        "expected full edit op sheet in fields.md, found {}",
        listed.len()
    );
}

#[tokio::test]
async fn mcp_backend_forwards_calls_to_live_server_and_falls_back_locally() {
    use std::net::SocketAddr;
    use std::sync::Arc;

    use kino_cli::client::LiveOrLocalToolBackend;
    use kino_mcp::protocol::ToolBackend;
    use kino_server::{ServerConfig, ServerOptions, spawn_server};

    // 1. Live server present: MCP call routes through HTTP into the live server's AgentService,
    //    so its in-memory crew tracker records the call and its `why` for the desktop UI.
    let live_tmp = TempDir::new("mcp-live-forward");
    let server_svc = Arc::new(
        AgentService::open(ServiceConfig::new(live_tmp.path())).expect("open server service"),
    );
    let cfg = ServerConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        token: None,
        cors_origin: None,
    };
    let running = spawn_server(
        Arc::clone(&server_svc),
        cfg,
        ServerOptions {
            write_runtime_json: true,
            ..ServerOptions::default()
        },
    )
    .await
    .expect("spawn local server");

    let local_svc = Arc::new(
        AgentService::open(ServiceConfig::new(live_tmp.path())).expect("open local service"),
    );
    let backend = LiveOrLocalToolBackend::new(
        Arc::clone(&local_svc),
        live_tmp.path().to_path_buf(),
        None,
        None,
    );
    let mut caller = kino_agent::CallerContext::for_channel("mcp");
    caller.session_id = Some("mcp-session-test".to_string());
    caller.client = Some("agy".to_string());

    let resp = backend
        .call(
            ToolVerb::Project,
            json!({ "action": "create", "name": "Live MCP Test", "why": "create test project" }),
            caller.clone(),
        )
        .await
        .expect("mcp backend call");
    assert!(resp.ok, "forwarded MCP call should succeed: {resp:?}");

    let server_calls = server_svc.crew().snapshot().calls;
    assert!(
        server_calls
            .iter()
            .any(|c| c.verb == "project" && c.why.as_deref() == Some("create test project")),
        "live server crew should record forwarded MCP call with why: {server_calls:?}"
    );
    assert!(
        local_svc.crew().snapshot().calls.is_empty(),
        "isolated local service should not handle calls when live server is reachable"
    );

    let _ = running.shutdown().await;

    // 2. Standalone fallback: with no live server, MCP call executes in-process cleanly.
    let standalone_tmp = TempDir::new("mcp-standalone-fallback");
    let standalone_svc = Arc::new(
        AgentService::open(ServiceConfig::new(standalone_tmp.path())).expect("open standalone"),
    );
    let standalone_backend = LiveOrLocalToolBackend::new(
        Arc::clone(&standalone_svc),
        standalone_tmp.path().to_path_buf(),
        None,
        None,
    );
    let fallback_resp = standalone_backend
        .call(
            ToolVerb::Library,
            json!({ "topic": "op", "why": "standalone check" }),
            caller,
        )
        .await
        .expect("standalone fallback call");
    assert!(fallback_resp.ok);
    assert!(
        standalone_svc
            .crew()
            .snapshot()
            .calls
            .iter()
            .any(|c| c.verb == "library"),
        "standalone service should execute and record calls when no server runs"
    );
}
