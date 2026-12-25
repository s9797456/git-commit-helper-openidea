use openidea_plugin::{Error, Invocation, NotificationLevel, Plugin, host, register_plugin};
use openidea_plugin::HttpRequest;
use serde_json::{json, Value};

#[derive(Default)]
pub struct Main;

impl Plugin for Main {
    fn run_command(&mut self, id: &str, ctx: &Invocation, _arg: Option<&str>) -> Result<Option<String>, Error> {
        if id != "flow" { return Err(format!("unknown command {id}").into()); }
        flow(ctx)
    }
}

register_plugin!(Main);

fn ask(prompt: &str, default: Option<&str>) -> Result<String, Error> {
    match host::input(prompt, default)? {
        Some(value) => Ok(value.trim().to_string()),
        None => Err("Cancelled".into()),
    }
}

fn ask_multi(prompt: &str, default: Option<&str>) -> Result<String, Error> {
    match host::input_multiline(prompt, default)? {
        Some(value) => Ok(value.trim().to_string()),
        None => Err("Cancelled".into()),
    }
}

fn git(project: &openidea_plugin::host::Project, root: &str, args: &[String]) -> Result<String, Error> {
    let mut all = vec!["-C".to_string(), root.to_string()];
    all.extend(args.iter().cloned());
    let out = project.run_process("git", &all, None)?;
    if out.status == Some(0) { Ok(out.stdout.trim().to_string()) }
    else {
        let detail = if out.stderr.trim().is_empty() { out.stdout.trim() } else { out.stderr.trim() };
        Err(format!("git {} failed: {}", args.join(" "), detail).into())
    }
}

