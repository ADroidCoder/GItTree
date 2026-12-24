use gittree_core::rebase::{self, Action, SquashSelection, Step};
use gittree_core::{ops, undo};
use std::path::{Path, PathBuf};

fn temp_repo(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gittree-rebase-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    ops::git(&dir, &["init", "-q", "-b", "main"]).unwrap();
    ops::git(&dir, &["config", "user.name", "测试者"]).unwrap();
    ops::git(&dir, &["config", "user.email", "t@example.com"]).unwrap();
    ops::git(&dir, &["config", "commit.gpgsign", "false"]).unwrap();
    // Git for Windows 默认会把换行符转换成 \r\n，测试里按原样比较文件内容
    ops::git(&dir, &["config", "core.autocrlf", "false"]).unwrap();
    dir
}

fn commit_file(dir: &Path, file: &str, msg: &str) {
    std::fs::write(dir.join(file), format!("{msg}\n")).unwrap();
    ops::stage_all(dir).unwrap();
    ops::commit(dir, msg, false).unwrap();
}

fn subjects(dir: &Path) -> Vec<String> {
    ops::git(dir, &["log", "--format=%s", "--reverse"]).unwrap().lines().map(String::from).collect()
}

fn step(oid: &str, action: Action, message: Option<&str>) -> Step {
    Step { oid: oid.to_string(), action, message: message.map(String::from) }
}

fn rev(dir: &Path, name: &str) -> String {
    ops::git(dir, &["rev-parse", name]).unwrap().trim().into()
}

fn selection(dir: &Path, names: &[&str]) -> SquashSelection {
    SquashSelection {
        branch: "main".into(),
        head: rev(dir, "HEAD"),
        oids: names.iter().map(|n| rev(dir, n)).collect(),
    }
}

#[test]
fn squash_middle_preserves_tree_later_commits_and_local_changes() {
    let dir = temp_repo("squash-middle");
    let git_dir = dir.join(".git");
    for m in ["base", "A", "B", "C", "D"] {
        commit_file(&dir, m, m);
    }
    let s = selection(&dir, &["HEAD~3", "HEAD~2", "HEAD~1"]);
    let plan = s.preview(&dir, &git_dir).unwrap();
    assert_eq!(plan.commits.iter().map(|c| c.summary.as_str()).collect::<Vec<_>>(), ["A", "B", "C"]);
    assert_eq!(plan.later, 1);
    assert!(!plan.pushed);
    let tree = rev(&dir, "HEAD^{tree}");
    let before = undo::snapshot(&dir).unwrap();
    std::fs::write(dir.join("base"), "work in progress").unwrap();
    let message = "合并标题\n\n第一段\n第二段";
    s.squash(&dir, &git_dir, message.into(), false).unwrap();
    assert_eq!(subjects(&dir), ["base", "合并标题", "D"]);
    assert_eq!(rev(&dir, "HEAD^{tree}"), tree);
    assert_eq!(ops::git(&dir, &["log", "-1", "--format=%B", "HEAD~1"]).unwrap().trim(), message);
    assert_eq!(std::fs::read_to_string(dir.join("base")).unwrap(), "work in progress");
    let entry = undo::record("squash", undo::Mode::Keep, before, undo::snapshot(&dir).unwrap()).unwrap();
    undo::undo(&dir, &git_dir, &entry).unwrap();
    assert_eq!(rev(&dir, "HEAD"), s.head);
    assert_eq!(std::fs::read_to_string(dir.join("base")).unwrap(), "work in progress");
}

