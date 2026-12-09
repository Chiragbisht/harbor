# Harbor

A small, fast Linux desktop app for running several [Claude Code](https://claude.com/product/claude-code) sessions side by side, with git at hand.

Native Rust + GTK4. No browser engine: about 1 MB on disk and ~75 MB of memory with a session open.

## What it does

- **Code space**: add repo folders, run sessions in them as a **chat** view, Claude's own **terminal**, or a plain **shell**. Each session can work in its own git worktree so parallel sessions never edit the same files.
- **General space**: a general agent that does tasks itself or starts sessions (each in `~/Harbor/<name>`) that work in parallel and report back when they finish.
- **Master chats** in both spaces that plan work and hand tasks to sessions through `harbor ctl`.
- **Source control panel** like VS Code's: staged / changes with your VS Code file icons, commit, push, pull, a commit graph, and full-size diffs.
- **Files view** with a folder tree and a syntax-highlighted file viewer.
- **Terminals panel** per session for dev servers and builds, each restartable with an optional start command.
- Live status for every session (working / ready / waiting for you), desktop notifications, 5-hour and weekly limit meters.
- **Multiple Claude accounts**: the Accounts screen (bottom of the sidebar) lists each account with its email and plan, adds one (a folder in `~/.claude-accounts/<name>` plus Claude's own browser sign-in), signs in again, or removes one (its folder goes to the Trash). Each session picks its account; Harbor runs it with `CLAUDE_CONFIG_DIR` set to that folder, so logins never mix.

## Privacy and permissions

Harbor is a local wrapper. It runs the `claude` CLI and `git` you already have, as your user, the same way a terminal would, so it needs no special permissions and stores no tokens of its own.

- Signing in is Claude Code's own flow (`claude auth login`) in your browser; Harbor never sees a password.
- Git uses whatever already works on your machine (SSH keys, `gh`, a credential helper).
- The master chats are pre-approved to run `harbor ctl` (and only that) so they can direct sessions without asking each time.
- The limit meters come from Claude Code's own reports after each turn. When there's nothing yet, Harbor may ask Anthropic's usage endpoint once, using the account's existing Claude login, and sends it nowhere else.
- The `harbor ctl` socket lives in `$XDG_RUNTIME_DIR` and is private to your user.

## Requirements

- Linux with GTK 4.12+, VTE 0.76+ (GTK4 build) and GtkSourceView 5
- [Claude Code](https://docs.anthropic.com/en/docs/claude-code) on your `PATH`, logged in
- Rust (stable) to build
- Optional: VS Code (for its file icons), `git`, ImageMagick (`magick`, to render icon sizes)

Fedora:

```sh
sudo dnf install gtk4-devel vte291-gtk4-devel gtksourceview5-devel
```

Debian / Ubuntu:

```sh
sudo apt install libgtk-4-dev libvte-2.91-gtk4-dev libgtksourceview-5-dev
```

## Build and install

```sh
./install.sh
```

This builds a release binary, installs it to `~/.local/bin/harbor`, and adds the icon and a desktop entry. Nothing needs root.

## `harbor ctl`

The running app listens on a local socket (`$XDG_RUNTIME_DIR/harbor.sock`). The master chats use it to direct sessions:

```sh
harbor ctl list
harbor ctl read <session> [n]
harbor ctl send <session> <message>
harbor ctl new <project> <name> [--worktree] [--account A] [--model M] -- <task>
harbor ctl spawn <name> [--account A] [--model M] -- <task>
```

## Development

`devtools/` runs Harbor in a hidden Xvfb display with its own config and socket, so a test copy never touches your real one:

```sh
devtools/make-test.sh /tmp/harbor-test
devtools/run-x.sh /tmp/harbor-test
devtools/stop-x.sh
```

## Layout

```
src/main.rs          start-up, theme, `harbor ctl` entry point
src/model.rs         saved state (~/.config/harbor/state.json), accounts
src/git.rs           git commands
src/icons.rs         VS Code file icon theme loader
src/usage.rs         5-hour / weekly limit readings
src/style.css        the whole look
src/ui/mod.rs        window, sidebar, sessions, dialogs
src/ui/accounts.rs   Claude accounts screen
src/ui/chat.rs       chat view over Claude Code's stream-json protocol
src/ui/master.rs     master chats, `harbor ctl` server, report-back
src/ui/git_panel.rs  source control panel
src/ui/files.rs      files tree
src/ui/diff.rs       diff and file pages
src/ui/dock.rs       per-session terminals
```

## License

MIT. See [LICENSE](LICENSE).
