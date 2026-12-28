//! Artifacts: HTML reports and web pages a session's agent publishes, opened
//! in a tab of the session.
//!
//! An artifact is an ordinary [`AgentAsset`] of kind `Artifact`, told apart by
//! its URL. A published file is copied, so it outlives the scratch folder it
//! was written in, and its URL is the copy's. The copy's name comes from the
//! path it was published from, so publishing the same file again lands on the
//! same artifact.

use super::ActionResult;
use okena_core::api::{ArtifactPage, StartPage};
use okena_core::harness::{AgentAsset, AgentAssetKind};
use okena_workspace::context::WorkspaceCx;
use okena_workspace::focus::FocusManager;
use okena_workspace::state::{LayoutNode, Workspace};
use std::path::{Path, PathBuf};

/// Larger than any report, small enough that a wrong path is caught.
const MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;

fn artifacts_dir() -> Option<PathBuf> {
    okena_core::profiles::try_current().map(|p| p.root.join("artifacts"))
}

/// A name for the copy of `source`: its own, after a hash of the whole path,
/// so two `report.html` from different folders stay two artifacts.
fn copy_name(source: &Path) -> String {
    // FNV-1a: the name has to stay the same across okena builds, which the
    // standard library's hasher does not promise.
    let hash = source
        .to_string_lossy()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    let name = source
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "artifact.html".to_string());
    format!("{hash:016x}-{name}")
}

/// Copy the published file into `dir` and return the copy's `file://` URL.
fn keep_copy(source: &Path, dir: &Path) -> Result<String, String> {
    if !source.is_absolute() {
        return Err(format!("`path` must be absolute: {}", source.display()));
    }
    let meta = std::fs::metadata(source)
        .map_err(|error| format!("cannot read {}: {error}", source.display()))?;
    if !meta.is_file() {
        return Err(format!("not a file: {}", source.display()));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!("{} is larger than 100 MB", source.display()));
    }
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
    let copy = dir.join(copy_name(source));
    // Renamed into place, so an open tab never loads half a file.
    let partial = copy.with_extension("partial");
    std::fs::copy(source, &partial)
        .and_then(|_| std::fs::rename(&partial, &copy))
        .map_err(|error| format!("cannot copy {}: {error}", source.display()))?;
    url::Url::from_file_path(&copy)
        .map(String::from)
        .map_err(|()| format!("not a usable path: {}", copy.display()))
}

fn web_page(url: &str) -> Result<String, String> {
    let url = url.trim();
    match url::Url::parse(url) {
        Ok(parsed) if matches!(parsed.scheme(), "http" | "https") => Ok(url.to_string()),
        Ok(_) => Err("`url` must be a web page; publish a file with `path`".to_string()),
        Err(error) => Err(format!("`url` is not a URL: {error}")),
    }
}

pub(super) fn publish(
    ws: &mut Workspace,
    project_id: String,
    title: String,
    path: Option<String>,
    url: Option<String>,
    cx: &mut impl WorkspaceCx,
) -> ActionResult {
    if ws.project(&project_id).is_none() {
        return ActionResult::Err(format!("project not found: {project_id}"));
    }
    let url = match (path, url) {
        (Some(path), None) => {
            let Some(dir) = artifacts_dir() else {
                return ActionResult::Err("okena has no profile folder to keep it in".into());
            };
            keep_copy(Path::new(path.trim()), &dir.join(&project_id))
        }
        (None, Some(url)) => web_page(&url),
        _ => Err("give either `path` or `url`".to_string()),
    };
    match url {
        Ok(url) => record(ws, &project_id, title, url, super::tasks::now_millis(), cx),
        Err(error) => ActionResult::Err(error),
    }
}

