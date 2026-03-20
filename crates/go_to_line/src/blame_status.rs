use anyhow::Context as _;
use editor::{Editor, EditorEvent, ToPoint as _};
use gpui::{ClipboardItem, Corner, Entity, Subscription, Task};
use project::ProjectItem as _;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use ui::{
    Button, ButtonCommon, Context, ContextMenu, IntoElement, LabelSize, ParentElement,
    PopoverMenu, Render, Tooltip, Window, div,
};
use util::command::new_command;
use workspace::{StatusItemView, item::ItemHandle};

pub struct BlameStatus {
    blame_info: Option<String>,
    current_entry: Option<BlameEntry>,
    cached_annotations: Option<CachedAnnotations>,
    _observe_active_editor: Option<Subscription>,
    load_task: Task<()>,
}

#[derive(Clone, Debug)]
struct BlameEntry {
    author: String,
    date: String,
    summary: String,
    commit_id: Option<String>,
    relative_path: Option<String>,
    line: u32,
    github_remote: Option<String>,
}

struct CachedAnnotations {
    lines: HashMap<u32, BlameEntry>,
    github_remote: Option<String>,
    relative_path: Option<String>,
    working_directory: PathBuf,
    file_abs_path: PathBuf,
    is_jj: bool,
}

impl BlameStatus {
    pub fn new() -> Self {
        Self {
            blame_info: None,
            current_entry: None,
            cached_annotations: None,
            _observe_active_editor: None,
            load_task: Task::ready(()),
        }
    }

    fn load_annotations(
        &mut self,
        editor: &Entity<Editor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor_weak = editor.downgrade();
        self.cached_annotations = None;
        self.blame_info = None;
        self.current_entry = None;

        self.load_task = cx.spawn_in(window, async move |this, cx| {
            let Some((file_path, working_directory, relative_path)) =
                editor_weak
                    .update(cx, |editor, cx| {
                        let (_, buffer, _) = editor.active_excerpt(cx)?;
                        let buffer = buffer.read(cx);
                        let project_path = buffer.project_path(cx)?;
                        let project = editor.project()?.read(cx);
                        let file_path = project.absolute_path(&project_path, cx)?;
                        let worktree =
                            project.worktree_for_id(project_path.worktree_id, cx)?;
                        let working_directory = worktree.read(cx).abs_path().to_path_buf();
                        let relative_path = project_path.path.as_unix_str().to_string();
                        Some((file_path, working_directory, relative_path))
                    })
                    .ok()
                    .flatten()
            else {
                return;
            };

            let file_path_bg = file_path.clone();
            let working_directory_bg = working_directory.clone();
            let result: anyhow::Result<(HashMap<u32, BlameEntry>, bool, Option<String>)> = cx
                .background_executor()
                .spawn(async move {
                    let (annotations, is_jj) =
                        load_all_annotations(&file_path_bg, &working_directory_bg).await?;
                    let github_remote =
                        detect_github_remote(&working_directory_bg).await.ok();
                    Ok((annotations, is_jj, github_remote))
                })
                .await;

            let Some((lines, is_jj, github_remote)) = result.ok() else {
                return;
            };

            let current_line = editor_weak
                .update(cx, |editor, cx| {
                    let snapshot = editor.buffer().read(cx).snapshot(cx);
                    let head = editor.selections.newest_anchor().head();
                    head.to_point(&snapshot).row + 1
                })
                .ok();

            this.update(cx, |this, cx| {
                let current_entry = current_line.and_then(|line| {
                    let mut entry = lines.get(&line)?.clone();
                    entry.relative_path = Some(relative_path.clone());
                    entry.line = line;
                    entry.github_remote = github_remote.clone();
                    Some(entry)
                });
                this.blame_info = current_entry.as_ref().map(format_status_text);
                this.current_entry = current_entry;
                this.cached_annotations = Some(CachedAnnotations {
                    lines,
                    github_remote,
                    relative_path: Some(relative_path),
                    working_directory: working_directory.clone(),
                    file_abs_path: file_path.clone(),
                    is_jj,
                });
                cx.notify();
            })
            .ok();
        });
    }

