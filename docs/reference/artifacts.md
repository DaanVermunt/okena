# Artifacts

An artifact is something an agent made for the user to look at: an HTML report,
or a web page such as a deployed preview. It is listed under **ARTIFACTS** in
the session's info panel and opens in a tab beside the session's panes.

## Publishing

An agent calls the MCP tool `okena_publish_artifact` with a `title` and exactly
one of:

- `path`: an absolute path to a file, up to 100 MB. The daemon copies it to
  `<profile>/artifacts/<session id>/`, so the artifact outlives the folder it was
  written in. Only that file is copied: a report has to be self-contained.
- `url`: an `http` or `https` page.

Publishing the same path or URL again updates the same artifact and reloads the
tabs that show it. There is no version history. Copies are not deleted with
their session yet.

The action is `publish_artifact`; `open_artifact` opens one in a tab, or does
nothing when a tab already shows it
(`okena-app-core/src/workspace/actions/execute/artifacts.rs`).

## The tab

An artifact tab is a `StartPage` pane that carries an `ArtifactPage`, so it
moves, splits, closes and persists like any other pane, and a client that does
not know artifacts shows a Start Page in its place.

The page runs in a plain web view, without a sandbox: scripts, network access
and downloads (to `~/Downloads`) work. A link that asks for a new window opens
in the browser. The web view does not share the browser's logins.

The page zooms like in a browser, from 50% to 300%: with the terminal's zoom keys
(`Cmd+=`, `Cmd+-`, `Cmd+0`), the buttons in the tab's bar, or a pinch on the
trackpad. The zoom belongs to the tab: it survives a reload and moving the tab,
not closing it or restarting okena.

The web view is a native view above the window's own drawing
(`okena-views-terminal/src/layout/artifact_page.rs`). Only `deferred` GPUI
elements are drawn over it, which menus, dropdowns, the raised info panel and
the drop zones of a dragged tab are. Dialogs and the targets of **Move Terminal**
are not, so the page is hidden while one is in use.

It also takes every press inside its bounds, so it stays a few pixels from the
edges of its pane, where the resize handles are.

## Where it works

| | |
|---|---|
| macOS | in a tab |
| Linux, Windows | the tab offers to open it in the browser |
| A file on another machine | listed, but it cannot be opened yet; web pages can |
| Closed session | opens in the browser |
| Web and mobile clients | not shown as a page |