#[test]
fn squash_rejects_shallow_boundary_and_in_progress_operations() {
    let dir = temp_repo("squash-boundary");
    let git_dir = dir.join(".git");
    for m in ["A", "B", "C"] {
        commit_file(&dir, m, m);
    }
    let s = selection(&dir, &["HEAD~1", "HEAD"]);
    std::fs::write(git_dir.join("MERGE_HEAD"), &s.head).unwrap();
    assert!(s.preview(&dir, &git_dir).is_err());
    std::fs::remove_file(git_dir.join("MERGE_HEAD")).unwrap();
    std::fs::write(git_dir.join("shallow"), format!("{}\n", s.oids[0])).unwrap();
    assert!(s.preview(&dir, &git_dir).is_err());
    assert!(s.squash(&dir, &git_dir, "invalid".into(), false).is_err());
    assert_eq!(rev(&dir, "HEAD"), s.head);
}

#[test]
fn squash_root_requires_confirmation_if_any_selected_commit_was_pushed() {
    let dir = temp_repo("squash-remote");
    let git_dir = dir.join(".git");
    commit_file(&dir, "A", "A\n\n原始正文");
    commit_file(&dir, "B", "B");
    let s = selection(&dir, &["HEAD~1", "HEAD"]);
    let plan = s.preview(&dir, &git_dir).unwrap();
    assert_eq!(plan.commits[0].message, "A\n\n原始正文");
    assert!(!plan.pushed);
    ops::git(&dir, &["update-ref", "refs/remotes/origin/main", "HEAD~1"]).unwrap();
    assert!(s.preview(&dir, &git_dir).unwrap().pushed);
    assert!(s.squash(&dir, &git_dir, "AB".into(), false).is_err());
    assert_eq!(rev(&dir, "HEAD"), s.head);
    s.squash(&dir, &git_dir, "AB".into(), true).unwrap();
    assert_eq!(subjects(&dir), ["AB"]);
    assert_eq!(rev(&dir, "refs/remotes/origin/main"), s.oids[0]);
}

#[test]
fn squash_rejects_gaps_stale_selection_and_branch_switch() {
    let dir = temp_repo("squash-invalid");
    let git_dir = dir.join(".git");
    for m in ["A", "B", "C"] {
        commit_file(&dir, m, m);
    }
    for names in [&["HEAD"][..], &["HEAD~2", "HEAD"], &["HEAD", "HEAD"], &["HEAD", "HEAD~1"]] {
        let s = selection(&dir, names);
        assert!(s.preview(&dir, &git_dir).is_err());
        assert!(s.squash(&dir, &git_dir, "invalid".into(), false).is_err());
    }
    let s = selection(&dir, &["HEAD~1", "HEAD"]);
    assert!(s.squash(&dir, &git_dir, "  ".into(), false).is_err());
    ops::create_branch(&dir, "other", "HEAD", true).unwrap();
    assert!(s.squash(&dir, &git_dir, "wrong branch".into(), false).is_err());
    ops::checkout(&dir, "main").unwrap();
    commit_file(&dir, "D", "D");
    assert!(s.squash(&dir, &git_dir, "stale".into(), false).is_err());
    assert_eq!(subjects(&dir), ["A", "B", "C", "D"]);
}

#[test]
fn squash_rejects_a_later_merge_and_cross_branch_selection() {
    let dir = temp_repo("squash-merge");
    let git_dir = dir.join(".git");
    commit_file(&dir, "A", "A");
    ops::create_branch(&dir, "other", "HEAD", true).unwrap();
    commit_file(&dir, "B", "B");
    ops::checkout(&dir, "main").unwrap();
    commit_file(&dir, "C", "C");
    assert!(selection(&dir, &["other", "HEAD"]).preview(&dir, &git_dir).is_err());
    ops::merge(&dir, "other").unwrap();
    let s = selection(&dir, &["HEAD~2", "HEAD~1"]);
    assert!(s.preview(&dir, &git_dir).is_err());
    assert!(s.squash(&dir, &git_dir, "invalid".into(), false).is_err());
    assert_eq!(rev(&dir, "HEAD"), s.head);
}