/// Add the artifact at `url` to the session, or update the one already there,
/// and the tabs showing it.
fn record(
    ws: &mut Workspace,
    project_id: &str,
    title: String,
    url: String,
    now: u64,
    cx: &mut impl WorkspaceCx,
) -> ActionResult {
    let title = title.trim().to_string();
    if title.is_empty() {
        return ActionResult::Err("artifact title is empty".into());
    }
    let Some(project) = ws.data.projects.iter_mut().find(|p| p.id == project_id) else {
        return ActionResult::Err(format!("project not found: {project_id}"));
    };
    let assets = &mut project.agent.get_or_insert_with(Default::default).assets;
    let known = assets
        .iter_mut()
        .find(|a| a.kind == AgentAssetKind::Artifact && a.url.as_deref() == Some(&url));
    let updated = known.is_some();
    match known {
        Some(asset) => {
            asset.title = title.clone();
            asset.created_at = now;
        }
        None => assets.push(AgentAsset {
            kind: AgentAssetKind::Artifact,
            title: title.clone(),
            url: Some(url.clone()),
            project: None,
            branch: None,
            created_at: now,
            task: None,
        }),
    }
    if let Some(layout) = project.layout.as_mut() {
        refresh_pages(layout, &url, &title, now);
    }
    ws.notify_data(cx);
    ActionResult::Ok(Some(serde_json::json!({
        "project_id": project_id,
        "url": url,
        "updated": updated,
    })))
}

fn refresh_pages(node: &mut LayoutNode, url: &str, title: &str, revision: u64) {
    match node {
        LayoutNode::Terminal { start_page, .. } => {
            if let Some(page) = start_page.as_mut().and_then(|page| page.artifact.as_mut())
                && page.url == url
            {
                page.title = title.to_string();
                page.revision = revision;
            }
        }
        LayoutNode::Split { children, .. } | LayoutNode::Tabs { children, .. } => {
            for child in children {
                refresh_pages(child, url, title, revision);
            }
        }
    }
}

/// The pane to open beside: the one asked for, else the session's agent, else
/// the first pane there is.
fn pane_beside(layout: &LayoutNode, asked: Option<Vec<usize>>) -> Vec<usize> {
    fn find_agent(node: &LayoutNode, path: &mut Vec<usize>) -> bool {
        match node {
            LayoutNode::Terminal { agent, .. } => *agent,
            LayoutNode::Split { children, .. } | LayoutNode::Tabs { children, .. } => {
                for (index, child) in children.iter().enumerate() {
                    path.push(index);
                    if find_agent(child, path) {
                        return true;
                    }
                    path.pop();
                }
                false
            }
        }
    }
    if let Some(path) = asked
        && matches!(layout.get_at_path(&path), Some(LayoutNode::Terminal { .. }))
    {
        return path;
    }
    let mut path = Vec::new();
    if find_agent(layout, &mut path) {
        return path;
    }
    layout.find_first_terminal_path()
}