fn git_lines(text: &str) -> Vec<String> {
    text.lines().map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

fn valid_ref(name: &str, branch: bool) -> bool {
    let n = name.trim();
    if n.is_empty() || n.len() > 240 { return false; }
    if n.starts_with('-') || n.starts_with('/') || n.ends_with('/') || n.ends_with('.') { return false; }
    if n.contains("..") || n.contains("//") || n.contains("@{") || n.contains('\\') { return false; }
    if n.ends_with(".lock") { return false; }
    if n.chars().any(|c| c.is_whitespace() || "~^:?*[]".contains(c)) { return false; }
    if branch && n == "@" { return false; }
    true
}

fn parse_object(raw: &str) -> Value {
    let text = raw.trim().trim_start_matches('\x60').trim_end_matches('\x60').trim();
    let start = text.find('{');
    let end = text.rfind('}');
    if let (Some(a), Some(b)) = (start, end) {
        if b > a {
            if let Ok(v) = serde_json::from_str::<Value>(&text[a..=b]) { return v; }
        }
    }
    serde_json::from_str(text).unwrap_or(Value::Null)
}

fn str_field(v: &Value, keys: &[&str]) -> String {
    for k in keys {
        if let Some(s) = v.get(*k).and_then(Value::as_str) {
            return s.trim().to_string();
        }
    }
    String::new()
}

fn stored(key: &str, default: &str) -> String {
    host::storage::get(key).ok().flatten().unwrap_or_else(|| default.to_string())
}

fn call_provider(provider: &str, model: &str, prompt: &str) -> Result<String, Error> {
    let body = match provider {
        "anthropic" => json!({
            "model": model, "max_tokens": 4096,
            "messages": [{"role": "user", "content": prompt}]
        }),
        "gemini" => json!({
            "contents": [{"role": "user", "parts": [{"text": prompt}]}],
            "generationConfig": {"maxOutputTokens": 4096}
        }),
        _ => json!({
            "model": model, "max_tokens": 4096, "temperature": 0.2,
            "messages": [{"role": "user", "content": prompt}]
        }),
    };
    let body_bytes = serde_json::to_vec(&body).map_err(|e| e.to_string())?;
    let request = if provider == "anthropic" {
        HttpRequest::post("https://api.anthropic.com/v1/messages", body_bytes)
            .header("content-type", "application/json")
            .header("x-api-key", "{{secret:apiKey}}")
            .header("anthropic-version", "2023-06-01")
    } else if provider == "gemini" {
        let url = format!("https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent", model);
        HttpRequest::post(&url, body_bytes)
            .header("content-type", "application/json")
            .header("x-goog-api-key", "{{secret:apiKey}}")
    } else {
        HttpRequest::post("https://api.openai.com/v1/chat/completions", body_bytes)
            .header("content-type", "application/json")
            .header("authorization", "Bearer {{secret:apiKey}}")
    };
    let response = host::fetch(&request)?;
    if !(200..300).contains(&response.status) {
        return Err(format!("LLM HTTP {}: {}", response.status, response.text().chars().take(300).collect::<String>()).into());
    }
    let value: Value = serde_json::from_str(&response.text()).map_err(|e| e.to_string())?;
    let text = if provider == "anthropic" {
        value["content"].as_array().map(|items| items.iter().filter_map(|x| x["text"].as_str()).collect::<Vec<_>>().join("" )).unwrap_or_default()
    } else if provider == "gemini" {
        value["candidates"][0]["content"]["parts"].as_array().map(|items| items.iter().filter_map(|x| x["text"].as_str()).collect::<Vec<_>>().join("" )).unwrap_or_default()
    } else {
        value["choices"][0]["message"]["content"].as_str().unwrap_or("").to_string()
    };
    if text.trim().is_empty() { return Err("LLM returned an empty response".into()); }
    Ok(text)
}

fn flow(ctx: &Invocation) -> Result<Option<String>, Error> {
    let project = ctx.project().ok_or("No project is open")?;
    let draft = host::pending_commit()?.ok_or("No Git repository in this project")?;
    let project_root = project.root()?;
    let repo_root = if let Some(c) = draft.changes.first() {
        c.repository.clone()
    } else {
        git(&project, &project_root, &["rev-parse".to_string(), "--show-toplevel".to_string()])?
    };

    let staged_only = host::confirm(
        "Change scope",
        "OK = generate from staged changes only. Cancel = use the changes included in the Commit window.",
    )?;

    let message = if !draft.message.trim().is_empty() {
        let edited = ask_multi("Commit message", Some(&draft.message))?;
        if edited.is_empty() { draft.message.trim().to_string() } else { edited }
    } else {
        ask_multi("Commit message", None)?
    };
    if message.trim().is_empty() { return Err("Commit message is empty".into()); }

    let provider = loop {
        let current = stored("provider", "openai");
        let value = ask("LLM provider: openai, anthropic, or gemini", Some(&current))?;
        if ["openai", "anthropic", "gemini"].contains(&value.as_str()) { break value; }
        host::notify(NotificationLevel::Warning, "Commit Helper", "Unsupported provider. Use openai, anthropic, or gemini.");
    };
    let model_default = match provider.as_str() { "anthropic" => "claude-3-5-sonnet-latest", "gemini" => "gemini-2.0-flash", _ => "gpt-4o-mini" };
    let model = ask("Model", Some(&stored("model", model_default)))?;
    host::storage::set("provider", &provider)?;
    host::storage::set("model", &model)?;
    if !host::secret_is_set("apiKey") {
        let key = host::input("API key (stored in the OpenIDEA secrets store)", None)?
            .ok_or("API key is required")?;
        host::secret_set("apiKey", key.trim())?;
    }

    let default_branch_examples = "feat/00.01.00\nfeat/v00.01.01\nfeat/00.02.00";
    let branch_examples = ask_multi("Branch name examples (one per line)", Some(&stored("branchExamples", default_branch_examples)))?;
    host::storage::set("branchExamples", &branch_examples)?;
    let default_tag_rules = "v00.01.00.261224.02.dev\nv00.01.00.261224.01.Beta";
    let tag_rules = ask_multi("Tag examples / rules (one per line)", Some(&stored("tagRules", default_tag_rules)))?;
    host::storage::set("tagRules", &tag_rules)?;

    let diff = if staged_only {
        git(&project, &repo_root, &["diff".to_string(), "--cached".to_string(), "--no-color".to_string()])?
    } else {
        let mut text = String::new();
        for c in &draft.changes {
            if let Some(d) = &c.diff { text.push_str(d); text.push('\n'); }
        }
        text
    };
    if diff.trim().is_empty() { return Err("No changes are available for LLM branch/tag suggestions".into()); }

    let branches = git_lines(&git(&project, &repo_root, &["branch".to_string(), "--format=%(refname:short)".to_string()])?);
    let tags = git_lines(&git(&project, &repo_root, &["tag".to_string(), "--sort=-creatordate".to_string()])?);
    let branch_prompt = format!(
        "You are naming the Git branch for the current change set.\nFollow the user branch-name examples freely; do not enforce SemVer or a fixed prefix.\n\nExamples:\n{}\n\nRecent branches:\n{}\n\nCommit message:\n{}\n\nDiff:\n{}\n\nReturn STRICT JSON only: {{\"branchName\":\"...\"}}",
        branch_examples.lines().map(|x| format!("- {}", x.trim())).collect::<Vec<_>>().join("\n"),
        branches.iter().map(|x| format!("- {x}")).collect::<Vec<_>>().join("\n"),
        message, diff.chars().take(12000).collect::<String>()
    );
    let branch_raw = call_provider(&provider, &model, &branch_prompt)?;
    let branch_obj = parse_object(&branch_raw);
    let branch_suggestion = str_field(&branch_obj, &["branchName", "name", "branch"]);
    let branch_name = ask("New branch name (from the LLM; edit if needed)", Some(&branch_suggestion))?;
    if !valid_ref(&branch_name, true) { return Err("Invalid branch name".into()); }
    if branches.iter().any(|b| b == &branch_name) { return Err("Branch already exists".into()); }

    let tag_prompt = format!(
        "You are creating an annotated Git tag name and its message.\nUser tag examples/rules:\n{}\n\nExisting tags:\n{}\n\nBranch: {}\nCommit message:\n{}\n\nDiff:\n{}\n\nReturn STRICT JSON only: {{\"tagName\":\"...\",\"tagMessage\":\"...\"}}",
        tag_rules, tags.iter().map(|x| format!("- {x}")).collect::<Vec<_>>().join("\n"), branch_name,
        message, diff.chars().take(12000).collect::<String>()
    );
    let tag_raw = call_provider(&provider, &model, &tag_prompt)?;
    let tag_obj = parse_object(&tag_raw);
    let tag_name = str_field(&tag_obj, &["tagName", "tag", "name"]);
    let tag_message = str_field(&tag_obj, &["tagMessage", "message"]);

    let commit = host::confirm("Step: commit", "OK = commit the included changes on the new branch. Cancel = do not commit.")?;
    let push = host::confirm("Step: push", "OK = push the new branch and set upstream. Cancel = do not push.")?;
    let tag = host::confirm("Step: annotated tag", "OK = create and push an annotated tag. Cancel = do not tag.")?;
    if !commit && !push && !tag { return Err("No steps selected".into()); }

    let tag_name = if tag {
        let t = ask("Tag name", Some(&tag_name))?;
        if !valid_ref(&t, false) { return Err("Invalid tag name".into()); }
        if tags.iter().any(|x| x == &t) { return Err("Tag already exists".into()); }
        t
    } else { String::new() };
    let tag_message = if tag { ask_multi("Annotated tag message", Some(&tag_message))? } else { String::new() };
    let mut merge_target = String::new();
    if tag && push {
        merge_target = ask("Merge to target branch before tagging (blank = no merge)", None)?;
    }
    if !merge_target.is_empty() && !branches.iter().any(|b| b == &merge_target) {
        return Err("Merge target branch is not a local branch".into());
    }

    let remotes = git_lines(&git(&project, &repo_root, &["remote".to_string()])?);
    let remote = if remotes.iter().any(|r| r == "origin") { "origin".to_string() } else { remotes.first().cloned().unwrap_or_default() };
    if (push || tag) && remote.is_empty() { return Err("No Git remote configured".into()); }

    let summary = format!("Branch: {}\ncommit: {}\npush: {}\ntag: {}\nmerge: {}",
        branch_name, commit, push, tag, if merge_target.is_empty() { "-" } else { &merge_target });
    if !host::confirm("Commit Helper: execute?", &summary)? { return Ok(None); }

    git(&project, &repo_root, &["checkout".to_string(), "-b".to_string(), branch_name.clone()])?;
    let mut done = vec![format!("branch {branch_name}")];
    if commit {
        if staged_only {
            git(&project, &repo_root, &["commit".to_string(), "-m".to_string(), message.clone()])?;
        } else {
            let prefix = format!("{}/", repo_root.trim_end_matches('/'));
            let paths: Vec<String> = draft.changes.iter().map(|c| {
                c.path.strip_prefix(&prefix).unwrap_or(&c.path).to_string()
            }).collect();
            if paths.is_empty() { return Err("There are no included changes to commit".into()); }
            let mut add = vec!["add".to_string(), "-A".to_string(), "--".to_string()];
            add.extend(paths.iter().cloned());
            git(&project, &repo_root, &add)?;
            let mut commit_args = vec!["commit".to_string(), "-m".to_string(), message.clone(), "--".to_string()];
            commit_args.extend(paths);
            git(&project, &repo_root, &commit_args)?;
        }
        done.push("commit".to_string());
    }
    if push {
        git(&project, &repo_root, &["push".to_string(), "-u".to_string(), remote.clone(), branch_name.clone()])?;
        done.push("push".to_string());
    }
    if tag {
        if !merge_target.is_empty() {
            git(&project, &repo_root, &["checkout".to_string(), merge_target.clone()])?;
            if let Err(e) = git(&project, &repo_root, &["merge".to_string(), "--no-ff".to_string(), branch_name.clone()]) {
                let _ = git(&project, &repo_root, &["merge".to_string(), "--abort".to_string()]);
                return Err(format!("Merge failed and was aborted: {e}").into());
            }
            git(&project, &repo_root, &["push".to_string(), "-u".to_string(), remote.clone(), merge_target.clone()])?;
            done.push("merge".to_string());
        }
        git(&project, &repo_root, &["tag".to_string(), "-a".to_string(), tag_name.clone(), "-m".to_string(), tag_message.clone()])?;
        git(&project, &repo_root, &["push".to_string(), remote.clone(), format!("refs/tags/{tag_name}")])?;
        done.push("tag".to_string());
    }
    host::notify(NotificationLevel::Info, "Commit Helper", &done.join(" -> "));
    Ok(Some(done.join(" -> ")))
}
