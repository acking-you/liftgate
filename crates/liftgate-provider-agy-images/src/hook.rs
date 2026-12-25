//! What `agy` may draw with. Its image tool opens any picture on this machine that a prompt names,
//! whatever the permission rules say, and its main agent can start others than the one that draws,
//! such as one for the browser here. So `agy` asks the gateway's binary before it does either.

use std::{
    ffi::OsStr,
    io::{self, Read},
    iter,
    path::{Path, PathBuf},
    process::Command,
};

use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::Error;

/// The hidden command of the gateway's binary that answers.
pub const COMMAND: &str = "__agy-image-hook";
/// Before 1.5.27 `agy` went on with these calls although a hook refused them. Until 1.5.30 it refused
/// the ones that a hook allows.
pub const OLDEST_AGY: [u64; 3] = [1, 5, 30];
/// `agy` lets the call through when the answer takes longer. A drawing has a limit of its own.
const TIMEOUT_SECS: u32 = 3_600;
const PAINTER: &str = "image-generator";

/// Has `agy` ask `helper` about each call in the workspace of one drawing.
pub(crate) fn install(agy: &mut Command, workspace: &Path, helper: &Path) -> Result<(), Error> {
    if cfg!(target_os = "linux") {
        // Otherwise `agy` also loads what anyone puts into `/tmp`.
        std::fs::write(workspace.join(".git"), "")?;
    }
    let dir = workspace.join(".agents");
    std::fs::create_dir(&dir)?;
    std::fs::write(dir.join("deny.json"), refusal().to_string())?;
    // `agy` runs this with `sh` or `cmd.exe` in `dir`, and lets a call through if it fails. The two
    // quote a path in different ways, so the binary is on `PATH` and the refusal in a file. A name
    // that needs quotes would make the whole line fail.
    let plain = |name: &&str| {
        name.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    };
    let name = helper.file_name().and_then(OsStr::to_str).filter(plain);
    let (Some(bin), Some(name), true) = (helper.parent(), name, helper.is_file()) else {
        return Err(Error::Helper(helper.to_owned()));
    };
    let show = if cfg!(windows) { "type" } else { "cat" };
    let command = format!("{name} {COMMAND} || {show} deny.json");
    let hooks = json!({"liftgate": {"PreToolUse": [{
        "matcher": "generate_image|invoke_subagent",
        "hooks": [{"command": command, "timeout": TIMEOUT_SECS}],
    }]}});
    std::fs::write(dir.join("hooks.json"), hooks.to_string())?;
    let inherited = agy
        .get_envs()
        .find(|(key, _)| *key == "PATH")
        .map_or_else(
            || std::env::var_os("PATH"),
            |(_, path)| path.map(Into::into),
        )
        .unwrap_or_default();
    let path = iter::once(bin.to_owned()).chain(std::env::split_paths(&inherited));
    agy.env(
        "PATH",
        std::env::join_paths(path).map_err(io::Error::other)?,
    );
    Ok(())
}

/// The answer to what `agy` says on `input` about a call. `dir` is where the hook runs.
#[must_use]
pub fn answer(input: impl Read, dir: &Path) -> Value {
    match serde_json::from_reader::<_, Hook>(input) {
        Ok(hook) if hook.is_allowed(dir) => json!({}),
        Ok(_) | Err(_) => refusal(),
    }
}

fn refusal() -> Value {
    json!({
        "decision": "deny",
        "reason": "Only pictures that came with the request, or that you drew for it, can be used, and only the image-generator subagent.",
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Hook {
    /// `<data>/brain/<conversation>`, where `agy` keeps the pictures of a conversation.
    artifact_directory_path: PathBuf,
    conversation_id: Uuid,
    /// The conversation of the main agent. Its subagents draw into the directory of this one.
    root_conversation_id: Option<Uuid>,
    tool_call: ToolCall,
}

#[derive(Deserialize)]
struct ToolCall {
    name: String,
    args: Args,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Args {
    image_paths: Option<Vec<PathBuf>>,
    type_name: Option<String>,
}

impl Hook {
    fn is_allowed(&self, dir: &Path) -> bool {
        let args = &self.tool_call.args;
        match self.tool_call.name.as_str() {
            "invoke_subagent" => args.type_name.as_deref() == Some(PAINTER),
            "generate_image" => {
                // The references are next to the directory of the hook.
                let Some(workspace) = dir.parent() else {
                    return false;
                };
                let own: Vec<_> = [Some(self.conversation_id), self.root_conversation_id]
                    .into_iter()
                    .flatten()
                    .map(|id| self.artifact_directory_path.with_file_name(id.to_string()))
                    .chain([workspace.to_owned()])
                    .filter_map(|dir| dir.canonicalize().ok())
                    .collect();
                args.image_paths.iter().flatten().all(|picture| {
                    workspace
                        .join(picture)
                        .canonicalize()
                        .is_ok_and(|picture| own.iter().any(|dir| picture.parent() == Some(dir)))
                })
            }
            _ => false,
        }
    }
}