    fn update_line(
        &mut self,
        editor: &Entity<Editor>,
        cx: &mut Context<Self>,
    ) {
        let Some(cache) = &self.cached_annotations else {
            return;
        };

        let head = editor.read(cx).selections.newest_anchor().head();
        let snapshot = editor.read(cx).buffer().read(cx).snapshot(cx);
        let line = head.to_point(&snapshot).row + 1;

        let current_entry = cache.lines.get(&line).map(|entry| {
            let mut entry = entry.clone();
            entry.relative_path = cache.relative_path.clone();
            entry.line = line;
            entry.github_remote = cache.github_remote.clone();
            entry
        });
        let new_info = current_entry.as_ref().map(format_status_text);

        if new_info != self.blame_info {
            self.blame_info = new_info;
            self.current_entry = current_entry;
            cx.notify();
        }
    }
}

fn format_status_text(entry: &BlameEntry) -> String {
    let ago = time_ago(&entry.date);
    format!("{} ({})", entry.author, ago)
}

fn time_ago(datetime_str: &str) -> String {
    if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(datetime_str, "%Y-%m-%dT%H:%M:%S") {
        let now = chrono::Local::now().naive_local();
        let duration = now - dt;
        let total_minutes = duration.num_minutes();

        if total_minutes < 0 {
            return datetime_str.to_string();
        }
        if total_minutes < 1 {
            return "just now".to_string();
        }
        if total_minutes == 1 {
            return "1 min ago".to_string();
        }
        if total_minutes < 60 {
            return format!("{} mins ago", total_minutes);
        }

        let hours = duration.num_hours();
        if hours == 1 {
            return "1 hour ago".to_string();
        }
        if hours < 24 {
            return format!("{} hours ago", hours);
        }

        return format_days_ago(duration.num_days());
    }

    if let Ok(date) = chrono::NaiveDate::parse_from_str(datetime_str, "%Y-%m-%d") {
        let today = chrono::Local::now().date_naive();
        let days = (today - date).num_days();
        if days < 0 {
            return datetime_str.to_string();
        }
        return format_days_ago(days);
    }

    datetime_str.to_string()
}

fn format_days_ago(days: i64) -> String {
    if days == 0 {
        return "today".to_string();
    }
    if days == 1 {
        return "yesterday".to_string();
    }
    if days < 30 {
        return format!("{} days ago", days);
    }
    let months = days / 30;
    if months < 12 {
        if months == 1 {
            return "1 month ago".to_string();
        }
        return format!("{} months ago", months);
    }
    let years = days / 365;
    if years == 1 {
        return "1 year ago".to_string();
    }
    format!("{} years ago", years)
}

fn github_permalink_from_parts(
    remote: &str,
    commit_id: &str,
    relative_path: &str,
    line: u32,
) -> String {
    format!("{}/blob/{}/{}#L{}", remote, commit_id, relative_path, line)
}

