//! 交互式变基：界面上排好顺序、选好保留 / 合并 / 删除、改好提交说明，
//! 这里生成 git 的待办列表，用 GIT_SEQUENCE_EDITOR 替换掉 git 自己生成的那份。
//! 修改提交说明用 `exec git commit --amend -F 文件`，全程不需要打开编辑器。

use crate::tr;
use crate::log::Error;
use crate::ops::{self, git, git_env};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// 一次最多处理这么多个提交
const MAX_COMMITS: usize = 500;

#[derive(Debug, Serialize)]
pub struct PlanCommit {
    pub oid: String,
    pub parents: usize,
    pub author: String,
    pub time: i64,
    pub summary: String,
    /// 完整的提交说明
    pub message: String,
}

/// 从 from（包含）到 HEAD 沿第一父提交的所有提交，旧的在前
pub fn plan(dir: &Path, from: &str) -> Result<Vec<PlanCommit>, Error> {
    if git(dir, &["merge-base", "--is-ancestor", from, "HEAD"]).is_err() {
        return Err(tr!("这个提交不在当前分支的历史上，只能从当前分支的提交开始交互式变基", "This commit isn't in the current branch's history. Interactive rebase must start from a commit on the current branch").into());
    }
    let range = if has_parent(dir, from) { format!("{from}^..HEAD") } else { "HEAD".into() };
    // 用 NUL 分隔记录，提交说明可以包含任意换行及普通控制字符。
    let out = git(dir, &["log", "-z", "--first-parent", "--reverse", "--format=%H%x1f%P%x1f%an%x1f%at%x1f%B", &range])?;
    let list: Vec<PlanCommit> = out
        .split('\0')
        .filter_map(|rec| {
            let f: Vec<&str> = rec.trim_start_matches('\n').splitn(5, '\x1f').collect();
            if f.len() < 5 {
                return None;
            }
            let message = f[4].trim_end().to_string();
            Some(PlanCommit {
                oid: f[0].to_string(),
                parents: f[1].split_whitespace().count(),
                author: f[2].to_string(),
                time: f[3].parse().unwrap_or(0),
                summary: message.lines().next().unwrap_or("").to_string(),
                message,
            })
        })
        .collect();
    if list.len() > MAX_COMMITS {
        return Err(tr!("一次最多变基 {MAX_COMMITS} 个提交，请选择更近的起点（现在是 {} 个）", "At most {MAX_COMMITS} commits can be rebased at once; pick a more recent starting point (currently {})", list.len()).into());
    }
    Ok(list)
}

fn has_parent(dir: &Path, oid: &str) -> bool {
    git(dir, &["rev-parse", "-q", "--verify", &format!("{oid}^")]).is_ok()
}

#[derive(Debug, Deserialize)]
pub struct SquashSelection {
    pub branch: String,
    pub head: String,
    /// 提交图按拓扑排序，界面传入旧 → 新的完整哈希。
    pub oids: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct SquashPlan {
    pub commits: Vec<PlanCommit>,
    pub later: usize,
    pub pushed: bool,
}

impl SquashSelection {
    // 预览和执行都从 Git 重新读取，不能用界面行号判断连续性，也不能漏掉预览后新增的提交。
    fn history(&self, dir: &Path, git_dir: &Path) -> Result<Vec<PlanCommit>, Error> {
        if self.oids.len() < 2 || self.oids.iter().any(|s| !matches!(s.len(), 40 | 64) || !s.bytes().all(|b| b.is_ascii_hexdigit())) {
            return Err(tr!("请至少选择两个提交", "Select at least two commits").into());
        }
        if ops::in_progress(git_dir).is_some() || git_dir.join("BISECT_START").exists() {
            return Err(tr!("请先完成或中止当前的 Git 操作", "Finish or abort the current Git operation first").into());
        }
        let history = plan(dir, &self.oids[0])?;
        let branch = git(dir, &["symbolic-ref", "-q", "HEAD"]).unwrap_or_default();
        let changed = || tr!("当前分支或最新提交已变化，请重新选择提交", "The branch or its tip changed. Select the commits again");
        if branch.trim() != format!("refs/heads/{}", self.branch) || history.last().is_none_or(|c| c.oid != self.head) {
            return Err(changed().into());
        }
        if history.iter().any(|c| c.parents > 1) {
            return Err(tr!("从所选提交到分支顶端包含合并节点，请在最后一个合并节点之后选择提交", "Select commits after the last merge commit on this branch").into());
        }
        if !history.iter().take(self.oids.len()).map(|c| &c.oid).eq(self.oids.iter()) {
            return Err(tr!("请选择当前分支上连续的提交，不能跳过中间的提交", "Select consecutive commits on the current branch without gaps").into());
        }
        // 浅克隆的边界在 log 里也没有父节点，不能按真正的根提交改写。
        if history[0].parents == 0 && git(dir, &["rev-parse", "--is-shallow-repository"])?.trim() == "true" {
            return Err(tr!("所选提交到达浅克隆边界，请先补全历史", "The selection reaches a shallow boundary. Fetch more history first").into());
        }
        Ok(history)
    }

