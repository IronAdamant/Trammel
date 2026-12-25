//! Hand-written argv parser. JSON is the default; `--human` prints text.

use crate::canon::stable;
use crate::contract::{self, Failure};
use crate::doctor;
use crate::json::{self, Value};
use crate::migrate;
use crate::root::{find_root, store_dir};
use crate::store::Store;
use crate::tools;
use std::env;
use std::io::{self, Read};
use std::path::PathBuf;
use std::process::ExitCode;

pub fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => code,
        Err(err) => {
            if human_flag(&args) {
                eprintln!("{}", err.message);
            } else {
                eprintln!("{}", stable(&err.value()));
            }
            err.exit_code()
        }
    }
}

fn run(args: &[String]) -> Result<ExitCode, Failure> {
    let positionals = positional_args(args);
    let command = positionals.first().map(|(_, s)| s.clone());
    if command.as_deref() == Some("mcp") {
        check_mcp_args(args)?;
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        emit(
            &contract::ok(vec![
                ("name", Value::string("trammel")),
                ("version", Value::string(crate::VERSION)),
            ]),
            human_flag(args),
        );
        return Ok(ExitCode::SUCCESS);
    }
    if args.iter().any(|a| a == "--help" || a == "-h")
        || (args.is_empty() && io::IsTerminal::is_terminal(&io::stdin()))
    {
        emit(&help_value(), true);
        return if args.is_empty() {
            Err(Failure::usage("a goal or a subcommand is required"))
        } else {
            Ok(ExitCode::SUCCESS)
        };
    }
    let human = human_flag(args);
    let allow_home_root = args.iter().any(|a| a == "--allow-home-root");
    let explicit_root = flag_value(args, "--project-root")
        .or_else(|| flag_value(args, "--root"))
        .map(PathBuf::from);
    let store = flag_value(args, "--store")
        .or_else(|| env::var("TRAMMEL_DB_PATH").ok())
        .map(PathBuf::from);
    if let Some(s) = store.as_deref() {
        crate::root::validate_store_override(s)?;
    }
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let telemetry = env::var("TRAMMEL_TELEMETRY").ok().as_deref() == Some("1");
    match command.as_deref() {
        Some("ready") => {
            let root = explicit_root
                .map(|p| if p.is_absolute() { p } else { cwd.join(p) })
                .unwrap_or_else(|| find_root(&cwd));
            let legacy = crate::root::legacy_db(&root, store.as_deref());
            let answer = crate::ready::report_checked(
                &root,
                &store_dir(&root, store.as_deref()),
                legacy.as_deref(),
                allow_home_root,
            );
            let ok = crate::ready::print_report(&answer, args.iter().any(|a| a == "--json"));
            Ok(if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
        Some("doctor") => {
            let root = crate::compact_io::resolve_validated_root(
                explicit_root.as_deref(),
                &cwd,
                allow_home_root,
            )?;
            emit(&doctor::report(&root, store.as_deref()), human);
            Ok(ExitCode::SUCCESS)
        }
        Some("commit-verify") => {
            commit_verify_cmd(args, explicit_root.as_deref(), &cwd, allow_home_root, human)
        }
        Some("migrate") => {
            let root = crate::compact_io::resolve_validated_root(
                explicit_root.as_deref(),
                &cwd,
                allow_home_root,
            )?;
            migrate_cmd(args, &root, store.as_deref(), human)
        }
        Some("dump") => {
            let root = crate::compact_io::resolve_validated_root(
                explicit_root.as_deref(),
                &cwd,
                allow_home_root,
            )?;
            dump_cmd(&root, store.as_deref(), human)
        }
        Some("mcp") => {
            crate::mcp::serve(store).map_err(|e| Failure::new("mcp", e, ""))?;
            Ok(ExitCode::SUCCESS)
        }
        Some("run") => {
            let goal = positionals
                .get(1)
                .map(|(_, s)| s.clone())
                .unwrap_or_default();
            run_goal(
                &goal,
                args,
                explicit_root.as_deref(),
                &cwd,
                allow_home_root,
                store.as_deref(),
                human,
            )
        }
        Some(tool)
            if tools::all_names().contains(&tool)
                || tool == "record_step"
                || tool == "create_plan" =>
        {
            let value = object_args(args, positionals.first().map(|(i, _)| *i));
            let result = tools::call(tool, &value, &cwd, store.as_deref(), telemetry)?;
            emit(
                &contract::ok(vec![("tool", Value::string(tool)), ("result", result)]),
                human,
            );
            Ok(ExitCode::SUCCESS)
        }
        Some(goal) => run_goal(
            goal,
            args,
            explicit_root.as_deref(),
            &cwd,
            allow_home_root,
            store.as_deref(),
            human,
        ),
        None => {
            let goal = read_stdin_goal()?;
            run_goal(
                &goal,
                args,
                explicit_root.as_deref(),
                &cwd,
                allow_home_root,
                store.as_deref(),
                human,
            )
        }
    }
}

fn run_goal(
    goal: &str,
    args: &[String],
    explicit_root: Option<&std::path::Path>,
    cwd: &std::path::Path,
    allow_home_root: bool,
    store: Option<&std::path::Path>,
    human: bool,
) -> Result<ExitCode, Failure> {
    if goal.is_empty() {
        return Err(Failure::usage("a goal is required"));
    }
    let root = crate::compact_io::resolve_validated_root(explicit_root, cwd, allow_home_root)?;
    let export_path = flag_value(args, "--export");
    if let Some(path) = &export_path {
        crate::compact_io::confine_writable_path_in_root(
            &root,
            path,
            &[".git", ".trammel", ".sigillum"],
        )?;
    }
    let mut fields = vec![
        ("goal".to_string(), Value::string(goal)),
        (
            "project_root".to_string(),
            Value::string(root.display().to_string()),
        ),
    ];
    if allow_home_root {
        fields.push(("allow_home_root".into(), Value::Bool(true)));
    }
    if let Some(scope) = flag_value(args, "--scope") {
        fields.push(("scope".into(), Value::string(scope)));
    }
    if let Some(language) = flag_value(args, "--language") {
        fields.push(("language".into(), Value::string(language)));
    }
    if let Some(beams) = flag_value(args, "--beams") {
        fields.push(("num_beams".into(), Value::Int(beams.parse().unwrap_or(3))));
    }
    if let Some(test_cmd) = flag_words(args, "--test-cmd") {
        fields.push((
            "test_cmd".into(),
            Value::Array(test_cmd.into_iter().map(Value::String).collect()),
        ));
    }
    let dry = args.iter().any(|a| a == "--dry-run");
    let tool = if dry { "explore" } else { "run" };
    let result = if dry {
        tools::call(tool, &Value::Object(fields), cwd, store, false)?
    } else {
        let dir = crate::root::store_dir(&crate::root::find_root(&root), store);
        crate::planner::plan_and_execute(
            &fields_request(&fields),
            Some(&dir),
            flag_words(args, "--test-cmd").as_deref(),
        )
        .map_err(|e| Failure::new("run", e, "Check the test command"))?
    };
    if let Some(path) = export_path {
        crate::export::write_confined_json(&root, &path, &result)?;
    }
    emit(&contract::ok(vec![("result", result)]), human);
    Ok(ExitCode::SUCCESS)
}

fn migrate_cmd(
    args: &[String],
    cwd: &std::path::Path,
    store: Option<&std::path::Path>,
    human: bool,
) -> Result<ExitCode, Failure> {
    let from = flag_value(args, "--from")
        .map(PathBuf::from)
        .unwrap_or_else(|| find_root(cwd).join("trammel.db"));
    let doc = migrate::import_database(&from).map_err(|e| {
        Failure::new(
            "migrate",
            e,
            "The file must be a SQLite database, WAL included",
        )
    })?;
    let root = find_root(cwd);
    let dir = store_dir(&root, store);
    let mut opened = Store::open(&dir).map_err(|e| Failure::new("store", e, ""))?;
    let recipes = migrate::row_count(&doc, "recipes");
    let plans = migrate::row_count(&doc, "plans");
    opened.replace_document(doc);
    opened.save().map_err(|e| Failure::new("store", e, ""))?;
    emit(
        &contract::ok(vec![
            ("migrated_from", Value::string(from.display().to_string())),
            ("store", Value::string(dir.display().to_string())),
            ("recipes", Value::Int(recipes as i64)),
            ("plans", Value::Int(plans as i64)),
            ("source_untouched", Value::Bool(true)),
        ]),
        human,
    );
    Ok(ExitCode::SUCCESS)
}

fn dump_cmd(
    cwd: &std::path::Path,
    store: Option<&std::path::Path>,
    human: bool,
) -> Result<ExitCode, Failure> {
    let dir = store_dir(&find_root(cwd), store);
    let doc = match Store::open_existing_shared(&dir).map_err(|e| Failure::new("store", e, ""))? {
        Some(opened) => opened.document().clone(),
        None => crate::store::empty_document(),
    };
    if human {
        println!("{}", crate::canon::stable_pretty(&doc));
    } else if let Value::Object(pairs) = doc {
        for (table, rows) in pairs {
            if let Value::Array(rows) = rows {
                for row in rows {
                    println!(
                        "{}",
                        stable(&crate::canon::obj(vec![
                            ("table", Value::string(table.clone())),
                            ("row", row)
                        ]))
                    );
                }
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn commit_verify_cmd(
    args: &[String],
    explicit_root: Option<&std::path::Path>,
    cwd: &std::path::Path,
    allow_home_root: bool,
    human: bool,
) -> Result<ExitCode, Failure> {
    let root = crate::compact_io::resolve_validated_root(explicit_root, cwd, allow_home_root)?;
    let opts = crate::commit_gate::options_from_cli(args, flag_value);
    let verdict = crate::commit_gate::verify_commit_phase1(&root, &opts)?;
    let ok = crate::canon::get(&verdict, "ok").and_then(crate::canon::as_bool) == Some(true);
    emit(&verdict, human);
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

fn help_value() -> Value {
    contract::ok(vec![
        (
            "usage",
            Value::string(
                "trammel GOAL | trammel <tool> | trammel ready | trammel commit-verify | trammel doctor | trammel migrate | trammel mcp",
            ),
        ),
        (
            "tools",
            Value::Array(tools::all_names().into_iter().map(Value::string).collect()),
        ),
    ])
}

fn emit(value: &Value, human: bool) {
    if human {
        println!("{}", crate::canon::stable_pretty(value));
    } else {
        println!("{}", stable(value));
    }
}

fn human_flag(args: &[String]) -> bool {
    args.iter().any(|a| a == "--human")
}

fn flag_value(args: &[String], name: &str) -> Option<String> {
    let prefix = format!("{name}=");
    for (i, arg) in args.iter().enumerate() {
        if arg == "--" {
            break;
        }
        if let Some(inline) = arg.strip_prefix(&prefix) {
            return Some(inline.to_string());
        }
        if arg == name {
            return args.get(i + 1).cloned();
        }
    }
    None
}

fn positional_args(args: &[String]) -> Vec<(usize, String)> {
    const VAL_FLAGS: &[&str] = &[
        "--project-root",
        "--root",
        "--store",
        "--scope",
        "--language",
        "--beams",
        "--export",
        "--from",
        "--write-set",
        "--commit-msg-file",
        "--commit-message",
        "--sign-timeout-s",
    ];
    let (mut out, mut i) = (Vec::new(), 0);
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            out.extend(
                args.iter()
                    .enumerate()
                    .skip(i + 1)
                    .map(|(j, s)| (j, s.clone())),
            );
            break;
        }
        if arg == "--test-cmd" {
            i += 1;
            while i < args.len() && !args[i].starts_with('-') {
                i += 1;
            }
        } else if (arg.starts_with("--") && arg.contains('='))
            || (arg.starts_with('-') && !VAL_FLAGS.contains(&arg))
        {
            i += 1;
        } else if VAL_FLAGS.contains(&arg) {
            i += 2;
        } else {
            out.push((i, arg.to_string()));
            i += 1;
        }
    }
    out
}

fn flag_words(args: &[String], name: &str) -> Option<Vec<String>> {
    let start = args.iter().position(|a| a == name)? + 1;
    let mut words = Vec::new();
    for arg in &args[start..] {
        if arg.starts_with('-') {
            break;
        }
        words.push(arg.clone());
    }
    if words.is_empty() {
        None
    } else {
        Some(words)
    }
}

fn check_mcp_args(args: &[String]) -> Result<(), Failure> {
    let (mut i, mut seen_mcp) = (0, false);
    while i < args.len() {
        let a = args[i].as_str();
        if a == "mcp" && !seen_mcp {
            seen_mcp = true;
            i += 1;
        } else if matches!(a, "-h" | "--help" | "-V" | "--version" | "--human")
            || a.starts_with("--store=")
        {
            i += 1;
        } else if a == "--store" && i + 1 < args.len() && !args[i + 1].starts_with('-') {
            i += 2;
        } else {
            return Err(Failure::usage(format!(
                "trammel mcp: unknown argument {a:?}"
            )));
        }
    }
    Ok(())
}

fn fields_request(fields: &[(String, Value)]) -> crate::planner::Request {
    let mut r = crate::planner::Request::new("", ".");
    for (k, v) in fields {
        let s = || crate::canon::as_str(v).map(String::from);
        match k.as_str() {
            "goal" => r.goal = s().unwrap_or_default(),
            "project_root" => r.root = PathBuf::from(crate::canon::as_str(v).unwrap_or(".")),
            "scope" => r.scope = s(),
            "language" => r.language = s(),
            "num_beams" => r.num_beams = crate::canon::as_i64(v).unwrap_or(3).clamp(1, 9) as usize,
            _ => {}
        }
    }
    r
}

fn parse_cli_scalar(raw: &str) -> Value {
    if let Ok(n) = raw.parse::<i64>() {
        Value::Int(n)
    } else if raw == "true" {
        Value::Bool(true)
    } else if raw == "false" {
        Value::Bool(false)
    } else if let Ok(parsed) = json::parse(raw) {
        parsed
    } else {
        Value::string(raw.to_string())
    }
}

fn object_args(args: &[String], skip_idx: Option<usize>) -> Value {
    let (mut pairs, mut i) = (Vec::new(), 0);
    while i < args.len() {
        if skip_idx == Some(i) {
            i += 1;
            continue;
        }
        if let Some(rest) = args[i].strip_prefix("--") {
            if let Some((k, v)) = rest.split_once('=') {
                pairs.push((k.replace('-', "_"), parse_cli_scalar(v)));
            } else if i + 1 < args.len() && !args[i + 1].starts_with('-') && skip_idx != Some(i + 1)
            {
                pairs.push((rest.replace('-', "_"), parse_cli_scalar(&args[i + 1])));
                i += 1;
            } else {
                pairs.push((rest.replace('-', "_"), Value::Bool(true)));
            }
        }
        i += 1;
    }
    Value::Object(pairs)
}

fn read_stdin_goal() -> Result<String, Failure> {
    let mut buf = String::new();
    io::stdin()
        .read_to_string(&mut buf)
        .map_err(|e| Failure::new("stdin", e.to_string(), ""))?;
    if let Ok(value) = json::parse(buf.trim()) {
        if let Some(goal) = crate::canon::get(&value, "goal").and_then(crate::canon::as_str) {
            return Ok(goal.to_string());
        }
    }
    Ok(buf.trim().to_string())
}
