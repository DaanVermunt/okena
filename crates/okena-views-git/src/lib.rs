#![cfg_attr(not(test), warn(clippy::unwrap_used, clippy::expect_used))]

pub mod blame;
pub mod close_worktree_dialog;
pub mod commit_send;
pub mod diff_viewer;
pub mod git_header;
pub mod history;
pub mod project_header;
pub mod review_store;
pub mod settings;
pub mod simple_input;
pub mod worktree_dialog;

gpui::actions!(
    okena_views_git,
    [
        Cancel,
        ToggleDiffLineWrap,
        ToggleDiffIgnoreWhitespace,
        ToggleDiffViewMode,
        // The rest of the diff's commands: see `diff_viewer::DIFF_ACTIONS`.
        DiffMoveUp,
        DiffMoveDown,
        DiffMoveLeft,
        DiffMoveRight,
        DiffSwitchPane,
        DiffOpen,
        DiffNextChange,
        DiffPreviousChange,
        DiffNextUnviewed,
        DiffPreviousUnviewed,
        DiffHalfPageDown,
        DiffHalfPageUp,
        DiffTop,
        DiffBottom,
        DiffToggleViewed,
        DiffSelectLines,
        DiffComment,
        DiffSendReview,
        DiffFilterFiles,
        DiffSearchAll,
        DiffToggleStaged,
        DiffOlderRevision,
        DiffNewerRevision,
        DiffShowKeys,
        DiffClose
    ]
);

pub const DIFF_VIEWER_KEY_CONTEXT: &str = "DiffViewer";