    pub fn preview(&self, dir: &Path, git_dir: &Path) -> Result<SquashPlan, Error> {
        let mut commits = self.history(dir, git_dir)?;
        let later = commits.len() - self.oids.len();
        commits.truncate(self.oids.len());
        // 如果后面任一提交已推送，远程分支也一定包含最早的提交。
        let pushed = ops::check_pushed(dir, &self.oids[0])?;
        Ok(SquashPlan { commits, later, pushed })
    }

    pub fn squash(&self, dir: &Path, git_dir: &Path, message: String, pushed_confirmed: bool) -> Result<String, Error> {
        if message.lines().next().is_none_or(|s| s.trim().is_empty()) {
            return Err(tr!("请填写提交说明", "Enter a commit summary").into());
        }
        let history = self.history(dir, git_dir)?;
        if !pushed_confirmed && ops::check_pushed(dir, &self.oids[0])? {
            return Err(tr!("远程分支已包含所选提交，请重新打开合并窗口确认", "A remote branch now contains the selected commits. Reopen the squash dialog to confirm").into());
        }
        let mut steps: Vec<_> = history.into_iter().enumerate().map(|(i, c)| Step {
            oid: c.oid,
            action: if i > 0 && i < self.oids.len() { Action::Squash } else { Action::Pick },
            message: None,
        }).collect();
        steps[0].message = Some(message);
        run(dir, git_dir, &self.oids[0], &steps)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Pick,
    /// 合并到前一个保留的提交里
    Squash,
    Drop,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Step {
    pub oid: String,
    pub action: Action,
    /// 新的提交说明（对 pick 有效，包括合并了后面几个提交之后的说明），为空表示不改
    #[serde(default)]
    pub message: Option<String>,
}

/// 给 sh 用的单引号字符串
fn sh_quote(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// 按 steps 的顺序执行交互式变基（steps 旧的在前）
pub fn run(dir: &Path, git_dir: &Path, from: &str, steps: &[Step]) -> Result<String, Error> {
    if git_dir.join("rebase-merge").exists() || git_dir.join("rebase-apply").exists() {
        return Err(tr!("已经有一个变基在进行中，请先继续或中止", "A rebase is already in progress. Continue or abort it first").into());
    }
    if steps.iter().find(|s| s.action != Action::Drop).is_some_and(|s| s.action == Action::Squash) {
        return Err(tr!("第一个保留的提交不能合并到前一个提交", "The first kept commit can't be squashed into a previous one").into());
    }
    if steps.iter().all(|s| s.action == Action::Drop) {
        return Err(tr!("至少要保留一个提交", "Keep at least one commit").into());
    }
    let work = git_dir.join("gittree-rebase");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work)?;

    let mut todo = String::new();
    // 每组（一个 pick 加上后面合并进来的提交）结束后，需要改说明就加一行 exec
    let mut pending: Option<String> = None;
    let flush = |todo: &mut String, pending: &mut Option<String>, n: usize| -> Result<(), Error> {
        if let Some(msg) = pending.take() {
            let file = work.join(format!("msg-{n}.txt"));
            std::fs::write(&file, msg.trim_end().to_string() + "\n")?;
            todo.push_str(&format!("exec git commit --amend --allow-empty -q -F {}\n", sh_quote(&file)));
        }
        Ok(())
    };
    for (i, s) in steps.iter().enumerate() {
        match s.action {
            Action::Drop => todo.push_str(&format!("drop {}\n", s.oid)),
            Action::Pick => {
                flush(&mut todo, &mut pending, i)?;
                todo.push_str(&format!("pick {}\n", s.oid));
                pending = s.message.clone().filter(|m| !m.trim().is_empty());
            }
            Action::Squash => todo.push_str(&format!("fixup {}\n", s.oid)),
        }
    }
    flush(&mut todo, &mut pending, steps.len())?;

    let todo_file = work.join("todo");
    std::fs::write(&todo_file, &todo)?;
    // git 会在命令后面加上待办文件的路径：cp 我们的列表 覆盖 它
    let editor = format!("cp {}", sh_quote(&todo_file));
    let base = if has_parent(dir, from) { format!("{from}^") } else { String::new() };
    let mut args = vec!["rebase", "-i", "--autostash"];
    if base.is_empty() {
        args.push("--root");
    } else {
        args.push(&base);
    }
    git_env(dir, &args, &[("GIT_SEQUENCE_EDITOR", &editor)]).map_err(|e| {
        if git_dir.join("rebase-merge").exists() {
            tr!("变基停在了冲突上。请解决冲突后点“继续”，或者点“中止”回到变基前。\n\n{e}", "The rebase stopped on a conflict. Resolve it and click “Continue”, or click “Abort” to go back.\n\n{e}").into()
        } else {
            e
        }
    })
}