fn fetch_jj_line_id(
    working_directory: &Path,
    file_path: &Path,
    line: u32,
    template: &str,
) -> Option<String> {
    let output = std::process::Command::new("jj")
        .current_dir(working_directory)
        .args(["file", "annotate", "-T", template])
        .arg(file_path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8(output.stdout).ok()?;
    for out_line in stdout.lines() {
        let parts: Vec<&str> = out_line.splitn(2, '\t').collect();
        if parts.len() == 2 {
            if let Ok(n) = parts[0].parse::<u32>() {
                if n == line {
                    return Some(parts[1].to_string());
                }
            }
        }
    }
    None
}

async fn detect_github_remote(working_directory: &PathBuf) -> anyhow::Result<String> {
    let mut command = new_command("git");
    command.current_dir(working_directory);
    command.args(["--no-pager", "remote", "get-url", "origin"]);

    let output = command.output().await.context("getting git remote")?;
    if !output.status.success() {
        anyhow::bail!("git remote get-url failed");
    }

    let url = String::from_utf8(output.stdout)?.trim().to_string();
    parse_github_url(&url).context("not a GitHub remote")
}

fn parse_github_url(url: &str) -> Option<String> {
    // Handle SSH: git@github.com:owner/repo.git
    if let Some(rest) = url.strip_prefix("git@github.com:") {
        let repo = rest.trim_end_matches(".git");
        return Some(format!("https://github.com/{}", repo));
    }
    // Handle HTTPS: https://github.com/owner/repo.git
    if url.contains("github.com") {
        let url = url.trim_end_matches(".git");
        if url.starts_with("https://") || url.starts_with("http://") {
            return Some(url.to_string());
        }
    }
    None
}

async fn load_all_annotations(
    file_path: &PathBuf,
    working_directory: &PathBuf,
) -> anyhow::Result<(HashMap<u32, BlameEntry>, bool)> {
    if let Ok(result) = load_jj_annotations(file_path, working_directory).await {
        return Ok((result, true));
    }
    load_git_annotations(file_path, working_directory)
        .await
        .map(|lines| (lines, false))
}

async fn load_jj_annotations(
    file_path: &PathBuf,
    working_directory: &PathBuf,
) -> anyhow::Result<HashMap<u32, BlameEntry>> {
    // Output: line_number \t author \t datetime \t description
    let template = concat!(
        r#"line_number ++ "\t" ++ "#,
        r#"commit.author().name() ++ "\t" ++ "#,
        r#"commit.author().timestamp().local().format("%Y-%m-%dT%H:%M:%S") ++ "\t" ++ "#,
        r#"commit.description().split("\n").first() ++ "\n""#,
    );

    let mut command = new_command("jj");
    command.current_dir(working_directory);
    command.args(["file", "annotate", "-T", template]);
    command.arg(file_path);

    let output = command.output().await.context("running jj file annotate")?;
    if !output.status.success() {
        anyhow::bail!(
            "jj file annotate failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let stdout = String::from_utf8(output.stdout).context("jj output not utf8")?;
    parse_jj_annotations(&stdout)
}

fn parse_jj_annotations(output: &str) -> anyhow::Result<HashMap<u32, BlameEntry>> {
    let mut lines = HashMap::new();

    for line in output.lines() {
        let parts: Vec<&str> = line.splitn(4, '\t').collect();
        if parts.len() < 4 {
            continue;
        }
        let line_number: u32 = match parts[0].parse() {
            Ok(n) => n,
            Err(_) => continue,
        };

        lines.insert(line_number, BlameEntry {

            commit_id: None,
            author: parts[1].to_string(),
            date: parts[2].to_string(),
            summary: parts[3].to_string(),
            relative_path: None,
            line: line_number,
            github_remote: None,
        });
    }

    if lines.is_empty() {
        anyhow::bail!("no annotations from jj");
    }

    Ok(lines)
}

async fn load_git_annotations(
    file_path: &PathBuf,
    working_directory: &PathBuf,
) -> anyhow::Result<HashMap<u32, BlameEntry>> {
    let mut command = new_command("git");
    command.current_dir(working_directory);
    command.args(["--no-pager", "blame", "--porcelain"]);
    command.arg(file_path);

    let output = command.output().await.context("running git blame")?;
    if !output.status.success() {
        anyhow::bail!(
            "git blame failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let stdout = String::from_utf8(output.stdout).context("git output not utf8")?;
    parse_git_blame_porcelain(&stdout)
}

fn parse_git_blame_porcelain(output: &str) -> anyhow::Result<HashMap<u32, BlameEntry>> {
    let mut lines = HashMap::new();
    let mut current_line: Option<u32> = None;
    let mut current_sha = String::new();
    let mut author = String::new();
    let mut date = String::new();
    let mut summary = String::new();

    for line in output.lines() {
        if line.starts_with('\t') {
            if let Some(line_num) = current_line.take() {
                lines.insert(line_num, BlameEntry {
                    author: author.clone(),
                    date: date.clone(),
                    summary: summary.clone(),
                    commit_id: Some(current_sha.clone()),
        
                    relative_path: None,
                    line: line_num,
                    github_remote: None,
                });
            }
        } else if let Some(value) = line.strip_prefix("author ") {
            author = value.to_string();
        } else if let Some(value) = line.strip_prefix("author-time ") {
            if let Ok(timestamp) = value.parse::<i64>() {
                if let Some(dt) = chrono::DateTime::from_timestamp(timestamp, 0) {
                    date = dt
                        .with_timezone(&chrono::Local)
                        .format("%Y-%m-%dT%H:%M:%S")
                        .to_string();
                }
            }
        } else if let Some(value) = line.strip_prefix("summary ") {
            summary = value.to_string();
        } else if !line.starts_with("author-")
            && !line.starts_with("committer")
            && !line.starts_with("filename")
            && !line.starts_with("previous")
            && !line.starts_with("boundary")
        {
            let parts: Vec<&str> = line.split(' ').collect();
            if parts.len() >= 3 {
                current_sha = parts[0].to_string();
                if let Ok(final_line) = parts[2].parse::<u32>() {
                    current_line = Some(final_line);
                }
            }
        }
    }

    if lines.is_empty() {
        anyhow::bail!("no annotations from git blame");
    }

    Ok(lines)
}

impl Render for BlameStatus {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let Some(info) = self.blame_info.as_ref() else {
            return div();
        };

        let entry = self.current_entry.clone();
        let jj_context = self.cached_annotations.as_ref().and_then(|c| {
            if c.is_jj {
                Some((c.working_directory.clone(), c.file_abs_path.clone()))
            } else {
                None
            }
        });

        div().child(
            PopoverMenu::new("blame-status-menu")
                .trigger(
                    Button::new("blame-status", info.clone())
                        .label_size(LabelSize::Small)
                        .tooltip(Tooltip::text(
                            entry
                                .as_ref()
                                .map(|e| e.summary.clone())
                                .unwrap_or_default(),
                        )),
                )
                .anchor(Corner::BottomRight)
                .menu(move |window, cx| {
                    let entry = entry.clone()?;
                    let jj_context = jj_context.clone();
                    Some(ContextMenu::build(window, cx, move |mut menu, _, _| {
                        if let Some((ref working_directory, ref file_path)) = jj_context {
                            let wd = working_directory.clone();
                            let fp = file_path.clone();
                            let line = entry.line;
                            menu = menu.entry(
                                "Copy Change ID",
                                None,
                                move |_window, cx| {
                                    let template = concat!(
                                        r#"line_number ++ "\t" ++ "#,
                                        r#"commit.change_id().shortest() ++ "\n""#,
                                    );
                                    if let Some(id) =
                                        fetch_jj_line_id(&wd, &fp, line, template)
                                    {
                                        cx.write_to_clipboard(ClipboardItem::new_string(id));
                                    }
                                },
                            );

                            let wd = working_directory.clone();
                            let fp = file_path.clone();
                            let line = entry.line;
                            menu = menu.entry(
                                "Copy Commit ID",
                                None,
                                move |_window, cx| {
                                    let template = concat!(
                                        r#"line_number ++ "\t" ++ "#,
                                        r#"commit.commit_id().short() ++ "\n""#,
                                    );
                                    if let Some(id) =
                                        fetch_jj_line_id(&wd, &fp, line, template)
                                    {
                                        cx.write_to_clipboard(ClipboardItem::new_string(id));
                                    }
                                },
                            );
                        } else if let Some(commit_id) = &entry.commit_id {
                            let commit_id = commit_id.clone();
                            menu = menu.entry(
                                "Copy Commit ID",
                                None,
                                move |_window, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        commit_id.clone(),
                                    ));
                                },
                            );
                        }
                        if entry.github_remote.is_some() && entry.relative_path.is_some() {
                            if let Some(commit_id) = entry.commit_id.clone() {
                                let permalink = github_permalink_from_parts(
                                    entry.github_remote.as_ref().unwrap(),
                                    &commit_id,
                                    entry.relative_path.as_ref().unwrap(),
                                    entry.line,
                                );
                                menu = menu.entry(
                                    "Copy GitHub Permalink",
                                    None,
                                    move |_window, cx| {
                                        cx.write_to_clipboard(
                                            ClipboardItem::new_string(permalink.clone()),
                                        );
                                    },
                                );
                            } else if let Some((ref working_directory, ref file_path)) =
                                jj_context
                            {
                                let wd = working_directory.clone();
                                let fp = file_path.clone();
                                let line = entry.line;
                                let remote = entry.github_remote.clone().unwrap();
                                let rel_path = entry.relative_path.clone().unwrap();
                                menu = menu.entry(
                                    "Copy GitHub Permalink",
                                    None,
                                    move |_window, cx| {
                                        let template = concat!(
                                            r#"line_number ++ "\t" ++ "#,
                                            r#"commit.commit_id().short() ++ "\n""#,
                                        );
                                        if let Some(commit_id) =
                                            fetch_jj_line_id(&wd, &fp, line, template)
                                        {
                                            let permalink = github_permalink_from_parts(
                                                &remote, &commit_id, &rel_path, line,
                                            );
                                            cx.write_to_clipboard(
                                                ClipboardItem::new_string(permalink),
                                            );
                                        }
                                    },
                                );
                            }
                        }
                        menu
                    }))
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_git_blame_porcelain() {
        let output = "\
abc1234def5678901234567890123456789012 1 1 3
author Alice
author-mail <alice@example.com>
author-time 1700000000
author-tz +0000
committer Alice
committer-mail <alice@example.com>
committer-time 1700000000
committer-tz +0000
summary Initial commit
filename src/main.rs
\tfn main() {
abc1234def5678901234567890123456789012 1 2
\t    println!(\"hello\");
abc1234def5678901234567890123456789012 1 3
\t}
def5678abc1234567890123456789012345678 4 4 2
author Bob
author-mail <bob@example.com>
author-time 1710000000
author-tz +0000
committer Bob
committer-mail <bob@example.com>
committer-time 1710000000
committer-tz +0000
summary Add feature
filename src/main.rs
\tfn feature() {
def5678abc1234567890123456789012345678 4 5
\t}
";

        let result = parse_git_blame_porcelain(output).unwrap();

        assert_eq!(result.len(), 5);

        let line1 = &result[&1];
        assert_eq!(line1.author, "Alice");
        // Date is now a full datetime in local time
        assert!(line1.date.starts_with("2023-11-1"));
        assert!(line1.date.contains('T'));
        assert_eq!(line1.summary, "Initial commit");
        assert_eq!(
            line1.commit_id.as_deref(),
            Some("abc1234def5678901234567890123456789012")
        );

        let line4 = &result[&4];
        assert_eq!(line4.author, "Bob");
        assert_eq!(line4.summary, "Add feature");
        assert_eq!(
            line4.commit_id.as_deref(),
            Some("def5678abc1234567890123456789012345678")
        );

        // Lines 2 and 3 should share the same commit info as line 1
        assert_eq!(result[&2].author, "Alice");
        assert_eq!(result[&3].author, "Alice");
        assert_eq!(result[&5].author, "Bob");
    }

    #[test]
    fn test_parse_git_blame_porcelain_empty() {
        let result = parse_git_blame_porcelain("");
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_jj_annotations() {
        let output = "\
1\tAlice\t2024-01-15T10:30:00\tInitial commit
2\tAlice\t2024-01-15T10:30:00\tInitial commit
3\tBob\t2024-03-20T14:00:00\tAdd feature
";

        let result = parse_jj_annotations(output).unwrap();

        assert_eq!(result.len(), 3);

        let line1 = &result[&1];
        assert!(line1.commit_id.is_none());
        assert_eq!(line1.author, "Alice");
        assert_eq!(line1.date, "2024-01-15T10:30:00");
        assert_eq!(line1.summary, "Initial commit");

        let line3 = &result[&3];
        assert_eq!(line3.author, "Bob");
        assert_eq!(line3.date, "2024-03-20T14:00:00");
        assert_eq!(line3.summary, "Add feature");
    }

    #[test]
    fn test_parse_jj_annotations_empty() {
        let result = parse_jj_annotations("");
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_jj_annotations_with_tabs_in_description() {
        let output = "1\tAlice\t2024-01-15T10:30:00\tFix bug\twith tabs\n";
        let result = parse_jj_annotations(output).unwrap();
        let line1 = &result[&1];
        // splitn(4, '\t') means the 4th part captures everything after the 3rd tab
        assert_eq!(line1.summary, "Fix bug\twith tabs");
    }

    #[test]
    fn test_parse_github_url_ssh() {
        assert_eq!(
            parse_github_url("git@github.com:owner/repo.git"),
            Some("https://github.com/owner/repo".to_string()),
        );
    }

    #[test]
    fn test_parse_github_url_ssh_no_suffix() {
        assert_eq!(
            parse_github_url("git@github.com:owner/repo"),
            Some("https://github.com/owner/repo".to_string()),
        );
    }

    #[test]
    fn test_parse_github_url_https() {
        assert_eq!(
            parse_github_url("https://github.com/owner/repo.git"),
            Some("https://github.com/owner/repo".to_string()),
        );
    }

    #[test]
    fn test_parse_github_url_https_no_suffix() {
        assert_eq!(
            parse_github_url("https://github.com/owner/repo"),
            Some("https://github.com/owner/repo".to_string()),
        );
    }

    #[test]
    fn test_parse_github_url_non_github() {
        assert_eq!(parse_github_url("git@gitlab.com:owner/repo.git"), None);
        assert_eq!(
            parse_github_url("https://gitlab.com/owner/repo.git"),
            None
        );
    }

    #[test]
    fn test_github_permalink_from_parts() {
        assert_eq!(
            github_permalink_from_parts(
                "https://github.com/owner/repo",
                "abc123",
                "src/main.rs",
                42,
            ),
            "https://github.com/owner/repo/blob/abc123/src/main.rs#L42",
        );
    }

    #[test]
    fn test_format_status_text() {
        let entry = BlameEntry {
            author: "Alice".to_string(),
            date: "2020-01-01T12:00:00".to_string(),
            summary: "test".to_string(),
            commit_id: None,

            relative_path: None,
            line: 1,
            github_remote: None,
        };
        let text = format_status_text(&entry);
        assert!(text.starts_with("Alice ("));
        assert!(text.ends_with(')'));
    }

    #[test]
    fn test_time_ago_just_now() {
        let now = chrono::Local::now()
            .naive_local()
            .format("%Y-%m-%dT%H:%M:%S")
            .to_string();
        assert_eq!(time_ago(&now), "just now");
    }

    #[test]
    fn test_time_ago_minutes() {
        let dt = chrono::Local::now().naive_local() - chrono::Duration::minutes(10);
        let datetime_str = dt.format("%Y-%m-%dT%H:%M:%S").to_string();
        assert_eq!(time_ago(&datetime_str), "10 mins ago");
    }

    #[test]
    fn test_time_ago_one_min() {
        let dt = chrono::Local::now().naive_local() - chrono::Duration::minutes(1);
        let datetime_str = dt.format("%Y-%m-%dT%H:%M:%S").to_string();
        assert_eq!(time_ago(&datetime_str), "1 min ago");
    }

    #[test]
    fn test_time_ago_hours() {
        let dt = chrono::Local::now().naive_local() - chrono::Duration::hours(3);
        let datetime_str = dt.format("%Y-%m-%dT%H:%M:%S").to_string();
        assert_eq!(time_ago(&datetime_str), "3 hours ago");
    }

    #[test]
    fn test_time_ago_one_hour() {
        let dt = chrono::Local::now().naive_local() - chrono::Duration::hours(1);
        let datetime_str = dt.format("%Y-%m-%dT%H:%M:%S").to_string();
        assert_eq!(time_ago(&datetime_str), "1 hour ago");
    }

    #[test]
    fn test_time_ago_yesterday() {
        let dt = chrono::Local::now().naive_local() - chrono::Duration::days(1);
        let datetime_str = dt.format("%Y-%m-%dT%H:%M:%S").to_string();
        assert_eq!(time_ago(&datetime_str), "yesterday");
    }

    #[test]
    fn test_time_ago_days() {
        let dt = chrono::Local::now().naive_local() - chrono::Duration::days(15);
        let datetime_str = dt.format("%Y-%m-%dT%H:%M:%S").to_string();
        assert_eq!(time_ago(&datetime_str), "15 days ago");
    }

    #[test]
    fn test_time_ago_months() {
        let dt = chrono::Local::now().naive_local() - chrono::Duration::days(90);
        let datetime_str = dt.format("%Y-%m-%dT%H:%M:%S").to_string();
        assert_eq!(time_ago(&datetime_str), "3 months ago");
    }

    #[test]
    fn test_time_ago_years() {
        let dt = chrono::Local::now().naive_local() - chrono::Duration::days(800);
        let datetime_str = dt.format("%Y-%m-%dT%H:%M:%S").to_string();
        assert_eq!(time_ago(&datetime_str), "2 years ago");
    }

    #[test]
    fn test_time_ago_date_only_fallback() {
        let date = (chrono::Local::now().date_naive() - chrono::Duration::days(15))
            .format("%Y-%m-%d")
            .to_string();
        assert_eq!(time_ago(&date), "15 days ago");
    }

    #[test]
    fn test_time_ago_invalid_date() {
        assert_eq!(time_ago("not-a-date"), "not-a-date");
    }
}

impl StatusItemView for BlameStatus {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = active_pane_item.and_then(|item| item.act_as::<Editor>(cx)) {
            self._observe_active_editor = Some(cx.subscribe_in(
                &editor,
                window,
                |blame_status, editor, event, _window, cx| match event {
                    EditorEvent::SelectionsChanged { .. } => {
                        blame_status.update_line(editor, cx);
                    }
                    _ => {}
                },
            ));
            self.load_annotations(&editor, window, cx);
        } else {
            self.blame_info = None;
            self.current_entry = None;
            self.cached_annotations = None;
            self._observe_active_editor = None;
        }

        cx.notify();
    }
}