pub(super) fn open(
    ws: &mut Workspace,
    focus_manager: &mut FocusManager,
    project_id: String,
    url: String,
    beside: Option<Vec<usize>>,
    cx: &mut impl WorkspaceCx,
) -> ActionResult {
    let Some(project) = ws.project(&project_id) else {
        return ActionResult::Err(format!("project not found: {project_id}"));
    };
    let Some(asset) = project.agent.as_ref().and_then(|agent| {
        agent
            .assets
            .iter()
            .find(|a| a.kind == AgentAssetKind::Artifact && a.url.as_deref() == Some(&url))
    }) else {
        return ActionResult::Err("this session has no such artifact".into());
    };
    if project
        .layout
        .as_ref()
        .is_some_and(|layout| layout.find_artifact_pane(&url).is_some())
    {
        return ActionResult::Ok(None);
    }
    let leaf = LayoutNode::new_start_page(StartPage {
        id: uuid::Uuid::new_v4().to_string(),
        cwd: project.path.clone(),
        artifact: Some(Box::new(ArtifactPage {
            title: asset.title.clone(),
            url,
            revision: asset.created_at,
        })),
    });
    match project.layout.as_ref().map(|l| pane_beside(l, beside)) {
        Some(path) => ws.add_tab_with_leaf(focus_manager, &project_id, &path, leaf, cx),
        None => {
            if let Some(project) = ws.data.projects.iter_mut().find(|p| p.id == project_id) {
                project.layout = Some(leaf);
            }
            ws.notify_data(cx);
        }
    }
    ActionResult::Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(url: &str) -> LayoutNode {
        LayoutNode::new_start_page(StartPage {
            id: format!("page-{url}"),
            cwd: "/".into(),
            artifact: Some(Box::new(ArtifactPage {
                title: "Old".into(),
                url: url.into(),
                revision: 1,
            })),
        })
    }

    fn agent_pane() -> LayoutNode {
        let mut node = LayoutNode::new_terminal();
        if let LayoutNode::Terminal { agent, .. } = &mut node {
            *agent = true;
        }
        node
    }

    #[test]
    fn publishing_the_same_file_again_updates_the_same_copy() {
        let root = std::env::temp_dir().join(format!("okena-artifact-{}", uuid::Uuid::new_v4()));
        let (a, b, kept) = (root.join("a b"), root.join("c"), root.join("kept"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("report.html"), "one").unwrap();
        std::fs::write(b.join("report.html"), "other").unwrap();

        let first = keep_copy(&a.join("report.html"), &kept).unwrap();
        let other = keep_copy(&b.join("report.html"), &kept).unwrap();
        std::fs::write(a.join("report.html"), "two").unwrap();
        let again = keep_copy(&a.join("report.html"), &kept).unwrap();

        assert_eq!(first, again);
        assert_ne!(first, other);
        // The original can go: the copy is what the tab shows.
        std::fs::remove_dir_all(&a).unwrap();
        let copy = url::Url::parse(&first).unwrap().to_file_path().unwrap();
        assert_eq!(std::fs::read_to_string(copy).unwrap(), "two");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_file_is_checked_before_it_is_copied() {
        let kept = std::env::temp_dir().join("okena-artifact-never-made");
        assert!(keep_copy(Path::new("report.html"), &kept).is_err());
        assert!(keep_copy(Path::new("/no/such/report.html"), &kept).is_err());
        assert!(keep_copy(&std::env::temp_dir(), &kept).is_err());
        assert!(!kept.exists());
    }

    #[test]
    fn a_link_is_a_web_page() {
        assert_eq!(
            web_page(" https://example.com/a?b=c#d ").unwrap(),
            "https://example.com/a?b=c#d"
        );
        assert!(web_page("file:///etc/passwd").is_err());
        assert!(web_page("javascript:alert(1)").is_err());
        assert!(web_page("report.html").is_err());
    }

    #[test]
    fn only_the_tabs_of_the_republished_artifact_reload() {
        let mut layout = LayoutNode::Tabs {
            children: vec![LayoutNode::new_terminal(), page("one"), page("two")],
            active_tab: 0,
        };
        refresh_pages(&mut layout, "two", "New", 9);
        let shown = |index: usize| {
            let node = layout.get_at_path(&[index]).unwrap();
            node.start_page()
                .unwrap()
                .artifact
                .clone()
                .map(|page| *page)
                .unwrap()
        };
        assert_eq!((shown(1).title.as_str(), shown(1).revision), ("Old", 1));
        assert_eq!((shown(2).title.as_str(), shown(2).revision), ("New", 9));
    }

    #[test]
    fn a_tab_opens_beside_the_asked_pane_else_the_agent_else_the_first() {
        let plain = LayoutNode::Tabs {
            children: vec![LayoutNode::new_terminal(), LayoutNode::new_terminal()],
            active_tab: 1,
        };
        let session = LayoutNode::Split {
            direction: okena_workspace::state::SplitDirection::Vertical,
            sizes: vec![50.0, 50.0],
            children: vec![plain.clone(), agent_pane()],
        };
        assert_eq!(pane_beside(&session, Some(vec![0, 1])), vec![0, 1]);
        // A path that is stale, or not a pane, falls back.
        assert_eq!(pane_beside(&session, Some(vec![0])), vec![1]);
        assert_eq!(pane_beside(&session, Some(vec![7])), vec![1]);
        assert_eq!(pane_beside(&session, None), vec![1]);
        assert_eq!(pane_beside(&plain, None), vec![0]);
    }
}