#[test]
fn reorder_squash_drop_and_reword() {
    let dir = temp_repo("all");
    let git_dir = dir.join(".git");
    for m in ["初始", "A", "B", "C", "D"] {
        commit_file(&dir, &format!("{m}.txt"), m);
    }
    let plan = rebase::plan(&dir, &ops::git(&dir, &["rev-parse", "HEAD~3"]).unwrap().trim().to_string()).unwrap();
    assert_eq!(plan.iter().map(|c| c.summary.as_str()).collect::<Vec<_>>(), ["A", "B", "C", "D"]);
    let oid = |s: &str| plan.iter().find(|c| c.summary == s).unwrap().oid.clone();

    // 新顺序：C、A（合并 D，改说明）、删掉 B；工作区里有未提交的改动也没关系
    std::fs::write(dir.join("初始.txt"), "未提交\n").unwrap();
    let steps = [
        step(&oid("C"), Action::Pick, Some("C 改过的说明\n\n正文")),
        step(&oid("A"), Action::Pick, Some("A 和 D 合在一起")),
        step(&oid("D"), Action::Squash, None),
        step(&oid("B"), Action::Drop, None),
    ];
    rebase::run(&dir, &git_dir, &oid("A"), &steps).unwrap();
    assert_eq!(subjects(&dir), ["初始", "C 改过的说明", "A 和 D 合在一起"]);
    assert_eq!(ops::git(&dir, &["log", "-1", "--skip=1", "--format=%b"]).unwrap().trim(), "正文");
    assert!(!dir.join("B.txt").exists());
    assert!(dir.join("D.txt").exists());
    // 自动 stash 的改动还在
    assert_eq!(std::fs::read_to_string(dir.join("初始.txt")).unwrap(), "未提交\n");
}

#[test]
fn root_rebase_and_validation() {
    let dir = temp_repo("root");
    let git_dir = dir.join(".git");
    commit_file(&dir, "a.txt", "第一个");
    commit_file(&dir, "b.txt", "第二个");
    let root = ops::git(&dir, &["rev-list", "--max-parents=0", "HEAD"]).unwrap().trim().to_string();
    let plan = rebase::plan(&dir, &root).unwrap();
    assert_eq!(plan.len(), 2);
    // 第一个不能是 squash
    assert!(rebase::run(&dir, &git_dir, &root, &[step(&plan[0].oid, Action::Squash, None), step(&plan[1].oid, Action::Pick, None)]).is_err());
    // 从根提交开始把两个合成一个
    rebase::run(&dir, &git_dir, &root, &[step(&plan[0].oid, Action::Pick, Some("合并后")), step(&plan[1].oid, Action::Squash, None)]).unwrap();
    assert_eq!(subjects(&dir), ["合并后"]);
}

#[test]
fn plan_rejects_commit_not_on_branch() {
    let dir = temp_repo("other");
    commit_file(&dir, "a.txt", "初始");
    ops::create_branch(&dir, "dev", "HEAD", true).unwrap();
    commit_file(&dir, "b.txt", "dev");
    let dev = ops::git(&dir, &["rev-parse", "HEAD"]).unwrap().trim().to_string();
    ops::checkout(&dir, "main").unwrap();
    assert!(rebase::plan(&dir, &dev).is_err());
}

#[test]
fn clone_and_merge_into() {
    let src = temp_repo("clone-src");
    commit_file(&src, "a.txt", "初始");
    ops::create_branch(&src, "dev", "HEAD", true).unwrap();
    commit_file(&src, "b.txt", "dev 的提交");
    ops::checkout(&src, "main").unwrap();
    // 在 dev 上把 main 合并进去（已经包含，快进也没有），再在 main 上合并 dev
    ops::merge_into(&src, "main", "dev", ops::MergeMode::Auto, None).unwrap();
    assert!(src.join("b.txt").exists());

    let parent = std::env::temp_dir().join(format!("gittree-clone-parent-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&parent);
    let url = format!("file://{}", src.display());
    let target = ops::clone(&parent, &url, "副本", &Default::default()).unwrap();
    assert!(target.join("b.txt").exists());
    // 目标不是空文件夹时拒绝
    assert!(ops::clone(&parent, &url, "副本", &Default::default()).is_err());
}
