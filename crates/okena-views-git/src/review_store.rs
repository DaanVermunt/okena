//! What a person did while reviewing diffs: files marked as viewed and
//! comments not sent yet.
//!
//! Kept on this machine, in the client's own profile folder. The daemon does
//! not know about it, so another device shows its own marks.

use gpui::{App, AppContext as _, Context, Entity, Global};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const FILE_VERSION: u32 = 1;
/// Fingerprints remembered per file, so marking a file in one comparison does
/// not unmark it in another.
const FINGERPRINTS_PER_FILE: usize = 8;
/// A project nobody reviewed for this long is dropped on the next save.
const KEEP_SECONDS: u64 = 90 * 24 * 60 * 60;

/// The side of a diff a comment points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommentSide {
    /// Lines as they were; only removed lines are commented on this way.
    Old,
    New,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewComment {
    pub id: u64,
    /// The comparison it was written in (see `DiffViewer::review_scope`).
    pub scope: String,
    pub path: String,
    pub side: CommentSide,
    /// 1-based, inclusive.
    pub first: usize,
    pub last: usize,
    /// The commented lines as they read when the comment was written.
    pub code: String,
    pub body: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct ProjectReview {
    #[serde(default)]
    updated_at: u64,
    /// Path -> fingerprints it was viewed at, newest last.
    #[serde(default)]
    viewed: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    comments: Vec<ReviewComment>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct ReviewData {
    version: u32,
    #[serde(default)]
    next_comment: u64,
    #[serde(default)]
    projects: BTreeMap<String, ProjectReview>,
}

impl Default for ReviewData {
    fn default() -> Self {
        Self {
            version: FILE_VERSION,
            next_comment: 1,
            projects: BTreeMap::new(),
        }
    }
}

pub struct ReviewStore {
    /// `None` keeps the review in memory only.
    path: Option<PathBuf>,
    data: ReviewData,
}

struct GlobalReviewStore(Entity<ReviewStore>);

impl Global for GlobalReviewStore {}

/// Load the review kept at `path` and share it with every diff viewer.
pub fn init(path: PathBuf, cx: &mut App) {
    let store = cx.new(|_| ReviewStore::load(path));
    cx.set_global(GlobalReviewStore(store));
}

impl ReviewStore {
    /// The shared store. Without [`init`] it lives in memory.
    pub fn global(cx: &mut App) -> Entity<Self> {
        if let Some(global) = cx.try_global::<GlobalReviewStore>() {
            return global.0.clone();
        }
        let store = cx.new(|_| Self {
            path: None,
            data: ReviewData::default(),
        });
        cx.set_global(GlobalReviewStore(store.clone()));
        store
    }

    fn load(path: PathBuf) -> Self {
        let data = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<ReviewData>(&text) {
                Ok(data) if data.version == FILE_VERSION => data,
                outcome => {
                    // Set it aside instead of overwriting it on the next save.
                    let reason = match outcome {
                        Ok(data) => format!("version {}", data.version),
                        Err(error) => error.to_string(),
                    };
                    let aside = path.with_extension("json.unreadable");
                    log::warn!("diff review not loaded ({reason}), moved to {aside:?}");
                    if let Err(error) = std::fs::rename(&path, &aside) {
                        log::warn!("could not set the diff review aside: {error}");
                    }
                    ReviewData::default()
                }
            },
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    log::warn!("diff review not loaded: {error}");
                }
                ReviewData::default()
            }
        };
        Self {
            path: Some(path),
            data,
        }
    }

    pub fn is_viewed(&self, project: &str, path: &str, fingerprint: &str) -> bool {
        self.data
            .projects
            .get(project)
            .and_then(|review| review.viewed.get(path))
            .is_some_and(|seen| seen.iter().any(|seen| seen == fingerprint))
    }

    /// Mark or unmark `(path, fingerprint)` pairs in one step.
    pub fn set_viewed(
        &mut self,
        project: &str,
        files: &[(String, String)],
        viewed: bool,
        cx: &mut Context<Self>,
    ) {
        let review = self.data.projects.entry(project.to_string()).or_default();
        for (path, fingerprint) in files {
            let seen = review.viewed.entry(path.clone()).or_default();
            seen.retain(|seen| seen != fingerprint);
            if viewed {
                seen.push(fingerprint.clone());
                let excess = seen.len().saturating_sub(FINGERPRINTS_PER_FILE);
                seen.drain(..excess);
            }
            if seen.is_empty() {
                review.viewed.remove(path);
            }
        }
        self.changed(project, cx);
    }

    /// Unsent comments of one comparison, in the order they were written.
    pub fn comments(&self, project: &str, scope: &str) -> Vec<&ReviewComment> {
        self.data
            .projects
            .get(project)
            .into_iter()
            .flat_map(|review| &review.comments)
            .filter(|comment| comment.scope == scope)
            .collect()
    }

    /// Store `comment` under a new id.
    pub fn add_comment(
        &mut self,
        project: &str,
        mut comment: ReviewComment,
        cx: &mut Context<Self>,
    ) -> u64 {
        let id = self.data.next_comment;
        self.data.next_comment += 1;
        comment.id = id;
        let review = self.data.projects.entry(project.to_string()).or_default();
        review.comments.push(comment);
        self.changed(project, cx);
        id
    }

    pub fn edit_comment(&mut self, project: &str, id: u64, body: String, cx: &mut Context<Self>) {
        self.update_comment(project, id, |comment| comment.body = body, cx);
    }

    /// The commented lines moved because the file changed around them.
    pub fn move_comment(
        &mut self,
        project: &str,
        id: u64,
        first: usize,
        last: usize,
        cx: &mut Context<Self>,
    ) {
        self.update_comment(
            project,
            id,
            |comment| {
                comment.first = first;
                comment.last = last;
            },
            cx,
        );
    }

    fn update_comment(
        &mut self,
        project: &str,
        id: u64,
        update: impl FnOnce(&mut ReviewComment),
        cx: &mut Context<Self>,
    ) {
        let comment = self
            .data
            .projects
            .get_mut(project)
            .and_then(|review| review.comments.iter_mut().find(|comment| comment.id == id));
        if let Some(comment) = comment {
            update(comment);
            self.changed(project, cx);
        }
    }

    pub fn remove_comments(&mut self, project: &str, ids: &[u64], cx: &mut Context<Self>) {
        if let Some(review) = self.data.projects.get_mut(project) {
            review.comments.retain(|comment| !ids.contains(&comment.id));
            self.changed(project, cx);
        }
    }

    fn changed(&mut self, project: &str, cx: &mut Context<Self>) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        if let Some(review) = self.data.projects.get_mut(project) {
            review.updated_at = now;
        }
        drop_stale(&mut self.data, now);
        self.save();
        cx.notify();
    }

    /// Written right away: the file is small, and a comment typed just before
    /// quitting must not be lost.
    fn save(&self) {
        let Some(path) = &self.path else { return };
        let result = serde_json::to_string(&self.data)
            .map_err(std::io::Error::other)
            .and_then(|text| okena_core::fs::write_atomically(path, &text, true));
        if let Err(error) = result {
            log::warn!("diff review not saved: {error}");
        }
    }
}

