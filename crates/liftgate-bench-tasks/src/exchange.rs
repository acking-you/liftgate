use super::{Outcome, Result, checker, create_new, workspace::SETUPS};
use liftgate_bench_core::{Catalog, Task, now_ms};
use liftgate_state_file::write_json_private;
use serde_json::json;
use std::{fs, path::Path};

pub fn pack(dir: &Path, tasks: &[&Task], catalog: &Catalog) -> Result<()> {
    create_new(dir)?;
    for task in tasks {
        let root = dir.join(&task.id);
        let metadata = json!({"metadata":{
            "id":task.id,"title":task.title,"language":if task.web(){"TypeScript"}else{"Rust"},
            "category":task.category,"difficulty":task.difficulty,"suite":task.suite,
            "repository":"https://github.com/acking-you/liftgate","base_commit":catalog.base,"scope":task.scope_path()
        }});
        fs::create_dir_all(root.join("environment"))?;
        fs::create_dir(root.join("tests"))?;
        fs::write(root.join("task.toml"), toml::to_string(&metadata)?)?;
        fs::write(
            root.join("instruction.md"),
            format!("{}\n", task.instruction),
        )?;
        let empty = Default::default();
        write_json_private(
            &root.join("environment/setup.json"),
            SETUPS.get(&task.id).unwrap_or(&empty),
        )?;
        write_json_private(&root.join("tests/checks.json"), &task.labels)?;
        write_json_private(
            &root.join("tests/rubric.json"),
            &json!({"id":catalog.rubric.id,"points":catalog.rubric.points,"rule":catalog.rubric.rule,"initial":task.initial}),
        )?;
        fs::write(
            root.join(if task.web() {
                "tests/check.ts"
            } else {
                "tests/check.rs"
            }),
            checker(&task.id)?,
        )?;
    }
    Ok(())
}

/// CTRF uses a single measured test per task. No individual check timings are inferred.
pub fn write_results(dir: &Path, task: &Task, out: &Outcome, start: u64) -> Result<()> {
    let stop = now_ms();
    create_new(dir)?;
    let done = out.resolved();
    let reward = u8::from(done);
    let capability = out.checks.grade(task, out.scope_ok && out.build);
    write_json_private(
        &dir.join("reward.json"),
        &json!({"task":task.id,"checks":out.checks,
        "scope_ok":out.scope_ok,"build":out.build,"resolved":done,"reward":reward,"capability":capability,
        "pass_fraction": f64::from(out.checks.passes())/6.0}),
    )?;
    let mut test = json!({
        "name":format!("{} {}",task.id,task.title),
        "status":if done{"passed"}else{"failed"},
        "duration":stop.saturating_sub(start),
        "extra":{"liftgate.build":out.build,"liftgate.checks":out.checks,"liftgate.capability":capability}
    });
    if !done {
        let message = if !out.scope_ok {
            "Missing or out-of-scope patch".into()
        } else if !out.build {
            "Build failed".into()
        } else {
            task.labels
                .iter()
                .zip(out.checks.bits().bytes())
                .filter_map(|(label, bit)| (bit == b'0').then_some(label.as_str()))
                .collect::<Vec<_>>()
                .join(", ")
        };
        test["message"] = message.into();
    }
    write_json_private(
        &dir.join("ctrf.json"),
        &json!({
            "reportFormat":"CTRF","specVersion":"0.4.0",
            "results":{"tool":{"name":"Liftgate Bench"},"tests":[test],"summary":{
                "tests":1,"passed":reward,"failed":1-reward,"skipped":0,"pending":0,"other":0,"start":start,"stop":stop
            }}
        }),
    )?;
    Ok(())
}
