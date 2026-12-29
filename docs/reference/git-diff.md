# Git Diff

The diff of a project, and a review of it for the agent that wrote it. Code:
`crates/okena-views-git/src/diff_viewer/`.

## Keys

The keyboard acts on one side at a time: the file tree or the code. The side
that has it shows the brighter cursor; Tab switches. `?` lists every key with
your own bindings applied. All of them can be changed in the keybindings dialog;
the defaults live in `DIFF_ACTIONS` (`diff_viewer/keys.rs`).

| Action | Default | Does |
|---|---|---|
| `DiffSwitchPane` / `DiffOpen` | `Tab` / `Enter` | Switch side / go into the file, or open a folder or hidden lines |
| `DiffMoveDown` / `DiffMoveUp` | `J` `↓` / `K` `↑` | Move by row or line |
| `DiffMoveLeft` / `DiffMoveRight` | `H` `←` / `L` `→` | Close or open a folder; scroll the code sideways |
| `DiffNextChange` / `DiffPreviousChange` | `N` `] C` / `P` `[ C` | Next or previous change, across files |
| `DiffNextUnviewed` / `DiffPreviousUnviewed` | `Cmd+↓` / `Cmd+↑` | Next or previous file not marked as viewed |
| `DiffTop` / `DiffBottom` | `G G` / `Shift+G` | First or last row |
| `DiffHalfPageDown` / `DiffHalfPageUp` | `Ctrl+D` / `Ctrl+U` | Half a page |
| `DiffToggleViewed` | `V` | Mark a file, or every file shown below a folder, as viewed |
| `DiffSelectLines` | `Shift+V` | Select whole lines |
| `DiffComment` / `DiffSendReview` | `C` / `Cmd+Enter` | Comment / send all comments |
| `DiffFilterFiles` / `DiffSearchAll` | `/` / `Cmd+Shift+F` | Filter files by name / search every changed file |
| `DiffToggleStaged` | `T` | Unstaged or staged changes |
| `DiffOlderRevision` / `DiffNewerRevision` | `] R` / `[ R` | Older or newer commit |
| `DiffShowKeys` / `DiffClose` | `?` / `Q` | Show the keys / close |

Where there is no Cmd key, Ctrl takes its place.

## Viewed marks

A mark belongs to the content of a file, not to its path: it is tied to the blob
ids git prints for the file (`FileDiff::fingerprint`), so it goes when the file
changes. Staging a file does not change its content and keeps the mark.

## Refresh

While the diff can be seen it looks for changes every three seconds, and less
often where git is slow. The cursor, the open folders and the scroll position
stay where they are. A commit never changes and is not looked at again.

## Comments

`C` comments on the selection, else on the change `N` or `P` jumped to, else on
the line of the cursor. A comment follows its lines when the file changes; one
whose lines are gone is listed under the file tree.

Sending pastes every comment of this comparison, with its file, lines and code,
into the terminal the diff was opened from, or into the project's terminal when
it has just one. It does not press Enter. Comments are removed only once they
are pasted.

## Where it is kept

Viewed marks and unsent comments stay on the machine that shows the diff, in
`diff-review.json` in the profile directory (`review_store.rs`). They are not
sent to the daemon, so other clients do not see them.