/// Forget projects nobody reviewed for a while. Unsent comments keep theirs.
fn drop_stale(data: &mut ReviewData, now: u64) {
    data.projects.retain(|_, review| {
        !review.comments.is_empty() || now.saturating_sub(review.updated_at) < KEEP_SECONDS
    });
}

#[cfg(test)]
mod tests {
    use super::{
        CommentSide, FINGERPRINTS_PER_FILE, KEEP_SECONDS, ProjectReview, ReviewComment, ReviewData,
        ReviewStore, drop_stale,
    };
    use gpui::{AppContext as _, TestAppContext};

    fn comment(scope: &str, body: &str) -> ReviewComment {
        ReviewComment {
            id: 0,
            scope: scope.into(),
            path: "src/a.rs".into(),
            side: CommentSide::New,
            first: 3,
            last: 4,
            code: "let a = 1;".into(),
            body: body.into(),
        }
    }

    fn mark(path: &str, fingerprint: &str) -> Vec<(String, String)> {
        vec![(path.to_string(), fingerprint.to_string())]
    }

    #[gpui::test]
    fn a_mark_holds_for_the_content_it_was_set_on(cx: &mut TestAppContext) {
        let store = cx.update(ReviewStore::global);
        store.update(cx, |store, cx| {
            store.set_viewed("p", &mark("a", "1..2"), true, cx);
            assert!(store.is_viewed("p", "a", "1..2"));
            assert!(!store.is_viewed("p", "a", "1..3"), "changed content");
            assert!(!store.is_viewed("other", "a", "1..2"));

            // A second comparison of the same file keeps the first mark.
            store.set_viewed("p", &mark("a", "0..2"), true, cx);
            assert!(store.is_viewed("p", "a", "1..2"));
            store.set_viewed("p", &mark("a", "1..2"), false, cx);
            assert!(!store.is_viewed("p", "a", "1..2"));
            assert!(store.is_viewed("p", "a", "0..2"));

            for index in 0..FINGERPRINTS_PER_FILE {
                store.set_viewed("p", &mark("a", &format!("n{index}")), true, cx);
            }
            assert!(!store.is_viewed("p", "a", "0..2"), "oldest is forgotten");
        });
    }

    #[gpui::test]
    fn marks_and_comments_survive_a_restart(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!("okena-review-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("diff-review.json");
        let store = cx.new(|_| ReviewStore::load(path.clone()));
        let (first, second) = store.update(cx, |store, cx| {
            store.set_viewed("p", &mark("a", "1..2"), true, cx);
            let first = store.add_comment("p", comment("uncommitted", "one"), cx);
            let second = store.add_comment("p", comment("uncommitted", "two"), cx);
            store.add_comment("p", comment("commit:abc", "elsewhere"), cx);
            store.edit_comment("p", second, "two, edited".into(), cx);
            store.move_comment("p", second, 9, 10, cx);
            (first, second)
        });

        let reloaded = cx.new(|_| ReviewStore::load(path.clone()));
        reloaded.update(cx, |store, cx| {
            assert!(store.is_viewed("p", "a", "1..2"));
            store.remove_comments("p", &[first], cx);
            let left: Vec<_> = store
                .comments("p", "uncommitted")
                .into_iter()
                .cloned()
                .collect();
            assert_eq!(left.len(), 1);
            assert_eq!((left[0].id, left[0].first, left[0].last), (second, 9, 10));
            assert_eq!(left[0].body, "two, edited");
            let new = store.add_comment("p", comment("uncommitted", "three"), cx);
            assert!(new > second, "ids are never reused");
        });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_unreadable_file_is_set_aside_not_overwritten() {
        let dir = std::env::temp_dir().join(format!("okena-review-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("diff-review.json");
        for text in ["{ not json", r#"{"version":99}"#] {
            std::fs::write(&path, text).unwrap();
            let store = ReviewStore::load(path.clone());
            assert_eq!(store.data, ReviewData::default());
            let aside = dir.join("diff-review.json.unreadable");
            assert_eq!(std::fs::read_to_string(aside).unwrap(), text);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn old_projects_go_unless_a_comment_is_waiting() {
        let mut data = ReviewData::default();
        let old = ProjectReview::default();
        let waiting = ProjectReview {
            comments: vec![comment("uncommitted", "keep me")],
            ..Default::default()
        };
        data.projects.insert("old".into(), old);
        data.projects.insert("waiting".into(), waiting);
        drop_stale(&mut data, KEEP_SECONDS + 1);
        assert_eq!(data.projects.keys().collect::<Vec<_>>(), ["waiting"]);
    }
}
